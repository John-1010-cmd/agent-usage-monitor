"""Exercise observe_follow only on private copies of repository fixtures."""
from contextlib import contextmanager
import json
import os
from pathlib import Path
from select import select
import signal
import subprocess
import sys
from tempfile import TemporaryDirectory
from time import monotonic, sleep


ROOT = Path(__file__).resolve().parents[1]
EXAMPLE = ROOT / 'src-tauri/target/debug/examples/observe_follow'
FIXTURES = ROOT / 'src-tauri/tests/fixtures'
WORK = ROOT / '.work'
VERSION = '0.1-follow-private'


def check_rejections(path):
    args = ['kimi', VERSION, '1']
    line = bytes(path) + b'\n'

    def reject(argv, data):
        run = subprocess.run([EXAMPLE, *argv], cwd=path.parent, input=data,
                             capture_output=True, timeout=5)
        assert run.returncode == 1 and not run.stdout and run.stderr == b'INVALID\n'

    for argv in ([], args[:2], args + ['extra'], ['other', VERSION, '1']):
        reject(argv, line + b'FOLLOW\n')
    for seconds in ('', '0', '121', '-1', '+1', '1.0', ' 1', '1 '):
        reject(['kimi', VERSION, seconds], line + b'FOLLOW\n')
    for answer in (b'', b'FOLLOW', b'\n', b'follow\n', b' FOLLOW\n', b'FOLLOW \n',
                   b'FOLLOW extra\n', b'FOLLOW\r\r\n', b'FOLLOW\x00\n'):
        reject(args, line + answer)
    for data in (b'', bytes(path), b'wire.jsonl\nFOLLOW\n', b'\nFOLLOW\n',
                 b'/' * 4096 + line + b'FOLLOW\n', b'\xff\nFOLLOW\n'):
        reject(args, data)
    for version, target in (('bad/version', path), (VERSION, path.parent / 'missing/wire.jsonl')):
        run = subprocess.run([EXAMPLE, 'kimi', version, '120'], cwd=path.parent,
                             input=bytes(target) + b'\nFOLLOW\n', capture_output=True, timeout=5)
        assert run.returncode == 1 and not run.stdout and run.stderr == b'ERROR\n'
    print('PASS 参数、路径、精确确认拒绝与启动失败', flush=True)


@contextmanager
def ready(tool, path, seconds):
    proc = subprocess.Popen([EXAMPLE, tool, VERSION, str(seconds)], cwd=path.parent,
                            stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    try:
        proc.stdin.write(bytes(path) + b'\nFOLLOW\n')
        proc.stdin.flush()
        readable, _, _ = select([proc.stdout, proc.stderr], [], [], 5)
        assert readable == [proc.stderr] and proc.stderr.read1(6) == b'READY\n', '未收到 READY'
        yield proc
    finally:
        if proc.poll() is None:
            proc.kill()
        proc.wait(timeout=5)
        proc.stdin.close()
        proc.stdout.close()
        proc.stderr.close()


def check_abort(path):
    with ready('kimi', path, 120) as proc:
        proc.send_signal(signal.SIGINT)
        assert proc.communicate(timeout=3) == (b'', b'')
        assert proc.returncode == -signal.SIGINT
    with ready('kimi', path, 120) as proc:
        path.unlink()
        assert proc.communicate(timeout=3) == (b'', b'ERROR\n')
        assert proc.returncode == 1
    print('PASS Ctrl+C 与观察期间文件消失均放弃报告', flush=True)


def check_counts(meters):
    for value in meters.values():
        if isinstance(value, dict):
            check_counts(value)
        else:
            assert isinstance(value, int) and 0 <= value <= 5


def check_follow(tool, path, data, seconds):
    rows = data.splitlines(keepends=True)
    path.write_bytes(rows[-1])
    started = monotonic()
    with ready(tool, path, seconds) as proc:
        with path.open('ab') as out:
            out.writelines(rows[:-1])
            out.flush()
            sleep(0.4)
            assert not select([proc.stdout, proc.stderr], [], [], 0)[0]
            out.write(rows[-1])
        stdout, stderr = proc.communicate(timeout=seconds + 3)
        assert proc.returncode == 0 and not stderr and monotonic() - started >= seconds
    assert stdout.endswith(b'\n') and stdout.count(b'\n') == 1
    for secret in (VERSION, path.name, path.parent.name, '.work/', '/Users/', 'demo-', '-demo',
                   'synthetic', '173568960', '2025-01-01', 'context.append_loop_event'):
        assert secret.encode() not in stdout
    report = json.loads(stdout)
    meters, points = report['meters'], report['timeline']
    check_counts(meters)
    assert meters['verifiedVersion'] is False and meters['invalid'] == 0
    assert meters['lines'] == len(rows) and not meters['partialTail']
    kinds = [point['kind'] for point in points]
    aliases = [point.get('responseAlias') for point in points]
    if tool == 'kimi':
        assert meters['terminals'] == 1 and meters['kimi']['usageRecords'] == 1
        assert kinds == ['stepBegin', 'stepEnd', 'usageRecord']
        assert aliases == [None, 'r1', None]
    else:
        assert meters['countRecords'] == 1 and meters['tokenUsageRecords'] == 1
        assert meters['usageRecords'] == 2 and meters['sharedResponseIds'] == 1
        assert kinds == ['sessionMeta', 'tokenCount', 'tokenUsage', 'usage', 'usage']
        assert aliases == [None, None, 'r1', 'r1', 'r2']
    reads = [point['firstReadTimeMs'] for point in points]
    assert reads == sorted(reads) and 0 <= reads[0] < reads[-1] < seconds * 1000
    assert report['polls'] >= 2 and reads[-1] <= report['lastReadTimeMs']
    assert 0 < report['maxPollGapMs'] <= report['lastReadTimeMs']
    for point in points:
        # Both fixture clocks precede this run; only the local read times are comparable.
        assert point.get('sourceTimeMs') is None
        assert isinstance(point['hasOutput'], bool)
        for key, value in point.items():
            if type(value) is int:
                assert key in ('firstReadTimeMs', 'segment')
    print('PASS', tool, '基线排除、分批追加、相对时间、脱敏与限时退出', flush=True)


if __name__ == '__main__':
    if len(sys.argv) != 1 or os.name != 'posix' or not __debug__ or WORK.is_symlink():
        sys.exit('拒绝运行：仅支持 Unix、无参数、启用断言的本地隔离烟测')
    if not EXAMPLE.is_file():
        sys.exit('请先构建 observe_follow')
    stage = '准备夹具与命令拒绝'
    try:
        with TemporaryDirectory(prefix='smoke-follow-', dir=WORK) as directory:
            wire = Path(directory) / 'wire.jsonl'
            kimi = (FIXTURES / 'kimi-nested/wire.jsonl').read_bytes()
            wire.write_bytes(kimi)
            check_rejections(wire)
            stage = 'READY、中断与运行期错误'
            check_abort(wire)
            stage = '追加与汇总'
            rollout = Path(directory) / 'rollout-smoke.jsonl'
            codex = (FIXTURES / 'codex-meters/rollout.jsonl').read_bytes()
            failed = []
            for case in [('kimi', wire, kimi, 1), ('codex', rollout, codex, 2)]:
                try:
                    check_follow(*case)
                except AssertionError:
                    failed.append(case[0])
            if failed:
                sys.exit('失败：' + '、'.join(failed) + stage)
    except subprocess.TimeoutExpired:
        sys.exit('超时：' + stage)
    except (AssertionError, OSError, ValueError, KeyError, TypeError, IndexError):
        sys.exit('失败：' + stage)
