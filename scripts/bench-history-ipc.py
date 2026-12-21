"""Run the opt-in macOS release WebView benchmark in a disposable offline home."""
import os
from pathlib import Path
import platform
import subprocess
import sys
import tempfile

from alpha_macos import PROFILE, ROOT


def main():
    binary = ROOT / 'src-tauri/target/release/examples/history_ipc_bench'
    if sys.platform != 'darwin' or not os.access(binary, os.X_OK):
        sys.exit('需要 macOS 及离线构建的 release 示例 history_ipc_bench。')
    work = ROOT / '.work'
    if work.is_symlink() or not work.is_dir():
        sys.exit('请使用仓库内的 .work 隔离目录。')
    with tempfile.TemporaryDirectory(dir=work, prefix='history-ipc-') as path:
        root = Path(path)
        for part in ('home', 'tmp'):
            (root / part).mkdir(mode=0o700)
        env = {
            'HOME': str(root / 'home'), 'CFFIXED_USER_HOME': str(root / 'home'),
            'TMPDIR': str(root / 'tmp') + '/', 'PATH': '/usr/bin:/bin', 'LANG': 'en_US.UTF-8',
        }
        result = subprocess.run(
            ['/usr/bin/sandbox-exec', '-p', PROFILE, str(binary)],
            cwd=root, env=env, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL, timeout=180, text=True,
        )
        # Closing the window early may otherwise look like an orderly exit.
        print(f'macOS={platform.mac_ver()[0]}')
        print(result.stdout, end='')
        if result.returncode or not any(line.startswith('ipc_verified=111 rank=95 ')
                                        for line in result.stdout.splitlines()):
            sys.exit('FAIL：未完成 111 次一致的历史 IPC 查询，或 P95 超出 500 ms。')


if __name__ == '__main__':
    try:
        main()
    except (OSError, subprocess.SubprocessError, UnicodeError):
        sys.exit('FAIL：历史 IPC 隔离进程不可用或超时。')
