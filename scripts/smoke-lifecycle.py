"""Exercise native window operations on a disposable debug-only Alpha process."""
from contextlib import closing, contextmanager
from datetime import datetime, timezone
import multiprocessing
import os
import selectors
import sqlite3
import subprocess
import sys
import time

from alpha_macos import BINARY, PROFILE, historical_step, isolated, timestamp


def check(ok, message):
    if not ok:
        raise RuntimeError(message)


def ask(proc, command=None, *, send=True):
    if command and send:
        request = 'quit' if command in ('stopping', 'stopped') else command
        proc.stdin.write((request + '\n').encode('ascii'))
        proc.stdin.flush()
    target = ('lifecycle:' + (command or 'ready')).encode('ascii')
    deadline = time.monotonic() + (10 if command else 20)
    pending = b''
    with selectors.DefaultSelector() as selector:
        selector.register(proc.stdout, selectors.EVENT_READ)
        while selector.select(max(0, deadline - time.monotonic())):
            chunk = os.read(proc.stdout.fileno(), 4096)
            if not chunk:
                break
            *lines, pending = (pending + chunk).split(b'\n')
            for line in lines:
                if line == target:
                    return
                check(not line.startswith(b'lifecycle:failed'), f'native check failed: {command or "ready"}')
    raise RuntimeError(f'no acknowledgement: {command or "ready"} (exit {proc.poll()})')


@contextmanager
def window(run, *, inflight=False):
    run.env.update(AUM_SMOKE_TEST='1', AUM_SMOKE_SCENARIO='lifecycle')
    env = run.env.copy()
    if inflight:
        env['AUM_SMOKE_DRAIN'] = '1'
    # Isolated.start(probe=True) selects the separate Alpha scenario.
    with subprocess.Popen(['/usr/bin/sandbox-exec', '-p', PROFILE, str(BINARY)], env=env,
                          stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
                          cwd=run.root) as proc:
        try:
            ask(proc)
            yield proc
            ask(proc, 'stopped', send=not inflight)
            check(proc.wait(timeout=10) == 0, 'exit code')
        finally:
            if proc.poll() is None:
                proc.kill()
                proc.wait()


def append(run, key):
    run.write(run.kimi, historical_step(key, timestamp(datetime.now(timezone.utc))))


def committed(run, expected):
    deadline = time.monotonic() + 8
    while time.monotonic() < deadline:
        if run.select('SELECT event_key FROM usage_events ORDER BY first_ingest_seq') == [(k,) for k in expected]:
            return
        time.sleep(.05)
    raise RuntimeError('unexpected ledger keys')


def duplicate(run):
    with run.start() as second:
        try:
            check(second.wait(timeout=8) == 1, 'duplicate launch accepted')
        finally:
            if second.poll() is None:
                second.kill()
                second.wait()


def unsafe_locks(run, proc):
    lock = run.data.parent / 'owner.lock'
    original = lock.with_suffix('.saved')
    sentinel = run.root / 'tmp' / 'sentinel'
    sentinel.write_bytes(b'private')
    sentinel.chmod(0o600)
    lock.rename(original)
    try:
        for mode in ('symlink', 'hardlink', 'replaced'):
            if mode == 'symlink':
                lock.symlink_to(sentinel)
            elif mode == 'hardlink':
                os.link(sentinel, lock)
            else:
                lock.touch(mode=0o600)
            duplicate(run)
            time.sleep(.25)
            ask(proc, 'hidden')
            check(sentinel.read_bytes() == b'private', 'unsafe lock touched sentinel')
            lock.unlink()
    finally:
        original.replace(lock)
    print('PASS symlink, hardlink and replaced owner lock rejected while hidden', flush=True)


def pending_writer(uri):
    # A second handle within the reader process can reuse its own SHARED lock.
    # Only a fresh process reliably observes PENDING blocking new readers.
    with closing(sqlite3.connect(uri, uri=True, timeout=0)) as probe:
        deadline = time.monotonic() + 6
        while time.monotonic() < deadline:
            try:
                probe.execute('SELECT count(*) FROM sqlite_schema').fetchall()
            except sqlite3.OperationalError as error:
                if 'locked' in str(error).lower():
                    return
                raise
            time.sleep(.005)
    sys.exit(1)


def in_flight_exit():
    """Observe the native quit during COMMIT, then check the next process."""
    with isolated() as run:
        keys = [f'drain-{i:03d}' for i in range(257)]
        times = 'SELECT source, last_success_ms FROM sync_source_success ORDER BY source'
        with window(run, inflight=True) as proc:
            # Wait for Codex (the final source) to finish an idle poll. Acquire
            # the read lock and publish the entire next input between polls.
            before = dict(run.select(times))
            deadline = time.monotonic() + 6
            while time.monotonic() < deadline:
                saved = dict(run.select(times))
                if saved['codex'] > before['codex']:
                    break
                time.sleep(.01)
            else:
                raise RuntimeError('no completed idle poll')
            uri = run.data.as_uri() + '?mode=ro'
            with closing(sqlite3.connect(uri, uri=True)) as reader:
                check(reader.execute('PRAGMA journal_mode').fetchone() == ('delete',), 'requires rollback journal')
                reader.execute('BEGIN')
                check(dict(reader.execute(times)) == saved, 'poll changed before lock')
                at = timestamp(datetime.now(timezone.utc))
                with run.kimi.open('ab') as file:
                    file.write(b''.join(run.encode(historical_step(k, at)) for k in keys))
                probe = multiprocessing.get_context('spawn').Process(target=pending_writer, args=(uri,))
                probe.start()
                probe.join(8)
                if probe.is_alive():
                    probe.terminate()
                    probe.join()
                check(probe.exitcode == 0, 'writer did not reach pending commit')
                pending_at = time.monotonic()
                journal = run.data.with_name('usage.sqlite3-journal')
                journal_size = journal.stat().st_size if journal.exists() else 0
                check(journal_size > 0, 'pending transaction has no rollback journal')
                ask(proc, 'stopping')
                waiting = time.monotonic() - pending_at
                check(proc.poll() is None, 'quit skipped waiting for the writer')
                reader.rollback()
        first = run.select('SELECT event_key FROM usage_events ORDER BY first_ingest_seq')
        check(first == [(k,) for k in keys[:256]],
              f'expected exact first batch of 256 after quit, got {len(first)} records '
              f'(journal bytes {journal_size}, quit response {waiting:.3f}s)')
        check(dict(run.select(times)) == saved, 'interrupted poll advanced success')
        with window(run) as proc:
            committed(run, keys)
            ask(proc, 'drained')
        committed(run, keys)
        print('PASS native quit during COMMIT, 256 persisted, 1 resumed, 257 unique and no online replay', flush=True)


def verify():
    with isolated() as run:
        append(run, 'initial')
        with window(run) as proc:
            committed(run, ['initial'])
            ask(proc, 'close')
            append(run, 'hidden')
            committed(run, ['initial', 'hidden'])
            ask(proc, 'hidden')
            ask(proc, 'reopen')
            ask(proc, 'two')
            print('PASS close, hidden ingestion, AppKit reopen and focus, restored two records', flush=True)
            ask(proc, 'freeze')
            ask(proc, 'close')
            ask(proc, 'hidden')
            unsafe_locks(run, proc)
            duplicate(run)
            ask(proc, 'activated')
            ask(proc, 'two')
            committed(run, ['initial', 'hidden'])
            print('PASS duplicate exit 1, original hidden window restored and focused', flush=True)
            ask(proc, 'minimize')
            append(run, 'minimized')
            committed(run, ['initial', 'hidden', 'minimized'])
            ask(proc, 'minimized')
            run.write(run.kimi, {'type': 'alpha.active', 'timestamp': timestamp(datetime.now(timezone.utc)),
                                 'alpha': {'session': 'A', 'agent': 'one', 'response': 'online'}})
            ask(proc, 'reopen')
            ask(proc, 'frozen')
            ask(proc, 'refresh')
            ask(proc, 'three')
            print('PASS duplicate rejected, minimized ingestion, frozen two + update notice + live, refresh three', flush=True)
        append(run, 'offline')
        removed = run.kimi.parent.parent / 'gone' / 'wire.jsonl'
        removed.parent.mkdir(mode=0o700)
        run.write(removed, historical_step('gone', timestamp(datetime.now(timezone.utc))))
        removed.unlink()
        committed(run, ['initial', 'hidden', 'minimized'])
        with window(run) as proc:
            committed(run, ['initial', 'hidden', 'minimized', 'offline'])
            ask(proc, 'four')
            ask(proc, 'close')
        print('PASS two joined exits, manual restart, four unique keys, offline file removed, no replayed activity')


if __name__ == '__main__':
    try:
        if sys.argv[1:] == []:
            verify()
        elif sys.argv[1:] != ['in_flight']:
            sys.exit('usage: smoke-lifecycle.py [in_flight]')
        in_flight_exit()
    except (OSError, sqlite3.Error, subprocess.SubprocessError):
        sys.exit('lifecycle: isolated process or store unavailable')
    except RuntimeError as error:
        sys.exit(f'lifecycle: {error}')
