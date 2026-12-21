"""Run the debug dashboard with a disposable, synthetic macOS home."""
import argparse
import copy
from contextlib import contextmanager
from datetime import datetime, timedelta, timezone
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import sys
import tempfile
import time

ROOT = Path(__file__).resolve().parents[1]
BINARY = ROOT / 'src-tauri/target/debug/agent-usage-monitor'
FIXTURE = ROOT / 'src-tauri/tests/fixtures/alpha/signals.json'
PROFILE = '''(version 1) (allow default)
(deny network-outbound (remote ip "*:*"))
(deny network-bind network-inbound (local ip "*:*"))'''


class Isolated:
    def __init__(self, root):
        self.root = root
        self.data = root / 'data/usage.sqlite3'
        self.kimi = root / 'kimi/sessions/wm_demo/session_A/agents/primary/wire.jsonl'
        self.codex = root / 'codex/sessions/2025/01/01/rollout-demo.jsonl'
        self.archive = root / 'codex/archived_sessions/rollout-demo.jsonl'
        self.fixture = json.loads(FIXTURE.read_text(encoding='utf8'))
        self.env = {
            'HOME': str(root / 'home'), 'CFFIXED_USER_HOME': str(root / 'home'),
            'TMPDIR': str(root / 'tmp') + '/', 'PATH': '/usr/bin:/bin', 'LANG': 'en_US.UTF-8',
            'AUM_SYNTHETIC_ALPHA': '1',
        }
        for directory in (self.data.parent, root / 'home', root / 'tmp', self.kimi.parent,
                          self.codex.parent, self.archive.parent):
            directory.mkdir(mode=0o700, parents=True)
        self.kimi.touch(mode=0o600)
        self.write(self.codex, self.fixture['header'])

    @staticmethod
    def encode(record):
        return (json.dumps(record, separators=(',', ':'), ensure_ascii=False) + '\n').encode('utf8')

    def write(self, path, *records):
        with path.open('ab') as out:
            for record in records:
                out.write(self.encode(record))

    def batch(self, key, epoch=None):
        for record in copy.deepcopy(self.fixture[key]):
            if epoch is not None:
                offset = datetime.fromisoformat(record['timestamp'].replace('Z', '+00:00')).timestamp() - self.fixture['epochMs'] / 1000
                record['timestamp'] = timestamp(epoch + timedelta(seconds=offset))
            self.write(self.kimi if record['alpha']['session'] == 'A' else self.codex, record)

    def start(self, probe=False):
        env = self.env.copy()
        if probe:
            env.update(AUM_SMOKE_TEST='1', AUM_SMOKE_SCENARIO='alpha')
        return subprocess.Popen(['/usr/bin/sandbox-exec', '-p', PROFILE, str(BINARY)], env=env,
                                stdin=subprocess.PIPE if probe else subprocess.DEVNULL,
                                stdout=subprocess.PIPE if probe else subprocess.DEVNULL,
                                stderr=subprocess.DEVNULL, cwd=self.root)

    def enable_antigravity(self, epoch=None):
        # Only the known, independently attested first line of each project
        # fixture enters the demo. The preview also has non-bookable examples.
        paths = []
        for client, folder in [('app', 'antigravity'), ('ide', 'antigravity-ide')]:
            path = self.root / folder / 'brain/demo-session/.system_generated/logs/transcript.jsonl'
            path.parent.mkdir(parents=True, mode=0o700)
            path.touch(mode=0o600, exist_ok=False)
            fixture = FIXTURE.parent.parent / 'antigravity' / (client + '.jsonl')
            record = json.loads(fixture.read_text(encoding='utf8').splitlines()[0])
            if epoch is not None:
                record['timestamp'] = timestamp(epoch - timedelta(seconds=2))
            self.write(path, record)
            paths.append(path)
        self.env['AUM_SYNTHETIC_ANTIGRAVITY'] = '1'
        return tuple(paths)

    def append_antigravity(self, ide, at):
        self.write(ide, {'type': 'aum.antigravity.response.v1', 'source': 'antigravity_ide',
                         'conversationId': 'demo-session', 'responseId': 'demo-second',
                         'timestamp': at, 'modelName': 'gemini-example', 'usage': {'output': 5},
                         'content': 'SENTINEL', 'toolArguments': {'sample': 'SENTINEL'}})

    def enable_beta(self, interactive=False):
        """Select only the packaged four-source demo. Never reuse an existing profile."""
        app, ide = self.enable_antigravity()
        inputs = FIXTURE.parent.parent / 'ac1-01'
        self.kimi.write_bytes((inputs / 'wire.jsonl').read_bytes().splitlines(True)[1])
        codex = (inputs / 'rollout.jsonl').read_bytes().splitlines(True)
        self.codex.write_bytes(codex[0] + codex[2])
        self.codex.chmod(0o600)
        for path, client in ((app, 'app'), (ide, 'ide')):
            raw = (inputs.parent / 'antigravity' / (client + '.jsonl')).read_bytes()
            path.write_bytes(raw.splitlines(True)[0])
        owner = self.root / 'data/beta'
        owner.mkdir(mode=0o700)
        self.data = owner / 'local-data/usage.sqlite3'
        self.env['AUM_SYNTHETIC_BETA'] = 'interactive-initialize' if interactive else 'initialize'
        return app, ide

    def select(self, sql):
        db = sqlite3.connect(self.data.as_uri() + '?mode=ro', uri=True, timeout=2)
        try:
            return db.execute(sql).fetchall()
        finally:
            db.close()


@contextmanager
def isolated():
    work = ROOT / '.work'
    if sys.platform != 'darwin' or not os.access(BINARY, os.X_OK):
        raise RuntimeError('需要 macOS 与已构建的 Tauri debug 程序。')
    if work.is_symlink():
        raise RuntimeError('需要项目内的隔离目录。')
    work.mkdir(mode=0o700, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=work, prefix='alpha-') as path:
        yield Isolated(Path(path))


def timestamp(dt):
    return dt.isoformat(timespec='milliseconds').replace('+00:00', 'Z')


def historical_step(key, at, model='alpha'):
    payload = {'usage': {'new_input_tokens': 100, 'cache_read_tokens': 400,
                         'cache_write_tokens': 50, 'output_tokens': 20}}
    if model is not None:
        payload['model'] = model
    return {'alpha': {'session': 'A', 'agent': 'one', 'response': key},
            'type': 'step.end', 'timestamp': at, 'payload': payload}


def demo(run, antigravity=False):
    now = datetime.now(timezone.utc)
    if antigravity:
        _, ide = run.enable_antigravity(now)
    run.write(run.kimi, *(historical_step(f'example-{i}', timestamp(now - timedelta(minutes=i * 12 + 1)),
                                         'alpha' if i % 4 else 'demo-missing-price') for i in range(36)))
    with run.start() as process:
        deadline = time.monotonic() + 15
        while time.monotonic() < deadline and process.poll() is None:
            if run.data.exists():
                try:
                    if run.select('SELECT count(*) FROM sync_source_success') == [(2,)]:
                        break
                except sqlite3.OperationalError:
                    pass
            time.sleep(.2)
        else:
            if process.poll() is None:
                process.terminate()
            raise RuntimeError('合成采集未就绪。')
        print('隔离合成看板已启动。即将追加三路计数、终态与计时样本。关闭窗口后继续采集，按 ⌘Q 退出并清理。')
        print(f'本次临时价目：.work/{run.root.name}/data/model-pricing.json（建议原子替换）', flush=True)
        epoch = datetime.now(timezone.utc)
        for key, second in [('first', 1), ('second', 3), ('end', 6), ('speed', 9)]:
            try:
                return process.wait(timeout=max(.05, (epoch + timedelta(seconds=second) - datetime.now(timezone.utc)).total_seconds()))
            except subprocess.TimeoutExpired:
                run.batch(key, epoch)
                if antigravity and key == 'second':
                    run.append_antigravity(ide, timestamp(datetime.now(timezone.utc)))
        return process.wait()


def beta_demo(run):
    _, ide = run.enable_beta()
    print('本机 Beta 合成演示使用固定的 2025-01-01 样本。四个来源共 4 笔，稍后追加 1 笔 IDE 用量。')
    print('仅写入本次隔离账本，按 ⌘Q 退出后移除。', flush=True)
    with run.start() as process:
        try:
            return process.wait(timeout=6)
        except subprocess.TimeoutExpired:
            run.append_antigravity(ide, '2025-01-01T00:00:00.300Z')
        return process.wait()


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description='单窗合成回放；应用退出后移除临时目录。')
    modes = parser.add_mutually_exclusive_group()
    modes.add_argument('--interactive', action='store_true', help='打开隔离 Beta 空账本，手动预览、导入和授权跟读合成样本')
    modes.add_argument('--beta', action='store_true', help='使用独立 v6 账本演示四来源分组导入和跟进')
    modes.add_argument('--antigravity', action='store_true',
                        help='在原合成看板中加入 Antigravity App 和 IDE 的独立记录及增量样例')
    args = parser.parse_args()
    try:
        with isolated() as session:
            if args.interactive:
                session.enable_beta(interactive=True)
                print('隔离 Beta 仅连接四份合成样本。按 ⌘Q 退出后清理本次账本。', flush=True)
                with session.start() as process:
                    sys.exit(process.wait())
            sys.exit(beta_demo(session) if args.beta else demo(session, args.antigravity))
    except (RuntimeError, OSError, sqlite3.Error):
        sys.exit('无法完成隔离启动，请检查 macOS 图形会话和离线调试构建。')
