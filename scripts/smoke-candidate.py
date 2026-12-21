"""Launch only a verified local release in a temporary home, without installing it.

Run from a private offline project shell with the slot returned by package-macos.py.
This checks AppKit process behavior, not real Dock clicks, login items or metering.
"""
import argparse
import importlib.util
import os
from pathlib import Path
import struct
import subprocess
import sys
import tempfile
import time

from alpha_macos import PROFILE

SPEC = importlib.util.spec_from_file_location('package_macos', Path(__file__).with_name('package-macos.py'))
package = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(package)

# Address only our newly launched process. No accessibility automation, user
# input, saved preferences, interaction with other apps or window screenshots.
APPKIT = """ObjC.import('AppKit');
function run(argv) {
    // Let the AppKit observer receive workspace notifications before using
    // NSRunningApplication. A Unix process can exist before a visible app.
    const workspace = $.NSWorkspace.sharedWorkspace;
    $.NSRunLoop.currentRunLoop.runUntilDate($.NSDate.dateWithTimeIntervalSinceNow(0.1));
    const app = $.NSRunningApplication.runningApplicationWithProcessIdentifier(Number(argv[0]));
    if (!app || app.isNil() || !app.finishedLaunching) return 'waiting';
    if (ObjC.unwrap(app.executableURL.path) !== argv[2]) return 'unexpected-path';
    // Direct exec under sandbox-exec can lack a Launch Services registration.
    // Resolve the actual executable's enclosing .app via Foundation on every
    // action. A conflicting process registration is always a failure.
    const bundleURL = app.executableURL.URLByDeletingLastPathComponent
        .URLByDeletingLastPathComponent.URLByDeletingLastPathComponent;
    const bundle = $.NSBundle.bundleWithURL(bundleURL);
    if (!bundle || bundle.isNil() || ObjC.unwrap(bundle.bundleIdentifier) !== argv[1] ||
        ObjC.unwrap(bundle.executableURL.path) !== argv[2]) return 'unexpected-identifier';
    const identifier = ObjC.unwrap(app.bundleIdentifier);
    if (identifier && identifier !== argv[1]) return 'unexpected-identifier';
    // A command-line process may be considered "finished launching"
    // before it has become a regular foreground AppKit application.
    if (Number(app.activationPolicy) !== 0) return 'waiting-foreground';
    switch (argv[3]) {
        case 'identity': return identifier ? 'registered' : 'bundle-only';
        case 'activate': return app.active || app.activateWithOptions(0) ? 'requested' : 'failed';
        case 'front': return app.active && !app.hidden ? 'active' : 'inactive';
        case 'state': return app.hidden ? 'hidden' : 'shown';
        case 'hide':
        case 'unhide': {
            // Keep this observer alive through the AppKit state change.
            // Distinguish a rejected request from an accepted but delayed one.
            const target = argv[3] === 'hide';
            const requested = target ? app.hide : app.unhide;
            for (let i = 0; i < 10 && Boolean(app.hidden) !== target; i++) {
                $.NSRunLoop.currentRunLoop.runUntilDate($.NSDate.dateWithTimeIntervalSinceNow(0.1));
            }
            if (requested) return 'requested';
            return app.hidden ? 'rejected-hidden' : 'rejected-shown';
        }
        case 'quit': return app.terminate ? 'requested' : 'failed';
        default: return 'failed';
    }
}"""


def smoke(slot, interactive=False):
    package.offline_shell()
    package.verify(slot)
    binary = (package.WORK / slot / 'output/payload' / (package.PRODUCT + '.app')
              / 'Contents/MacOS' / package.EXECUTABLE)
    with tempfile.TemporaryDirectory(dir=package.WORK, prefix='candidate-smoke-') as folder:
        root = Path(folder)
        home, tmp = root / 'home', root / 'tmp'
        home.mkdir(mode=0o700)
        tmp.mkdir(mode=0o700)
        env = {
            'HOME': str(home), 'CFFIXED_USER_HOME': str(home), 'TMPDIR': str(tmp) + '/',
            'PATH': '/usr/bin:/bin', 'LANG': 'en_US.UTF-8',
        }
        with subprocess.Popen(['/usr/bin/sandbox-exec', '-p', PROFILE, str(binary)], cwd=root,
                              env=env, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                              stderr=subprocess.DEVNULL) as proc:
            def action(command):
                package.require(proc.poll() is None, '候选应用提前退出。')
                result = subprocess.run(
                    ['/usr/bin/osascript', '-l', 'JavaScript', '-e', APPKIT, str(proc.pid),
                     package.IDENTIFIER, str(binary), command],
                    env=env, cwd=root, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                    stderr=subprocess.DEVNULL, timeout=10, check=True)
                return result.stdout.strip()

            def expect(state, command='state'):
                deadline = time.monotonic() + 15
                while time.monotonic() < deadline:
                    observed = action(command)
                    package.require(observed != b'unexpected-identifier', '候选进程包标识不匹配。')
                    if observed == state:
                        return
                    time.sleep(.2)
                # sandbox-exec may still occupy the PID before exec. Never
                # perform an action until both AppKit identity checks agree.
                package.require(observed != b'unexpected-path', '候选进程可执行路径不匹配。')
                package.require(observed != b'waiting-foreground', '候选进程未成为可见 AppKit 应用。')
                sys.exit('候选进程未按预期显示或隐藏。')

            def transition(command, before, after):
                # In a bundle-only launch AppKit can return a false result even
                # after the target PID has transitioned. Require the opposite
                # state first and a fresh process/identity check afterwards.
                expect(before)
                result = action(command)
                package.require(result in (b'requested', b'rejected-' + after),
                                '外部 AppKit ' + command + ' 未通过，状态 ' + result.decode('ascii'))
                expect(after)
                print('AppKit', command, 'returned', result.decode('ascii'),
                      'verified', before.decode('ascii'), '->', after.decode('ascii'), flush=True)

            try:
                expect(b'shown')
                # Direct process identity and a registered launch are distinct.
                # Report which one was observed, never claim installed behavior.
                identity = action('identity')
                package.require(identity in (b'registered', b'bundle-only'), '候选进程身份变化。')
                print('Candidate AppKit identity:', identity.decode('ascii'), flush=True)
                network = subprocess.run(['/usr/sbin/lsof', '-nP', '-a', '-p', str(proc.pid), '-i'],
                                         env=env, cwd=root, capture_output=True, timeout=10)
                package.require(network.returncode == 1 and not network.stdout and not network.stderr,
                                '网络套接字检查未通过。')
                try:
                    package.require(action('activate') == b'requested', '未能激活本次候选应用。')
                    expect(b'active', 'front')
                    if interactive:
                        print('READY candidate: 请在三分钟内核对窗口，使用 ⌘Q 退出。', flush=True)
                        try:
                            proc.wait(timeout=180)
                        except subprocess.TimeoutExpired:
                            sys.exit('交互时间已到，未确认手动退出。已请求清理本次候选进程。')
                    else:
                        transition('hide', b'shown', b'hidden')
                        transition('unhide', b'hidden', b'shown')
                finally:
                    if not interactive or proc.poll() is None:
                        package.require(action('quit') == b'requested', '候选应用未接受退出。')
                    package.require(proc.wait(timeout=10) == 0, '候选应用未正常退出。')
                    package.require(not any(root.rglob('usage.sqlite3*')), '隔离用户目录出现了账本文件。')
                    print('PASS verified candidate process, no IP socket or ledger and normal quit', flush=True)
            finally:
                if proc.poll() is None:
                    proc.kill()
                    proc.wait()
    if not interactive:
        print('PASS candidate: AppKit launch, hide, unhide and quit by PID, no IP socket or ledger')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description='只启动已核对的隔离候选包，按进程号核对 AppKit 生命周期。')
    parser.add_argument('slot')
    parser.add_argument('--interactive', action='store_true', help='仅限时展示窗口并核对退出，隐藏与恢复需独立判断')
    args = parser.parse_args()
    os.umask(0o077)
    try:
        smoke(args.slot, args.interactive)
    except (OSError, KeyError, TypeError, ValueError, struct.error, subprocess.SubprocessError):
        sys.exit('候选应用、核对记录或隔离启动环境异常，未通过。')
