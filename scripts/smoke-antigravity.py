"""Exercise the static Antigravity CLI with generated data in a private project directory."""
import json
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory


ROOT = Path(__file__).resolve().parents[1]
EXAMPLE = ROOT / 'src-tauri/target/debug/examples/observe_antigravity'
WORK = ROOT / '.work'
VERSION = '42.3.19'
APP = 'antigravity_app'
IDE = 'antigravity_ide'
SUFFIX = 'brain/test-private/.system_generated/logs/transcript.jsonl'


def call(root, args, data):
    return subprocess.run([EXAMPLE, *args], cwd=root, input=data, capture_output=True, timeout=4)


def reject(root, args, data, message=b'INVALID\n'):
    run = call(root, args, data)
    assert run.returncode == 1 and not run.stdout and run.stderr == message


def request(path, confirmation):
    return bytes(path) + b'\n' + confirmation + b'\n'


def inspect(root, path, client, confirmation):
    path.parent.mkdir(parents=True)
    data = (
        json.dumps({
            'client': client, 'clientVersion': VERSION, 'conversationId': 'private-session',
            'responseId': 'private-response', 'parentConversationId': 'private-parent',
            'model': 'private-model', 'timestamp': 'private-time', 'durationMs': 123456,
            'usageMetadata': {'promptTokenCount': 123458, 'candidatesTokenCount': 987654,
                              'cachedContentTokenCount': 0, 'totalTokenCount': 1111112},
        }).encode() + b'\n'
        b'{"payload":{"totalUsage":{"cacheWrite":987654}}}\n'
        b'{"type":"private-kind","message":{"usage":{"output":123456}}}\n'
        b'{"text":"private-text"}\n'
        b'not-json-private\n'
        b'{"type":"private-tail"}'
    )
    path.write_bytes(data)
    instruction = request(path, confirmation)
    if client == IDE:
        instruction = instruction.replace(b'\n', b'\r\n')
    result = call(root, [client, VERSION], instruction)
    assert result.returncode == 0 and not result.stderr
    assert result.stdout.count(b'\n') == 1 and result.stdout.endswith(b'\n')
    for secret in (VERSION.encode(), b'private', b'.jsonl', b'123456', b'987654', bytes(root)):
        assert secret not in result.stdout
    assert json.loads(result.stdout) == {
        'lines': 5, 'partialTail': True, 'invalid': 1, 'unknown': 1,
        'withoutUsage': 1, 'withUsage': 2, 'usageMetadata': 1, 'cumulative': 1,
        'input': 1, 'output': 1, 'total': 1, 'cacheRead': 1, 'cacheWrite': 1,
        'withSession': 1, 'withResponse': 1, 'withParent': 1, 'withModel': 1,
        'withTimestamp': 1, 'withDuration': 1,
        'roleSource': 0, 'unknownSource': 0, 'withClient': 1, 'withClientVersion': 1,
        'thoughts': 0,
    }
    assert path.read_bytes() == data


def main(root):
    app = root / 'antigravity' / SUFFIX
    ide = root / 'antigravity-ide' / SUFFIX
    inspect(root, app, APP, b'INSPECT_APP')
    inspect(root, ide, IDE, b'INSPECT_IDE')
    print('PASS Antigravity App and IDE anonymous static counts, CRLF, partial tail and no writes')

    args = [APP, VERSION]
    valid = request(app, b'INSPECT_APP')
    for bad_args in ([], [APP], ['antigravity_cli', VERSION], ['kimi', VERSION],
                     args + [str(app)], args + ['follow', '120']):
        reject(root, bad_args, valid)
    for bad in (b'', bytes(app) + b'\n', valid[:-1], valid + b'\n', valid + valid,
                request(Path('transcript.jsonl'), b'INSPECT_APP'), request(app, b'INSPECT_IDE'),
                request(app, b'INSPECT_APP '), request(app, b'INSPECT_APP\x00'),
                request(app, b'SNAPSHOT'), request(app, b'FOLLOW_SET'),
                b'\xff' + valid, b'/' * 4097 + valid, b'/\x00' + valid):
        reject(root, args, bad)
    reject(root, [IDE, VERSION], request(ide, b'INSPECT_APP'))
    reject(root, args, request(ide, b'INSPECT_APP'), b'SELECTION\n')
    reject(root, [APP, '42.3.20'], valid, b'MISMATCH\n')
    reject(root, [APP, '*'], valid, b'SELECTION\n')
    print('PASS Antigravity exact separate confirmations, client, version and single-file scope')

    events = (
        b'{"source":"MODEL","type":"text","model":"private-model"}\n'
        b'{"source":"system","type":"text"}\n'
        b'{"source":"private-origin","usage":{"output":100}}\n'
        b'{"source":"assistant","payload":{"response":{"usageMetadata":{"thoughtsTokenCount":5,'
        b'"promptTokenCount":13,"candidatesTokenCount":8}}}}\n'
    )
    app.write_bytes(events)
    run = call(root, args, valid)
    assert run.returncode == 0 and not run.stderr and b'private' not in run.stdout
    summary = json.loads(run.stdout)
    assert (summary['withUsage'], summary['withoutUsage'], summary['unknown']) == (1, 2, 1)
    assert (summary['roleSource'], summary['unknownSource'], summary['withClient']) == (3, 1, 0)
    assert (summary['output'], summary['thoughts'], summary['usageMetadata']) == (1, 1, 1)
    assert app.read_bytes() == events
    app.write_bytes(events + b'{"source":"model","payload":{"response":{"client":"antigravity_ide"}}}\n')
    reject(root, args, valid, b'MISMATCH\n')
    print('PASS Antigravity role sources, quarantined origins, nested usage and explicit conflicts')

    alias = root / 'alias' / 'antigravity'
    alias.parent.mkdir()
    alias.symlink_to(root / 'antigravity', target_is_directory=True)
    reject(root, args, request(alias / SUFFIX, b'INSPECT_APP'), b'UNAVAILABLE\n')
    for excess in (b'{}\n' * 513, b'x' * (256 * 1024 + 1), b' ' * (2 * 1024 * 1024 + 1)):
        app.write_bytes(excess)
        reject(root, args, valid, b'LIMIT\n')
    print('PASS Antigravity aliases and over-budget files fail without any partial report')


if __name__ == '__main__':
    if len(sys.argv) != 1 or not __debug__ or not WORK.is_dir() or WORK.is_symlink():
        sys.exit('Requires project .work, assertions enabled and no arguments')
    with TemporaryDirectory(dir=WORK, prefix='smoke-antigravity-') as temp:
        main(Path(temp))
