"""Exercise observe_set using only isolated copies of the synthetic b2 fixtures."""
from contextlib import contextmanager
import json
import os
from pathlib import Path
import re
from select import select
import signal
import subprocess
import sys
from tempfile import TemporaryDirectory
from time import monotonic, sleep


ROOT = Path(__file__).resolve().parents[1]
EXAMPLE = ROOT / 'src-tauri/target/debug/examples/observe_set'
FIXTURES = ROOT / 'src-tauri/tests/fixtures/b2'
WORK = ROOT / '.work'
VERSION = '0.1-set-private'


def check_rejections(root):
    path = root / 'wire.jsonl'
    path.write_bytes((FIXTURES / 'wire.jsonl').read_bytes())
    line = bytes(path) + b'\n'
    missing = bytes(root / 'missing/wire.jsonl') + b'\n'
    base = ['kimi', VERSION]
    oversized = root / 'oversized' / 'wire.jsonl'
    oversized.parent.mkdir()
    with oversized.open('wb') as out:
        out.truncate(2 * 1024 * 1024 + 1)

    def reject(args, data, error=b'INVALID\n'):
        result = subprocess.run([EXAMPLE, *args], input=data, cwd=root,
                                capture_output=True, timeout=4)
        assert result.returncode == 1 and not result.stdout and result.stderr == error

    for mode, answer, other, suffix in [('snapshot', b'SNAPSHOT', b'FOLLOW_SET', []),
                                         ('follow', b'FOLLOW_SET', b'SNAPSHOT', ['1']),
                                         ('archive', b'ARCHIVE_SET', b'SNAPSHOT', ['1'])]:
        args = base + [mode, '1', *suffix]
        confirm = answer + b'\n'
        for argv in ([], args[:-1], args + [str(path)], ['other', *args[1:]],
                     base + ['unknown', '1', *suffix]):
            reject(argv, line + confirm)
        for count in ('', '0', '5', '+1', '-1', '1.0', ' 1', '1 ', '18446744073709551616'):
            reject(base + [mode, count, *suffix], line + confirm)
        for bad in (b'', answer, b'\n', other + b'\n', b'FOLLOW\n', confirm.lower(),
                    b' ' + confirm, answer + b' \n', answer + b'\r\r\n', answer + b'\x00\n'):
            reject(args, line + bad)
        for bad in (b'', bytes(path), b'wire.jsonl\n', b'\n', b'\xff\n',
                    bytes(root) + b'/\rwire.jsonl\n', bytes(path) + b'\x00\n',
                    b'/' * (4097 - len(bytes(path))) + line):
            reject(args, bad + confirm)
        two = base + [mode, '2', *suffix]
        reject(two, line + confirm)
        reject(two, line + b'wire.jsonl\n' + confirm)
        reject(args, line + line + confirm)
        reject(two, missing + line + other + b'\n')
        reject(two, line + missing + confirm, b'ERROR\n')
        reject(two, line * 2 + confirm, b'ERROR\n')
        reject(two, line + bytes(oversized) + b'\n' + confirm, b'ERROR\n')
        limit = b'/' * (4097 - len(missing)) + missing
        reject(two, line + limit + confirm, b'ERROR\n')
        reject(two, line + b'/' + limit + confirm)
        reject(base + [mode, '5', *suffix], line * 5 + confirm)
        reject(['kimi', 'bad/version', *args[2:]], line + confirm, b'ERROR\n')
    for seconds in ('', '0', '121', '+1', '-1', '1.0', ' 1', '1 '):
        reject(base + ['follow', '1', seconds], line + b'FOLLOW_SET\n')
        reject(base + ['archive', '1', seconds], line + b'ARCHIVE_SET\n')
    reject(base + ['archive', '1', '1'], line + b'FOLLOW_SET\n')
    reject(['codex', VERSION, 'archive', '1', '1'], line + b'ARCHIVE_SET\n')
    print('PASS 参数、路径、分模式精确确认与整组启动失败', flush=True)


def encode(record):
    return json.dumps(record).encode() + b'\n'


def kimi_end():
    step = json.loads((FIXTURES / 'wire.jsonl').read_bytes().splitlines()[2])
    step['sessionId'] = 'session-private'
    return encode(step)


def request(paths, answer):
    return b'\r\n'.join([*(bytes(path) for path in paths), answer, b''])


def check_counts(data):
    for value in data.values():
        if isinstance(value, dict):
            check_counts(value)
        else:
            assert isinstance(value, int) and 0 <= value <= 8


def safe_json(stdout):
    assert stdout.endswith(b'\n') and stdout.count(b'\n') == 1
    for secret in (VERSION, '.work/', '/Users/', 'worker', 'session-private', 'step-a', 'step-b',
                   '"turn"', '"msg"', 'thread-b2', 'response-a', 'synthetic', '173568960',
                   '2025-01-01', 'context.append_loop_event', 'smoke-set-', '.jsonl'):
        assert secret.encode() not in stdout
    return json.loads(stdout)


def report(stdout, paths):
    result = safe_json(stdout)
    assert set(result) == {'files', 'comparison'} and len(result['files']) == len(paths)
    for item in result['files']:
        check_counts(item['meters'])
        assert item['meters']['verifiedVersion'] is False and item['meters']['invalid'] == 0
    check_counts(result['comparison'])
    return result


def snapshot(tool, paths):
    run = subprocess.run([EXAMPLE, tool, VERSION, 'snapshot', str(len(paths))],
                         cwd=paths[0].parent, input=request(paths, b'SNAPSHOT'),
                         capture_output=True, timeout=4)
    assert run.returncode == 0 and not run.stderr
    result = report(run.stdout, paths)
    assert all(set(item) == {'meters'} for item in result['files'])
    return result


@contextmanager
def process(tool, paths, *args):
    proc = subprocess.Popen([EXAMPLE, tool, VERSION, *args], cwd=paths[0].parent,
                            stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    try:
        yield proc
    finally:
        if proc.poll() is None:
            proc.kill()
        proc.wait(timeout=4)
        proc.stdin.close()
        proc.stdout.close()
        proc.stderr.close()


@contextmanager
def ready(tool, paths, seconds, mode='follow'):
    with process(tool, paths, mode, str(len(paths)), str(seconds)) as proc:
        proc.stdin.write(request(paths, b'ARCHIVE_SET' if mode == 'archive' else b'FOLLOW_SET'))
        proc.stdin.flush()
        readable = select([proc.stdout, proc.stderr], [], [], 4)[0]
        assert readable == [proc.stderr]
        if mode == 'archive':
            yield proc, archive_answer(proc)
        else:
            assert proc.stderr.read1(6) == b'READY\n'
            yield proc


def archive_answer(proc):
    match = re.fullmatch(rb'READY ([0-9a-f]{16})\n', proc.stderr.readline(24))
    assert match
    return b'AFTER ' + match[1]


def check_confirmation(root):
    for mode, answer, suffix in [('snapshot', b'SNAPSHOT', []), ('follow', b'FOLLOW_SET', ['1'])]:
        path = root / f'rollout-{mode}.jsonl'
        with process('codex', [path], mode, '1', *suffix) as proc:
            proc.stdin.write(bytes(path) + b'\n')
            proc.stdin.flush()
            assert not select([proc.stdout, proc.stderr], [], [], 0.2)[0]
            path.write_bytes((FIXTURES / 'rollout-baseline.jsonl').read_bytes())
            stdout, stderr = proc.communicate(answer + b'\n', timeout=4)
            assert proc.returncode == 0
            assert stderr == (b'READY\n' if suffix else b'')
            item = report(stdout, [path])['files'][0]
            if suffix:
                assert item['meters']['lines'] == 0 and item['timeline'] == []
            else:
                assert item['meters']['lines'] == 2 and 'timeline' not in item
    print('PASS 两种模式均等待确认，动态排除确认前写入的行', flush=True)


def check_abort(root):
    paths = [root / f'rollout-{i}.jsonl' for i in range(4)]
    for path in paths:
        path.write_bytes((FIXTURES / 'rollout-baseline.jsonl').read_bytes())
    with ready('codex', paths, 120) as proc:
        proc.send_signal(signal.SIGINT)
        assert proc.communicate(timeout=3) == (b'', b'')
        assert proc.returncode == -signal.SIGINT
    with ready('codex', paths, 120) as proc:
        paths[-1].unlink()
        assert proc.communicate(timeout=3) == (b'', b'ERROR\n')
        assert proc.returncode == 1
    print('PASS 四文件 READY、Ctrl+C 和末文件丢失时放弃整组报告', flush=True)


def follow(tool, paths, additions, expected):
    started = monotonic()
    with ready(tool, paths, 1) as proc:
        for path, data in zip(paths, additions):
            with path.open('ab') as out:
                out.write(data)
        sleep(0.25)
        assert not select([proc.stdout, proc.stderr], [], [], 0)[0]
        stdout, stderr = proc.communicate(timeout=4)
        assert proc.returncode == 0 and not stderr and monotonic() - started >= 1
    result = report(stdout, paths)
    for index, (item, kinds) in enumerate(zip(result['files'], expected), 1):
        assert item['meters']['lines'] == len(kinds) and not item['meters']['partialTail']
        assert item['polls'] >= 2 and 0 < item['maxPollGapMs'] <= item['lastReadTimeMs']
        assert [point['kind'] for point in item['timeline']] == kinds
        for point in item['timeline']:
            assert 0 <= point['firstReadTimeMs'] <= item['lastReadTimeMs']
            assert point.get('sourceTimeMs') is None
            alias = None if point['kind'] == 'sessionMeta' else f'f{index}-r1'
            assert point.get('responseAlias') == alias
    counts = result['comparison']
    assert counts['records'] == counts['keyedRecords'] == 2
    assert counts['distinctKeys'] == counts['repeatedKeys'] == counts['crossFileKeys'] == 1
    assert counts['matchingKeys'] == counts['contexts'] == 1
    assert counts['conflictingKeys'] == counts['inconclusiveKeys'] == 0
    print('PASS', tool, '排除各文件基线、跨文件追加、脱敏时间线与限时退出', flush=True)


def check_kimi(root):
    paths = [root / folder / 'wire.jsonl' for folder in ('first', 'second')]
    step = kimi_end()
    for path in paths:
        path.parent.mkdir()
        path.write_bytes((FIXTURES / 'wire.jsonl').read_bytes())
    paths[1].write_bytes(step[:-1])
    follow('kimi', paths, [step, b'\n' + step], [['stepEnd'], ['stepEnd']])


def check_codex(root):
    paths = [root / f'rollout-{name}.jsonl' for name in ('usage', 'tokens')]
    for path in paths:
        path.write_bytes((FIXTURES / 'rollout-baseline.jsonl').read_bytes())
    rows = (FIXTURES / 'rollout-synthetic.jsonl').read_bytes().splitlines(keepends=True)
    token = json.loads(rows[2])
    payload = token['payload']
    payload['token_usage'] = payload.pop('usage')
    follow('codex', paths, [rows[0] + rows[2], rows[0] + encode(token)],
           [['sessionMeta', 'usage'], ['sessionMeta', 'tokenUsage']])
    replay = snapshot('codex', paths)
    assert [item['meters']['lines'] for item in replay['files']] == [4, 4]
    counts = replay['comparison']
    assert counts['records'] == 4 and counts['crossFileKeys'] == 1
    assert counts['inconclusiveKeys'] == 1 and counts['matchingKeys'] == 0
    print('PASS Codex 快照包含旧基线，缺模型时不判匹配', flush=True)


def check_replay(root):
    paths = [root / str(i) / 'wire.jsonl' for i in range(4)]
    for path in paths:
        path.parent.mkdir()
        path.write_bytes(kimi_end())
    paths[0].write_bytes(kimi_end() * 2)
    result = snapshot('kimi', paths)
    assert [item['meters']['terminals'] for item in result['files']] == [2, 1, 1, 1]
    assert result['comparison'] == {
        'records': 5, 'keyedRecords': 5, 'distinctKeys': 1, 'repeatedKeys': 1,
        'crossFileKeys': 1, 'matchingKeys': 1, 'conflictingKeys': 0, 'inconclusiveKeys': 0,
        'contexts': 1, 'parentReferences': 0, 'linkedParents': 0, 'ambiguousParents': 0,
        'crossFile': {'matching': 1, 'conflicting': 0, 'inconclusive': 0,
                      'sameMeters': 1, 'sameModels': 1, 'sameDurations': 1},
    }
    assert snapshot('kimi', paths) == result
    assert snapshot('kimi', paths[:1])['comparison']['crossFileKeys'] == 0
    print('PASS Kimi 单文件及四文件静态重放、顺序、跨文件重复与脱敏', flush=True)


def check_archive(root):
    paths = [root / f'archive-{i}' / 'wire.jsonl' for i in range(2)]
    for path in paths:
        path.parent.mkdir()
    first = kimi_end()
    second = first.replace(b'step-a', b'step-b')
    paths[0].write_bytes(first)
    # The second confirmation cannot be sent with the initial request.
    with process('kimi', paths[:1], 'archive', '1', '4') as proc:
        stdout, stderr = proc.communicate(request(paths[:1], b'ARCHIVE_SET') + b'AFTER\n', timeout=4)
        assert proc.returncode == 1 and not stdout and re.fullmatch(
            rb'READY [0-9a-f]{16}\nINVALID\n', stderr)
    with process('kimi', paths, 'archive', '2', '120') as proc:
        proc.stdin.write(b''.join(bytes(path) + b'\n' for path in paths))
        proc.stdin.flush()
        assert not select([proc.stdout, proc.stderr], [], [], .2)[0]
        paths[1].write_bytes(second)
        proc.stdin.write(b'ARCHIVE_SET\n')
        proc.stdin.flush()
        assert select([proc.stdout, proc.stderr], [], [], 4)[0] == [proc.stderr]
        answer = archive_answer(proc)
        changed = json.loads(second)
        changed['event']['usage']['output'] += 1
        paths[1].write_bytes(encode(changed))
        assert not select([proc.stdout, proc.stderr], [], [], .1)[0]
        stdout, stderr = proc.communicate(answer + b'\r\n', timeout=4)
        assert proc.returncode == 0 and not stderr and answer[6:] not in stdout
        result = safe_json(stdout)
        assert set(result) == {'files'} and len(result['files']) == 2
        for index, item in enumerate(result['files']):
            assert set(item) == {'before', 'after', 'contentChanged', 'keys'}
            assert item['contentChanged'] is bool(index)
            for side in ('before', 'after'):
                check_counts(item[side])
                assert item[side]['terminals'] == 1 and item[side]['verifiedVersion'] is False
            assert item['keys'] == {
                'before': 1, 'after': 1, 'shared': 1, 'matching': 1 - index,
                'conflicting': index, 'inconclusive': 0, 'sameMeters': 1 - index,
                'sameModels': 1, 'sameDurations': 1,
            }
    with ready('kimi', paths, 4, 'archive') as (proc, current):
        # The same two keys in the opposite files must not match either pair.
        paths[0].write_bytes(second)
        paths[1].write_bytes(first)
        assert current != answer
        stdout, stderr = proc.communicate(current + b'\n', timeout=4)
        assert proc.returncode == 0 and not stderr
        items = safe_json(stdout)['files']
        assert len(items) == 2 and all(i['keys']['shared'] == 0 for i in items)
    with ready('kimi', paths, 4, 'archive') as (proc, current):
        paths[1].rename(paths[1].with_suffix('.old'))
        paths[1].write_bytes(first)
        assert proc.communicate(current + b'\n', timeout=4) == (b'', b'ERROR\n')
        assert proc.returncode == 1
    for bad in (b'', b'AFTER', b'AFTER \n', b'after\n', b'ARCHIVE_SET\n', b'AFTER\x00\n', answer + b'\n'):
        with ready('kimi', paths, 4, 'archive') as (proc, _):
            assert proc.communicate(bad, timeout=4) == (b'', b'INVALID\n')
            assert proc.returncode == 1
    with ready('kimi', paths, 1, 'archive') as (proc, _):
        proc.stdin.write(b'AFTE')
        proc.stdin.flush()
        start = monotonic()
        assert proc.wait(timeout=4) == 1 and monotonic() - start >= .9
        assert proc.stdout.read() == b'' and proc.stderr.read() == b'ERROR\n'
    print('PASS Kimi 归档前后按文件对照、冲突、换档拒绝、双确认及限时取消', flush=True)


if __name__ == '__main__':
    if len(sys.argv) != 1 or os.name != 'posix' or not __debug__ or WORK.is_symlink():
        sys.exit('拒绝运行：仅支持 Unix、无参数、启用断言的本地隔离烟测')
    if not EXAMPLE.is_file():
        sys.exit('请先构建 observe_set')
    stage = '参数与确认'
    try:
        with TemporaryDirectory(prefix='smoke-set-', dir=WORK) as directory:
            root = Path(directory)
            check_rejections(root)
            stage = '延迟确认'
            check_confirmation(root)
            stage = 'READY 与整组中断'
            check_abort(root)
            stage = 'Kimi 快照重放'
            check_replay(root)
            stage = 'Kimi 动态追加'
            check_kimi(root)
            stage = 'Codex 动态追加'
            check_codex(root)
            stage = 'Kimi 归档前后'
            check_archive(root)
    except subprocess.TimeoutExpired:
        sys.exit('超时：' + stage)
    except (AssertionError, OSError, ValueError, KeyError, TypeError, IndexError) as exc:
        trace = exc.__traceback__
        while trace.tb_next:
            trace = trace.tb_next
        sys.exit(f'失败：{stage}（第 {trace.tb_lineno} 行）')
