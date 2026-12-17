#![cfg(unix)]

use agent_usage_monitor::{
    kimi::{Binding, Identity, Kind, Progress, SyncError, WireInput, sync_file},
    ledger::Ledger,
};
use std::{
    ffi::CString,
    fs::{self, OpenOptions},
    io::{ErrorKind, Seek, SeekFrom, Write},
    os::unix::{ffi::OsStrExt, fs::symlink},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
    thread,
    time::Duration,
};

const RELATIVE: &str = "selected/wire.jsonl";
const STREAM: &str = "local-file-generation-1";
// Independent synthetic records; the scenario replay uses its own per-file sidecar.
const STEP_START: &[u8] =
    b"{\"type\":\"step.start\",\"timestamp\":\"2025-01-01T00:00:00.100Z\",\"payload\":{}}\n";
const STEP_10: &[u8] = b"{\"type\":\"step.end\",\"timestamp\":\"2025-01-01T00:00:03.100Z\",\"payload\":{\"usage\":{\"output_tokens\":10}}}\n";
const STEP_20: &[u8] = b"{\"type\":\"step.end\",\"timestamp\":\"2025-01-01T00:00:03.200Z\",\"payload\":{\"usage\":{\"output_tokens\":20}}}\n";

struct Replay(PathBuf);

impl Replay {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let base = Path::new(env!("CARGO_TARGET_TMPDIR"));
        loop {
            let root = base.join(format!(
                "kimi-file-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed),
            ));
            match fs::create_dir(&root) {
                Ok(()) => {
                    fs::create_dir_all(root.join("sessions/selected")).unwrap();
                    return Self(root);
                }
                Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
                Err(error) => panic!("create {root:?}: {error}"),
            }
        }
    }

    fn root(&self) -> PathBuf {
        self.0.join("sessions")
    }

    fn path(&self) -> PathBuf {
        self.root().join(RELATIVE)
    }

    fn open(&self) -> Ledger {
        Ledger::open(self.0.join("usage.sqlite3")).unwrap()
    }

    fn append(&self, bytes: &[u8]) {
        OpenOptions::new()
            .append(true)
            .open(self.path())
            .unwrap()
            .write_all(bytes)
            .unwrap();
    }

    fn sync(
        &self,
        ledger: &Ledger,
        binding: impl FnMut(u64, Kind) -> Option<Binding>,
    ) -> Result<Progress, SyncError> {
        sync_file(
            ledger,
            WireInput {
                sessions_root: &self.root(),
                relative_wire: Path::new(RELATIVE),
                stream: STREAM,
            },
            binding,
        )
    }
}

impl Drop for Replay {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).expect("remove the isolated replay directory");
    }
}

fn independent(key: &str) -> Binding {
    Binding::Independent(Identity {
        key: key.into(),
        session: "file-safety-fixture".into(),
        agent: None,
        parent_agent: None,
    })
}

#[test]
fn checkpoint_keys_cannot_persist_project_paths_or_log_text() {
    let replay = Replay::new();
    fs::write(replay.path(), STEP_10).unwrap();
    let ledger = replay.open();
    for stream in [
        "projects/客户项目/agent/wire.jsonl",
        "a message with spaces",
        "bad\nname",
    ] {
        let res = sync_file(
            &ledger,
            WireInput {
                sessions_root: &replay.root(),
                relative_wire: Path::new(RELATIVE),
                stream,
            },
            |_, _| Some(independent("a")),
        );
        assert!(
            matches!(res, Err(SyncError::Input(ref err)) if err.kind() == ErrorKind::InvalidInput)
        );
        assert_eq!(ledger.cursor("kimi", stream).unwrap(), 0);
    }
    assert!(ledger.get("kimi", "a").unwrap().is_none());
}

#[test]
fn same_mtime_append_resumes_at_the_persisted_byte_cursor() {
    let replay = Replay::new();
    let a = STEP_10;
    let b = STEP_20;
    let first_end = a.len() as u64;
    let second_end = first_end + b.len() as u64;
    fs::write(replay.path(), a).unwrap();
    let modified = fs::metadata(replay.path()).unwrap().modified().unwrap();
    {
        let ledger = replay.open();
        assert_eq!(
            replay
                .sync(&ledger, |offset, kind| {
                    assert_eq!((offset, kind), (0, Kind::StepEnd));
                    Some(independent("step:seek-a"))
                })
                .unwrap(),
            Progress {
                from: 0,
                through: first_end,
                complete_lines: 1,
                partial_tail: false
            }
        );
    }

    replay.append(b);
    OpenOptions::new()
        .write(true)
        .open(replay.path())
        .unwrap()
        .set_modified(modified)
        .unwrap();
    assert_eq!(
        fs::metadata(replay.path()).unwrap().modified().unwrap(),
        modified
    );
    {
        let ledger = replay.open();
        assert_eq!(
            replay
                .sync(&ledger, |offset, kind| {
                    assert_eq!((offset, kind), (first_end, Kind::StepEnd));
                    Some(independent("step:seek-b"))
                })
                .unwrap(),
            Progress {
                from: first_end,
                through: second_end,
                complete_lines: 1,
                partial_tail: false
            }
        );
    }

    let ledger = replay.open();
    assert_eq!(ledger.cursor("kimi", STREAM).unwrap(), second_end);
    assert_eq!(
        ledger
            .get("kimi", "step:seek-a")
            .unwrap()
            .unwrap()
            .tokens
            .output,
        Some(10)
    );
    assert_eq!(
        ledger
            .get("kimi", "step:seek-b")
            .unwrap()
            .unwrap()
            .tokens
            .output,
        Some(20)
    );
}

#[test]
fn utf8_torn_tail_is_invisible_until_crlf_finishes_the_record() {
    let replay = Replay::new();
    let first = STEP_10;
    let tail = b"{\"type\":\"step.end\",\"timestamp\":\"2025-01-01T00:00:03.200Z\",\"payload\":{\"usage\":{\"output_tokens\":20}},\"note\":\"\xe4\xb8";
    let finish = b"\xad\"}\r\n";
    let offset = first.len() as u64;
    let through = offset + (tail.len() + finish.len()) as u64;
    fs::write(replay.path(), first).unwrap();
    replay.append(tail);
    {
        let ledger = replay.open();
        assert_eq!(
            replay
                .sync(&ledger, |start, kind| {
                    assert_eq!((start, kind), (0, Kind::StepEnd));
                    Some(independent("step:before-tail"))
                })
                .unwrap(),
            Progress {
                from: 0,
                through: offset,
                complete_lines: 1,
                partial_tail: true
            }
        );
    }
    {
        let ledger = replay.open();
        assert_eq!(ledger.cursor("kimi", STREAM).unwrap(), offset);
        assert_eq!(ledger.kimi_deferred_count().unwrap(), 0);
        assert!(ledger.get("kimi", "step:after-tail").unwrap().is_none());
        assert_eq!(
            replay
                .sync(&ledger, |_, _| panic!("cannot bind an incomplete line"))
                .unwrap(),
            Progress {
                from: offset,
                through: offset,
                complete_lines: 0,
                partial_tail: true
            }
        );
    }

    replay.append(finish);
    {
        let ledger = replay.open();
        assert_eq!(
            replay
                .sync(&ledger, |start, kind| {
                    assert_eq!((start, kind), (offset, Kind::StepEnd));
                    Some(independent("step:after-tail"))
                })
                .unwrap(),
            Progress {
                from: offset,
                through,
                complete_lines: 1,
                partial_tail: false
            }
        );
    }
    let ledger = replay.open();
    assert_eq!(ledger.cursor("kimi", STREAM).unwrap(), through);
    assert_eq!(ledger.kimi_deferred_count().unwrap(), 0);
    assert_eq!(
        ledger
            .get("kimi", "step:after-tail")
            .unwrap()
            .unwrap()
            .tokens
            .output,
        Some(20)
    );
}

#[test]
fn complete_bad_and_oversized_records_are_deferred_without_losing_the_next_line() {
    let replay = Replay::new();
    let bad = b"{\"type\":\"step.end\",\xff}\n";
    let mut oversized = vec![b' '; 2 * 1024 * 1024];
    oversized.extend_from_slice(STEP_10);
    let next_start = (bad.len() + oversized.len()) as u64;
    let through = next_start + STEP_20.len() as u64;
    let (lf, body) = oversized.split_last().unwrap();
    assert_eq!(*lf, b'\n');
    let bad_end = bad.len() as u64;
    fs::write(replay.path(), bad).unwrap();
    replay.append(body);
    {
        let ledger = replay.open();
        assert_eq!(
            replay
                .sync(&ledger, |_, _| panic!("neither record can be bound"))
                .unwrap(),
            Progress {
                from: 0,
                through: bad_end,
                complete_lines: 1,
                partial_tail: true
            }
        );
    }
    replay.append(&[*lf]);
    replay.append(STEP_20);
    {
        let ledger = replay.open();
        assert_eq!(ledger.kimi_deferred_count().unwrap(), 1);
        assert_eq!(ledger.cursor("kimi", STREAM).unwrap(), bad_end);
        assert_eq!(
            replay
                .sync(&ledger, |start, kind| {
                    assert_eq!((start, kind), (next_start, Kind::StepEnd));
                    Some(independent("step:after-bad-lines"))
                })
                .unwrap(),
            Progress {
                from: bad_end,
                through,
                complete_lines: 2,
                partial_tail: false
            }
        );
    }
    let ledger = replay.open();
    assert_eq!(ledger.kimi_deferred_count().unwrap(), 2);
    assert_eq!(ledger.cursor("kimi", STREAM).unwrap(), through);
    assert_eq!(
        ledger
            .get("kimi", "step:after-bad-lines")
            .unwrap()
            .unwrap()
            .tokens
            .output,
        Some(20)
    );
}

#[test]
fn batches_yield_on_the_retained_bytes_budget_without_splitting_a_line() {
    let replay = Replay::new();
    let mut line = vec![b' '; 128 * 1024];
    line.extend_from_slice(STEP_10);
    let width = line.len() as u64;
    let total = 25_u64;
    let mut file = fs::File::create(replay.path()).unwrap();
    for _ in 0..total {
        file.write_all(&line).unwrap();
    }
    drop(file);

    let mut batches = 0;
    let mut cursor = 0;
    while cursor < total * width {
        let ledger = replay.open();
        let mut bound = cursor;
        let progress = replay
            .sync(&ledger, |start, kind| {
                assert_eq!((start, kind), (bound, Kind::StepEnd));
                bound += width;
                Some(independent(&format!("step:bounded-{}", start / width)))
            })
            .unwrap();
        assert_eq!(progress.from, cursor);
        assert_eq!(progress.through, bound);
        assert!(!progress.partial_tail);
        assert!(progress.through > cursor);
        cursor = progress.through;
        batches += 1;
    }
    assert!(
        batches > 1,
        "several MiB of retained record bodies must span batches"
    );
    let ledger = replay.open();
    assert_eq!(ledger.cursor("kimi", STREAM).unwrap(), total * width);
    assert_eq!(
        ledger
            .get("kimi", "step:bounded-24")
            .unwrap()
            .unwrap()
            .tokens
            .output,
        Some(10)
    );
}

#[test]
fn wire_selection_rejects_symlinks_traversal_and_non_wire_names() {
    let replay = Replay::new();
    let root = replay.root();
    let outside = replay.0.join("outside");
    fs::create_dir(&outside).unwrap();
    let target = outside.join("wire.jsonl");
    fs::write(&target, STEP_10).unwrap();
    fs::write(replay.path(), STEP_10).unwrap();
    fs::write(root.join("selected/child.wire.jsonl"), STEP_10).unwrap();
    symlink(&target, root.join("wire.jsonl")).unwrap();
    symlink(&outside, root.join("linked")).unwrap();
    symlink(&outside, replay.0.join("unapproved-root")).unwrap();

    let ledger = replay.open();
    for (sessions_root, relative_wire) in [
        (root.clone(), "selected/wire.jsonl/".into()),
        (root.clone(), "selected/wire.jsonl/.".into()),
        (root.clone(), "selected/child.wire.jsonl".into()),
        (root.clone(), "../outside/wire.jsonl".into()),
        (root.clone(), "selected/../selected/wire.jsonl".into()),
        (root.clone(), target),
        (root.clone(), "wire.jsonl".into()),
        (root, "linked/wire.jsonl".into()),
        (replay.0.join("unapproved-root/."), "wire.jsonl".into()),
    ] {
        let result = sync_file(
            &ledger,
            WireInput {
                sessions_root: &sessions_root,
                relative_wire: &relative_wire,
                stream: STREAM,
            },
            |_, _| panic!("must not read a wire from {sessions_root:?}/{relative_wire:?}"),
        );
        assert!(
            matches!(result, Err(SyncError::Input(_))),
            "{sessions_root:?}/{relative_wire:?}: {result:?}"
        );
    }
    assert_eq!(ledger.cursor("kimi", STREAM).unwrap(), 0);
}

#[test]
fn no_complete_new_bytes_leave_the_cursor_and_ledger_revision_unchanged() {
    let replay = Replay::new();
    fs::write(replay.path(), STEP_10).unwrap();
    let through = STEP_10.len() as u64;
    let before = {
        let ledger = replay.open();
        replay
            .sync(&ledger, |_, _| Some(independent("step:static")))
            .unwrap();
        ledger.source_revision("kimi").unwrap()
    };
    let ledger = replay.open();
    assert_eq!(
        replay
            .sync(&ledger, |_, _| panic!("no completed records to bind"))
            .unwrap(),
        Progress {
            from: through,
            through,
            complete_lines: 0,
            partial_tail: false
        }
    );
    assert_eq!(ledger.source_revision("kimi").unwrap(), before);
    assert_eq!(ledger.cursor("kimi", STREAM).unwrap(), through);
    let rows = ledger
        .events_between(1_735_689_600_000, 1_735_689_605_000)
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(
        (&*rows[0].source, &*rows[0].key, rows[0].tokens.output),
        ("kimi", "step:static", Some(10))
    );
}

#[test]
fn replacement_with_identical_bytes_requires_a_new_stream() {
    let replay = Replay::new();
    let first = STEP_10;
    fs::write(replay.path(), first).unwrap();
    {
        let ledger = replay.open();
        replay
            .sync(&ledger, |_, _| Some(independent("step:replacement")))
            .unwrap();
    }
    let replacement = replay.path().with_file_name("new-file");
    fs::write(&replacement, first).unwrap();
    fs::rename(replacement, replay.path()).unwrap();
    {
        let ledger = replay.open();
        let result = replay.sync(&ledger, |_, _| panic!("do not bind at a stale checkpoint"));
        assert!(matches!(result, Err(SyncError::Input(_))), "{result:?}");
        assert_eq!(ledger.cursor("kimi", STREAM).unwrap(), first.len() as u64);
        assert_eq!(
            sync_file(
                &ledger,
                WireInput {
                    sessions_root: &replay.root(),
                    relative_wire: Path::new(RELATIVE),
                    stream: "local-file-generation-2",
                },
                |start, kind| {
                    assert_eq!((start, kind), (0, Kind::StepEnd));
                    Some(independent("step:replacement"))
                }
            )
            .unwrap(),
            Progress {
                from: 0,
                through: first.len() as u64,
                complete_lines: 1,
                partial_tail: false
            }
        );
    }
    let rows = replay
        .open()
        .events_between(1_735_689_600_000, 1_735_689_605_000)
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].key, "step:replacement");
}

#[test]
fn same_size_and_mtime_rewrite_inside_the_committed_prefix_is_detected() {
    let replay = Replay::new();
    let first = STEP_10.strip_suffix(b"\n").unwrap();
    let padding = 32 * 1024;
    let mut record = vec![b' '; padding];
    record.extend_from_slice(first);
    record.resize(record.len() + padding, b' ');
    record.push(b'\n');
    fs::write(replay.path(), &record).unwrap();
    let original = fs::metadata(replay.path()).unwrap();
    {
        let ledger = replay.open();
        replay
            .sync(&ledger, |_, _| Some(independent("step:rewrite")))
            .unwrap();
    }
    let needle = b"\"output_tokens\":10";
    let digit = first
        .windows(needle.len())
        .position(|window| window == needle)
        .unwrap()
        + needle.len()
        - 1;
    let mut file = OpenOptions::new().write(true).open(replay.path()).unwrap();
    file.seek(SeekFrom::Start((padding + digit) as u64))
        .unwrap();
    file.write_all(b"1").unwrap();
    let original_mtime = original.modified().unwrap();
    file.set_modified(original_mtime).unwrap();
    drop(file);
    let rewritten = fs::metadata(replay.path()).unwrap();
    assert_eq!(rewritten.len(), original.len());
    assert_eq!(rewritten.modified().unwrap(), original_mtime);

    let ledger = replay.open();
    let result = replay.sync(&ledger, |_, _| {
        panic!("rewritten history cannot reuse the checkpoint")
    });
    assert!(matches!(result, Err(SyncError::Input(_))), "{result:?}");
    assert_eq!(ledger.cursor("kimi", STREAM).unwrap(), original.len());
    assert_eq!(
        ledger
            .get("kimi", "step:rewrite")
            .unwrap()
            .unwrap()
            .tokens
            .output,
        Some(10)
    );
}

#[test]
fn truncation_before_the_committed_cursor_cannot_rewind_it() {
    let replay = Replay::new();
    let first = STEP_10;
    fs::write(replay.path(), first).unwrap();
    {
        let ledger = replay.open();
        replay
            .sync(&ledger, |_, _| Some(independent("step:truncated")))
            .unwrap();
    }
    OpenOptions::new()
        .write(true)
        .open(replay.path())
        .unwrap()
        .set_len(5)
        .unwrap();
    let ledger = replay.open();
    let result = replay.sync(&ledger, |_, _| panic!("do not bind from a truncated wire"));
    assert!(matches!(result, Err(SyncError::Input(_))), "{result:?}");
    assert_eq!(ledger.cursor("kimi", STREAM).unwrap(), first.len() as u64);
    assert_eq!(
        ledger
            .get("kimi", "step:truncated")
            .unwrap()
            .unwrap()
            .tokens
            .output,
        Some(10)
    );
}

#[test]
fn a_fifo_named_wire_jsonl_is_rejected_without_waiting_for_a_writer() {
    let replay = Replay::new();
    let path = CString::new(replay.path().as_os_str().as_bytes()).unwrap();
    // The pathname is NUL-terminated, points into this test directory, and outlives mkfifo.
    assert_eq!(unsafe { libc::mkfifo(path.as_ptr(), 0o600) }, 0);
    let db_path = replay.0.join("usage.sqlite3");
    let root = replay.root();
    let (sender, receiver) = mpsc::channel();
    let reader = thread::spawn(move || {
        let ledger = Ledger::open(db_path).unwrap();
        let result = sync_file(
            &ledger,
            WireInput {
                sessions_root: &root,
                relative_wire: Path::new(RELATIVE),
                stream: STREAM,
            },
            |_, _| panic!("must not read from a FIFO"),
        );
        sender.send(result).unwrap();
    });
    let result = receiver
        .recv_timeout(Duration::from_secs(3))
        .expect("file selection must not block on FIFO I/O");
    reader.join().unwrap();
    assert!(matches!(result, Err(SyncError::Input(_))), "{result:?}");
    assert_eq!(replay.open().cursor("kimi", STREAM).unwrap(), 0);
}

#[test]
fn a_burst_of_small_records_resumes_from_a_complete_record_boundary() {
    let replay = Replay::new();
    let start = STEP_START;
    let starts = 600;
    let mut wire = start.repeat(starts);
    wire.extend_from_slice(STEP_10);
    fs::write(replay.path(), &wire).unwrap();
    let expected_start = (starts * start.len()) as u64;
    let mut through = {
        let ledger = replay.open();
        let progress = replay
            .sync(&ledger, |_, _| panic!("small records fill the first batch"))
            .unwrap();
        assert!(progress.complete_lines > 0 && progress.through < expected_start);
        assert_eq!(progress.through % start.len() as u64, 0);
        assert!(!progress.partial_tail);
        progress.through
    };
    while through < wire.len() as u64 {
        let ledger = replay.open();
        let progress = replay
            .sync(&ledger, |offset, kind| {
                assert_eq!((offset, kind), (expected_start, Kind::StepEnd));
                Some(independent("step:after-burst"))
            })
            .unwrap();
        assert_eq!(progress.from, through);
        assert!(progress.through > through);
        through = progress.through;
    }
    let ledger = replay.open();
    assert_eq!(ledger.cursor("kimi", STREAM).unwrap(), wire.len() as u64);
    assert_eq!(
        ledger
            .get("kimi", "step:after-burst")
            .unwrap()
            .unwrap()
            .tokens
            .output,
        Some(10)
    );
}

#[test]
fn lf_and_crlf_have_the_same_supported_body_size_at_the_line_limit() {
    let replay = Replay::new();
    let step = STEP_10.strip_suffix(b"\n").unwrap();
    let mut body = vec![b' '; 256 * 1024 - step.len()];
    body.extend_from_slice(step);
    let second_start = body.len() as u64 + 1;
    let through = second_start + body.len() as u64 + 2;
    fs::write(replay.path(), &body).unwrap();
    replay.append(b"\n");
    replay.append(&body);
    replay.append(b"\r\n");
    {
        let ledger = replay.open();
        let progress = replay
            .sync(&ledger, |offset, kind| {
                assert_eq!(kind, Kind::StepEnd);
                let key = match offset {
                    0 => "step:lf-at-limit",
                    x if x == second_start => "step:crlf-at-limit",
                    _ => panic!("bad byte offset {offset}"),
                };
                Some(independent(key))
            })
            .unwrap();
        assert_eq!(progress.complete_lines, 2);
        assert_eq!(progress.through, through);
    }
    let ledger = replay.open();
    assert_eq!(ledger.kimi_deferred_count().unwrap(), 0);
    assert_eq!(
        ledger
            .get("kimi", "step:lf-at-limit")
            .unwrap()
            .unwrap()
            .tokens
            .output,
        Some(10)
    );
    assert_eq!(
        ledger
            .get("kimi", "step:crlf-at-limit")
            .unwrap()
            .unwrap()
            .tokens
            .output,
        Some(10)
    );
}
