"""Exercise synthetic collection in a visible Tauri window, outside the WebView."""
from contextlib import contextmanager
import copy
from datetime import datetime, timezone
import hashlib
import json
import os
import re
import selectors
import sqlite3
import subprocess
import sys
import time

from alpha_macos import historical_step, isolated

QUIT = """ObjC.import('AppKit');
function run(argv) {
  const app = $.NSRunningApplication.runningApplicationWithProcessIdentifier(Number(argv[0]));
  return app && !app.isNil() && app.terminate ? 'requested' : 'not requested';
}"""


def check(condition, name):
    if not condition:
        raise RuntimeError(name)


def wait_for(proc, command=None):
    if command:
        proc.stdin.write((command + '\n').encode('ascii'))
        proc.stdin.flush()
    target = ('alpha:ok:' + command if command else 'alpha:loaded').encode('ascii')
    pending = b''
    deadline = time.monotonic() + (12 if command else 35)
    with selectors.DefaultSelector() as selector:
        selector.register(proc.stdout, selectors.EVENT_READ)
        while selector.select(max(0, deadline - time.monotonic())):
            chunk = os.read(proc.stdout.fileno(), 4096)
            if not chunk:
                break
            *lines, pending = (pending + chunk).split(b'\n')
            check(len(pending) <= 4096, 'unexpected output')
            for line in lines:
                if line == target:
                    return
                check(not line.startswith(b'alpha:failed:'), f'window: {command}')
                check(b'SENTINEL' not in line and b'/Users/' not in line, 'unsafe diagnostics')
                if line == b'alpha:presented':
                    print(f'alpha:presented:{command}', file=sys.stderr, flush=True)
                if line.startswith(b'alpha:timing:'):
                    print(line.decode('ascii'), file=sys.stderr, flush=True)
    raise RuntimeError(f'no window acknowledgement: {command or "launch"} (exit {proc.poll()})')


def fingerprint(path):
    return hashlib.sha256(path.read_bytes()).digest(), path.stat().st_mtime_ns


def verify_files(run, protected):
    check(all(fingerprint(p) == before for p, before in protected.items()), 'source or sentinels changed')
    for path in run.data.parent.iterdir():
        check(path.is_file() and path.stat().st_mode & 0o077 == 0, 'storage permissions')
        check(b'SENTINEL' not in path.read_bytes(), 'private data in ledger')
    check(not list((run.root / 'home').rglob('usage.sqlite3')), 'unexpected user ledger')


def no_ip_sockets(proc):
    result = subprocess.run(['/usr/sbin/lsof', '-nP', '-a', '-p', str(proc.pid), '-i'],
                            timeout=10, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    check(result.returncode == 1 and not result.stdout and not result.stderr and proc.poll() is None,
          'unexpected network sockets or inspection failure')


@contextmanager
def window(run, started=None):
    with run.start(probe=True) as proc:
        try:
            wait_for(proc)
            if started:
                started(proc)
            try:
                yield lambda cmd: wait_for(proc, cmd)
            except RuntimeError as error:
                if str(error).startswith('window: '):
                    try:
                        cursors = dict(run.select('SELECT source,CAST(position AS INTEGER) FROM ingest_cursors'))
                        caught_up = {key: cursors.get(key, 0) == path.stat().st_size
                                     for key, path in [('kimi', run.kimi), ('codex', run.codex)]}
                        print(f'alpha:cursorAtEnd:{caught_up}', file=sys.stderr, flush=True)
                    except (OSError, sqlite3.Error):
                        print('alpha:cursorAtEnd:unknown', file=sys.stderr, flush=True)
                raise
            no_ip_sockets(proc)
            result = subprocess.run(['/usr/bin/osascript', '-l', 'JavaScript', '-e', QUIT, str(proc.pid)],
                                    env=run.env, cwd=run.root, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                                    stderr=subprocess.DEVNULL, timeout=10, check=True)
            check(result.stdout.strip() == b'requested' and proc.wait(timeout=10) == 0, 'native quit')
        finally:
            if proc.poll() is None:
                proc.kill()
                proc.wait()


def rows(run):
    return run.select('SELECT source,event_key,first_ingest_seq,raw_model,tokens,charge,revision '
                      'FROM usage_events ORDER BY first_ingest_seq')


def outputs(ledger):
    return {(src, key): json.loads(tokens)['output'] for src, key, _, _, tokens, _, _ in ledger}


def workspace_layout():
    with isolated() as run:
        run.enable_beta()
        with window(run) as ask:
            ask('beta-store-ready')
            for layout in ('light', 'dark', 'narrow'):
                ask('layout-' + layout)
                if os.environ.get('AUM_KEEP_ALPHA_PROOF') == '1':
                    capture_live(run, ask)
                    # The native probe only creates a new file. Retain the
                    # current one inside the private, disposable test home.
                    (run.root / 'data/live.png').rename(run.root / ('layout-' + layout + '.png'))
            ask('layout-light')
            for action in ('collapse', 'show', 'maintenance', 'escape', 'returned',
                           'offset', 'read', 'frozen', 'refreshed'):
                ask('sidebar-' + action)
            check(len(rows(run)) == 4, 'appearance changed usage')
    print('PASS workspace: light/dark 960 pt, compact 440 pt, no overflow, keyboard, focus and scroll freeze', flush=True)


def connected():
    with isolated() as run:
        app, ide = run.enable_beta(interactive=True)
        protected = {p: fingerprint(p) for p in (run.kimi, run.codex, app)}
        owner = run.root / 'data/beta'

        def switched():
            pointer = owner / 'active-store.json'
            check(pointer.is_file() and not pointer.is_symlink(), 'missing active owner')
            name = json.loads(pointer.read_text(encoding='utf8'))['active']['generation']
            check(re.fullmatch(r'generation-[a-f0-9]{64}', name) and not (owner / name).is_symlink(),
                  'unexpected active generation')
            target = owner / name / 'usage.sqlite3'
            check(target != run.data and target.is_file() and not target.is_symlink(), 'no switch')
            run.data = target

        with window(run) as ask:
            def steps(*actions):
                for action in actions:
                    ask('connected-' + action)

            def maintain(kind, *review):
                steps('prepare-' + kind, *review, 'confirm', 'done-' + kind)
                if kind in ('restore', 'rollback', 'rebuild'):
                    switched()

            steps('empty', 'history', 'denial', 'denied', 'read-kimi', 'read-codex', 'read-app',
                  'read-ide', 'preview', 'cancel', 'cancelled')
            check(not rows(run), 'preview or denied grant touched history')
            for _ in range(4):
                steps('again', 'review', 'commit')
            steps('receipts')
            initial = rows(run)
            check(len(initial) == 4 and sum(outputs(initial).values()) == 226
                  and all(row[5] is None for row in initial), 'connected import')
            steps('restart', 'close', 'prices', 'edit', 'edited', 'care',
                  'prepare-backup', 'cancel-plan', 'plan-cancelled')
            maintain('prices', 'price-check')
            check(rows(run) == initial, 'price edit rewrote history')
            maintain('backfill', 'backfill-check')
            steps('priced')
            priced = rows(run)
            check([(row[0], json.loads(row[5])['total']) for row in priced if row[5] is not None]
                  == [('kimi', '0.0012')], 'incorrect backfill')
            maintain('backup')
            steps('history', 'follow', 'following', 'pause', 'paused')
            run.append_antigravity(ide, '2025-01-01T00:00:00.300Z')
            protected[ide] = fingerprint(ide)
            steps('paused')
            check(rows(run) == priced, 'paused follower changed history')
            steps('resume', 'refresh', 'append', 'stop', 'stopped', 'care')
            after = rows(run)
            check(len(after) == 5 and sum(outputs(after).values()) == 231, 'follow not isolated')
            maintain('restore')
            steps('restored')
            check(rows(run) == priced, 'manual restore mismatch')
            maintain('rollback')
            steps('reopened')
            check(rows(run) == after, 'rollback mismatch')
            maintain('rebuild')
            steps('reopened', 'login-on')
            maintain('login', 'login-check')
            steps('close')
            final = rows(run)
            check(outputs(final) == outputs(after), 'rebuild changed usage')
        run.env['AUM_SYNTHETIC_BETA'] = 'interactive-existing'
        with window(run) as ask:
            ask('connected-reopened')
            ask('connected-care')
            ask('connected-saved-preference')
            check(json.loads((owner / 'preferences.json').read_text(encoding='utf8'))['login'] == 'enable',
                  'isolated login preference did not persist')
            check(rows(run) == final, 'reopen changed history')
        verify_files(run, protected)
        for path in owner.rglob('*'):
            check(not path.is_symlink() and path.stat().st_mode & 0o077 == 0, 'unsafe maintenance artifact')
            if path.is_file():
                check(b'SENTINEL' not in path.read_bytes(), 'private data in maintenance artifact')
    print('PASS connected Beta: grants, grouped import, IDE follow, maintenance, simulated login and restart', flush=True)


def beta_store():
    with isolated() as run:
        app, ide = run.enable_beta()
        protected = {p: fingerprint(p) for p in (run.kimi, run.codex, app)}
        with window(run) as ask:
            ask('beta-store-ready')
            initial = rows(run)
            check(len(initial) == 4 and sum(outputs(initial).values()) == 226, 'four-source import')
            check(not (run.root / 'data/usage.sqlite3').exists(), 'unexpected Alpha fallback')
            ask('ag-ide')
            ask('ag-ide-check')
            run.append_antigravity(ide, '2025-01-01T00:00:00.300Z')
            ask('refresh')
            ask('ag-append')
            after = rows(run)
            check(len(after) == 5 and sum(outputs(after).values()) == 231, 'follow changed only IDE')
            protected[ide] = fingerprint(ide)
        run.env['AUM_SYNTHETIC_BETA'] = 'existing'
        with window(run) as ask:
            ask('ag-ide')
            ask('ag-append')
            check(rows(run) == after, 'fresh owner duplicated confirmed imports')
        verify_files(run, protected)
    print('PASS Beta local owner, four-source confirmation, incremental IDE, fresh owner and reopen', flush=True)


def antigravity():
    with isolated() as run:
        app, ide = run.enable_antigravity()

        def unpriced_rows():
            ledger = rows(run)
            check(all(row[5] is None for row in ledger), 'unexpected Antigravity charge without a price')
            return ledger

        with window(run) as ask:
            for action in ('ag-ready', 'ag-app', 'ag-app-check', 'ag-ide', 'ag-ide-check'):
                ask(action)
            check(outputs(unpriced_rows()) == {('antigravity_app', 'demo-first'): 7,
                                              ('antigravity_ide', 'demo-first'): 9}, 'client namespaces')
            run.append_antigravity(ide, '2025-01-01T00:00:00.300Z')
            ask('refresh')
            ask('ag-append')
            first = unpriced_rows()
            check(len(first) == 3 and outputs(first)[('antigravity_ide', 'demo-second')] == 5,
                  'incremental IDE usage')
            protected = {path: fingerprint(path) for path in (app, ide)}
        with window(run) as ask:
            ask('ag-ide')
            ask('ag-append')
            check(unpriced_rows() == first, 'Antigravity history changed after reopen')
        verify_files(run, protected)
    print('PASS Antigravity App and IDE isolated history, append and reopen', flush=True)


def format_review():
    with isolated() as run:
        run.write(run.kimi, historical_step('first', '2025-01-01T00:00:00.100Z'))
        protected = {run.kimi: fingerprint(run.kimi)}
        with window(run) as ask:
            ask('ready')
            ask('first')
            existing = rows(run)
            cursors = run.select('SELECT source,stream,position FROM ingest_cursors ORDER BY source,stream')
            for _ in range(2):
                ask('open-preview')
                ask('review-open')
                ask('review-check')
                ask('review-close')
                ask('first')
                check(rows(run) == existing, 'preview changed ledger')
                check(run.select('SELECT source,stream,position FROM ingest_cursors ORDER BY source,stream') == cursors,
                      'preview changed collection cursors')
            verify_files(run, protected)
    print('PASS Beta format review: open twice, compare, return to collector, stable usage and cursors', flush=True)


def guide_and_prices():
    with isolated() as run:
        run.write(run.kimi, historical_step('guide', '2025-01-01T00:00:00.100Z'))
        protected = {run.kimi: fingerprint(run.kimi)}
        with window(run) as ask:
            ask('ready')
            ask('first')
            existing = rows(run)
            cursors = run.select('SELECT source,stream,position FROM ingest_cursors ORDER BY source,stream')
            for step in ('draft-open', 'draft-check', 'draft-free', 'draft-free-check', 'draft-add',
                         'draft-remove', 'draft-close', 'draft-folded', 'draft-open', 'draft-free-check',
                         'draft-close', 'guide-open', 'guide-codex', 'guide-check', 'guide-preview',
                         'review-open', 'review-check', 'review-close', 'guide-check', 'first',
                         'draft-open', 'draft-free-check', 'draft-close', 'draft-folded'):
                ask(step)
            check(rows(run) == existing, 'guide or draft changed ledger')
            check(run.select('SELECT source,stream,position FROM ingest_cursors ORDER BY source,stream') == cursors,
                  'guide or draft changed cursors')
            check(not run.data.with_name('model-pricing.json').exists(), 'price draft persisted')
            verify_files(run, protected)
    print('PASS Beta sources, guided preview, price draft survives return without writes', flush=True)


def beta_tools():
    with isolated() as run:
        run.write(run.kimi, historical_step('onboarding', '2025-01-01T00:00:00.100Z'))
        protected = {path: fingerprint(path) for path in (run.kimi, run.codex)}
        cursor_query = 'SELECT source,stream,position FROM ingest_cursors ORDER BY source,stream'
        with window(run) as ask:
            ask('ready')
            ask('first')
            ask('beta-closed')
            original = rows(run)
            cursors = run.select(cursor_query)
            for action in ('open', 'pick-app', 'pick-ide', 'preview', 'review', 'confirm', 'first',
                           'cancel', 'restart', 'preview', 'review', 'confirm', 'first', 'last',
                           'result', 'care', 'disabled', 'close', 'return'):
                ask('beta-' + action)
            ask('first')
            check(rows(run) == original, 'in-memory rehearsal changed ledger')
            check(run.select(cursor_query) == cursors, 'in-memory rehearsal changed cursors')
            check(not run.data.with_name('model-pricing.json').exists(), 'maintenance wrote pricing')
        verify_files(run, protected)
    print('PASS Beta first use, cancel and rehearse two sources, disabled maintenance and return', flush=True)


def collection():
    with isolated() as run:
        protected = {}
        for name in ['kimi/config.toml', 'codex/auth.json', 'home/legacy.sqlite3', 'home/user-session.jsonl']:
            sentinel = run.root / name
            sentinel.write_bytes(b'SENTINEL')
            protected[sentinel] = fingerprint(sentinel)
        step = historical_step('first', '2025-01-01T00:00:00.100Z')
        step['text'] = 'SENTINEL_BODY'
        step['arguments'] = ['SENTINEL_TOOL']
        run.write(run.kimi, step)
        protected[run.kimi] = fingerprint(run.kimi)
        with window(run) as ask:
            ask('ready')
            ask('first')
            verify_files(run, protected)
            first = rows(run)
            check(outputs(first) == {('kimi', 'first'): 20}, 'initial import')
            check(json.loads(first[0][5])['total'] == '0.000605', 'precise price')
            before = run.select("SELECT position FROM ingest_cursors WHERE source='kimi'")
            success = run.select("SELECT last_success_ms FROM sync_source_success WHERE source='kimi'")
            line = run.encode(historical_step('later', '2025-01-01T00:00:00.200Z'))
            with run.kimi.open('ab') as stream:
                stream.write(line[:-1])
            ask('half')
            ask('clock-1735689601000')
            ask('half')
            check(rows(run) == first and run.select("SELECT position FROM ingest_cursors WHERE source='kimi'") == before,
                  'partial line must not advance')
            check(run.select("SELECT last_success_ms FROM sync_source_success WHERE source='kimi'") == success,
                  'partial line success')
            with run.kimi.open('ab') as stream:
                stream.write(line[-1:])
            protected[run.kimi] = fingerprint(run.kimi)
            ask('appended')
            check(outputs(rows(run)) == {('kimi', 'first'): 20, ('kimi', 'later'): 20}, 'automatic append')
            ask('clock-1735689604500')
            run.write(run.codex, run.fixture['end'][2])
            ask('archive')
            saved = rows(run)
            check(outputs(saved) == {('kimi', 'first'): 20, ('kimi', 'later'): 20, ('codex', 'c'): 90}, 'per-key ledger')
            run.archive.write_bytes(run.codex.read_bytes())
            for p in (run.codex, run.archive):
                protected[p] = fingerprint(p)
            deadline = time.monotonic() + 6
            while run.select("SELECT count(*) FROM ingest_cursors WHERE source='codex'") != [(2,)]:
                check(time.monotonic() < deadline, 'archive cursor')
                time.sleep(.05)
            check(rows(run) == saved, 'archive double billing')
        verify_files(run, protected)
        with window(run) as ask:
            ask('clock-1735689604500')
            ask('ready')
            ask('refresh')
            ask('archive')
            check(rows(run) == saved, 'restart changed ledger')
        verify_files(run, protected)
    print('PASS Alpha collection: first scan, partial line, append, exact cost, archive, restart, sentinels and modes', flush=True)


def capture_live(run, ask):
    ask('capture')
    image = run.root / 'data/live.png'
    check(image.is_file() and not image.is_symlink() and image.stat().st_mode & 0o077 == 0,
          'private WebView snapshot')
    png = image.read_bytes()
    check(png.startswith(b'\x89PNG\r\n\x1a\n') and len(png) > 4096, 'WebView PNG')
    if os.environ.get('AUM_KEEP_ALPHA_PROOF') == '1':
        import tempfile
        fd, path = tempfile.mkstemp(dir=run.root.parent, prefix='alpha-live-', suffix='.png')
        with os.fdopen(fd, 'wb') as out:
            out.write(png)
        print(f'Alpha WebView: .work/{os.path.basename(path)} sha256={hashlib.sha256(png).hexdigest()}', flush=True)


def speeds():
    with isolated() as run:
        with window(run) as ask:
            ask('ready')
            ask('empty')
            ask('poll-off')
            for name, at, phase in [('first', 1500, 'waiting'), ('second', 3500, 'trio')]:
                ask(f'clock-{run.fixture["epochMs"] + at}')
                run.batch(name)
                ask(phase)
            capture_live(run, ask)
            check(not rows(run), 'counters cannot charge')
            ask('clock-1735689606500')
            ask('waiting')
            run.batch('end')
            ask('ended')
            check(outputs(rows(run)) == {('kimi', 'a'): 120, ('kimi', 'b'): 80, ('codex', 'c'): 90}, 'terminal totals')
            ask('clock-1735689609500')
            run.batch('speed')
            ask('speed')
            for phase in ['utc', 'custom', 'fixed-end', 'start-date', 'end-date', 'apply', 'fixed']:
                ask(phase)
            saved = rows(run)
        with window(run) as ask:
            ask('clock-1735689609500')
            ask('ready')
            ask('refresh')
            ask('reopened')
            check(rows(run) == saved, 'reopen recent')
    print('PASS Alpha speed: polling off, 60/40/45, expiry, 290, 30 vs 32, reopen', flush=True)


def no_counter():
    for observable in (True, False):
        with isolated() as run:
            with window(run) as ask:
                ask('ready')
                ask('poll-off')
                for batch, ms in [('first', 1500), ('second', 3500)]:
                    ask(f'clock-{run.fixture["epochMs"] + ms}')
                    if observable:
                        step = run.fixture[batch][1]
                        step['type'] = 'alpha.noCounter'
                        del step['count']
                    else:
                        del run.fixture[batch][1]
                    run.batch(batch)
                    if batch == 'first':
                        ask('waiting' if observable else 'waiting-pair')
                ask('no-counter' if observable else 'pair')
                ask('clock-1735689604500')
                run.batch('end')
                ask('ended')
                check(outputs(rows(run)) == {('kimi', 'a'): 120, ('kimi', 'b'): 80, ('codex', 'c'): 90},
                      'terminal without live measurement')
    print('PASS Alpha no-counter: 60/—/45 and 60/45, both 3 terminal rows and 290 output', flush=True)


def history():
    with isolated() as run:
        for i in range(21):
            run.write(run.kimi, historical_step(f'item-{i:02}', '2025-01-01T00:00:00.100Z',
                                                'demo-alt' if i == 20 else 'alpha'))
        entry = run.fixture['end'][2]
        entry['timestamp'] = '2025-01-01T00:00:00.100Z'
        run.write(run.codex, entry)
        with window(run) as ask:
            for phase in ('ready', 'many', 'use-codex', 'codex', 'use-kimi', 'kimi', 'choose-model', 'model',
                          'all', 'many', 'range', 'many', 'sources', 'sources-check', 'models', 'models-check',
                          'usage', 'next', 'frozen'):
                ask(phase)
            run.write(run.kimi, historical_step('late', '2025-01-01T00:00:00.050Z'))
            ask('added')
            run.write(run.kimi, {'alpha': {'session': 'A', 'agent': 'one', 'response': 'item-20'},
                                 'type': 'usage.record', 'payload': {'model': 'corrected'}})
            ask('expired')
            ask('refresh')
            ask('latest')
            saved = rows(run)
            check(len(saved) == 23 and sum(outputs(saved).values()) == 530 and
                  any(r[1] == 'item-20' and r[3] == 'corrected' for r in saved), 'correction')
    print('PASS Alpha history: range, source, model, trend, tabs, freeze, late event, correction and reload', flush=True)


def calendar():
    with isolated() as run:
        for key, at in [('early', '04:10'), ('dst', '05:30'), ('standard', '06:30')]:
            run.write(run.kimi, historical_step(key, f'2025-11-02T{at}:00Z'))
        with window(run) as ask:
            for phase in ['ready', 'clock-1762144200000', 'new-york', 'fold-today', 'range', 'fold-hours']:
                ask(phase)
            check(len(rows(run)) == 3, 'NY calendar totals')
    print('PASS Alpha calendar: New York 25-hour day vs rolling 24h and both 01:30 buckets', flush=True)


def denied():
    with isolated() as run:
        run.write(run.kimi, historical_step('first', '2025-01-01T00:00:00.100Z'))
        run.archive.parent.chmod(0)
        try:
            with window(run) as ask:
                ask('denied')
                check(run.select('SELECT source FROM sync_source_success') == [('kimi',)], 'partial source success')
        finally:
            run.archive.parent.chmod(0o700)
    print('PASS Alpha permissions: unreadable archive marked partial without advancing success', flush=True)


def missing():
    with isolated() as run:
        (run.root / 'codex/sessions').rename(run.root / 'codex/absent')
        (run.root / 'codex/archived_sessions').rmdir()
        run.write(run.kimi, historical_step('first', '2025-01-01T00:00:00.100Z'))
        with window(run) as ask:
            ask('missing')
            check(run.select('SELECT source FROM sync_source_success') == [('kimi',)], 'missing source success')
    print('PASS Alpha missing directory: isolated failure and no false success', flush=True)


def power_cycle():
    with isolated() as run:
        with window(run) as ask:
            ask('ready')
            for key, ms, phase in [('first', 1500, 'waiting'), ('second', 3500, 'trio')]:
                ask(f'clock-{run.fixture["epochMs"] + ms}')
                run.batch(key)
                ask(phase)
            ask('sleep')
            ask('empty')
            ask('clock-1735689609500')
            run.batch('end')
            run.batch('speed')
            ask('empty')
            check(not rows(run), 'ingestion while sleeping')
            ask('wake')
            ask('reopened')
            check(sum(outputs(rows(run)).values()) == 450, 'wake catch-up')
    print('PASS Beta simulated sleep: paused, stale readings cleared, 6 history rows, 32 tok/s, no live replay', flush=True)


def menu_controls():
    with isolated() as run:
        # The periodic scan is delayed past the driver's timeout for this run.
        run.env['AUM_SMOKE_MENU'] = '1'
        with window(run) as ask:
            ask('ready')
            ask('empty')
            for key, ms, phase in [('first', 1500, 'waiting'), ('second', 3500, 'trio')]:
                ask(f'clock-{run.fixture["epochMs"] + ms}')
                run.batch(key)
                ask('menu-refresh')
                ask(phase)
            ask('menu-pause')
            ask('paused')
            ask('sleep')
            ask('clock-1735689604500')
            run.batch('end')
            ask('wake')
            time.sleep(1)  # Allow another dashboard status poll after wake.
            ask('paused')
            check(not rows(run), 'wake bypassed manual pause')
            ask('menu-resume')
            ask('resumed')
            ask('ended')
            saved = rows(run)
            check(outputs(saved) == {('kimi', 'a'): 120, ('kimi', 'b'): 80, ('codex', 'c'): 90},
                  'manual resume did not catch up')

            ask('menu-pause')
            ask('paused')
            ask('sleep')
            ask('clock-1735689609500')
            run.batch('speed')
            protected = {path: fingerprint(path) for path in (run.kimi, run.codex)}
            ask('menu-resume')
            ask('resumed')
            ask('ended')
            check(rows(run) == saved, 'manual resume bypassed sleep')
            ask('wake')
            ask('reopened')
            final = rows(run)
            check(final[:3] == saved and len(final) == 6 and sum(outputs(final).values()) == 450,
                  'menu and wake catch-up changed history')
            verify_files(run, protected)
    print('PASS Beta menu dispatch: immediate scan, manual pause, independent sleep and history catch-up', flush=True)


def visibility_check(mode):
    with isolated() as run:
        if mode == 'no-counter':
            for batch in ['first', 'second']:
                row = run.fixture[batch][1]
                row['type'] = 'alpha.noCounter'
                del row['count']
        with window(run) as ask:
            ask('ready')
            ask('poll-off')
            ask('clock-1735689601500')
            run.batch('first')
            ask('waiting')
            ask('obscure')
            ask('clock-1735689603500')
            run.batch('second')
            ask(mode)
            check(not rows(run), 'occluded counters cannot charge')
    print(f'PASS Alpha visibility: {mode} after real WebView occlusion', flush=True)


def hidden_trio():
    visibility_check('trio')


def hidden_no_counter():
    visibility_check('no-counter')


def resource_sample(proc):
    """Sample only the launched native PID, with no arguments or paths in the output."""
    check(proc.poll() is None, 'resource sample after exit')
    sample = subprocess.run(['/bin/ps', '-p', str(proc.pid), '-o', 'rss=', '-o', 'time='],
                            check=True, text=True, capture_output=True, timeout=5)
    fields = sample.stdout.split()
    check(proc.poll() is None and len(fields) == 2 and fields[0].isdigit()
          and int(fields[0]) > 0 and re.fullmatch(r'(?:[0-9]+:){1,2}[0-9]{2}(?:\.[0-9]+)?', fields[1]),
          'invalid native resource sample')
    return int(fields[0]), fields[1]


def timing_soak():
    timing_stress(120, resources=True)


def timing_stress(rounds=24, resources=False):
    """Interleave clock changes, two Kimi appends and one Codex append across collector rounds."""
    def wait_round(sql, expected):
        deadline = time.monotonic() + 5
        while run.select(sql) != [(expected,)]:
            check(time.monotonic() < deadline, 'collector did not reach timing barrier')
            time.sleep(.01)

    with isolated() as run:
        template = copy.deepcopy(run.fixture)
        processes = []
        with window(run, processes.append) as ask:
            ask('ready')
            ask('poll-off')
            started = time.monotonic()

            def sample(completed):
                rss, cpu = resource_sample(processes[0])
                elapsed = time.monotonic() - started
                print(f'native rounds={completed} elapsed_s={elapsed:.3f} rss_kib={rss} cpu_time={cpu}',
                      flush=True)

            if resources:
                sample(0)
            for index in range(rounds):
                # Age out prior activity (>10s after its source time) without triggering
                # a collector gap reset (<10s since the previous observation).
                epoch = template['epochMs'] + index * 11800
                mode = ['trio', 'no-counter', 'pair'][index % 3]
                interleave = index // 3 % 4
                print(f'timing round={index + 1} mode={mode} interleave={interleave}', flush=True)
                for batch, ms in [('first', 1500), ('second', 3500)]:
                    signals = copy.deepcopy(template[batch])
                    for row in signals:
                        row['alpha']['response'] += str(index)
                    if mode == 'no-counter':
                        signals[1]['type'] = 'alpha.noCounter'
                        del signals[1]['count']
                    elif mode == 'pair':
                        del signals[1]
                    ask(f'clock-{epoch+ms}')
                    if interleave == 1:
                        wait_round('SELECT min(last_success_ms) FROM sync_source_success', epoch + ms)
                    # Force a committed poll between the first and second Kimi
                    # records, or between the two distinct source files.
                    cut = {2: 1, 3: len(signals) - 1}.get(interleave)
                    when = datetime.fromtimestamp(epoch / 1000, timezone.utc)
                    run.fixture[batch] = signals[:cut]
                    run.batch(batch, when)
                    if cut:
                        wait_round("SELECT CAST(position AS INTEGER) FROM ingest_cursors WHERE source='kimi'",
                                   run.kimi.stat().st_size)
                        run.fixture[batch] = signals[cut:]
                        run.batch(batch, when)
                    ask(('waiting-pair' if mode == 'pair' else 'waiting') if batch == 'first' else mode)
                check(not rows(run), 'counters cannot charge')
                if resources and (index + 1) % 12 == 0:
                    sample(index + 1)
    print(f'PASS Alpha timing: {rounds} rounds across immediate, idle-poll, partial Kimi and cross-source cuts', flush=True)


def prices():
    with isolated() as run:
        config = run.data.with_name('model-pricing.json')

        def replace(content):
            temp = config.with_suffix('.tmp')
            with temp.open('x', encoding='utf-8') as out:
                os.fchmod(out.fileno(), 0o600)
                out.write(content)
            temp.replace(config)

        replace('{')
        run.write(run.kimi, historical_step('missing-price', '2025-01-01T00:00:00.100Z'))
        with window(run) as ask:
            ask('price-unavailable')
            replace('{"entries":[],"multipliers":{"kimi":"2"}}')
            ask('price-local')
            run.write(run.kimi, historical_step('priced', '2025-01-01T00:00:00.200Z'))
            ask('price-applied')
            replace('{')
            ask('price-retained')
            initial = rows(run)
            check(initial[0][5] is None and initial[1][5] is not None, 'price completeness')
        with window(run) as ask:
            ask('price-retained')
            run.write(run.kimi, historical_step('retained', '2025-01-01T00:00:00.300Z'))
            ask('price-reopened')
            config.unlink()
            ask('price-builtin')
            run.write(run.kimi, historical_step('builtin', '2025-01-01T00:00:00.400Z'))
            ask('price-final')
            final = rows(run)
            check(len(final) == 4 and final[:2] == initial and final[1][5] == final[2][5]
                  and final[3][5] != final[2][5], 'wrong price revision')
        verify_files(run, {})
    print('PASS Beta pricing: first invalid, local, retained after restart, builtin, history frozen', flush=True)


if __name__ == '__main__':
    cases = [collection, speeds, no_counter, history, calendar, missing, denied, prices, power_cycle,
             menu_controls, format_review, guide_and_prices, antigravity, beta_tools, beta_store, connected, workspace_layout]
    if 'timing_stress' in sys.argv[1:]:
        cases.append(timing_stress)
    if 'timing_soak' in sys.argv[1:]:
        cases.append(timing_soak)
    for case in (hidden_trio, hidden_no_counter):
        if case.__name__ in sys.argv[1:]:
            cases.append(case)
    if set(sys.argv[1:]) - {case.__name__ for case in cases}:
        sys.exit('Unknown Alpha scenario')
    for case in cases:
        if not sys.argv[1:] or case.__name__ in sys.argv[1:]:
            try:
                case()
            except RuntimeError as error:
                sys.exit(f'FAIL Alpha {case.__name__}: {error}')
            except (OSError, subprocess.SubprocessError, sqlite3.Error):
                sys.exit(f'FAIL Alpha {case.__name__}: isolation, storage or native exit')
