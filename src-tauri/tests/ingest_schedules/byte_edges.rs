use super::{Claude, Codex, File, Kimi, Progress, Run, app};
use app::kimi::SyncError;
use std::{
    fs::{self, OpenOptions},
    io::{ErrorKind, Write},
    path::Path,
};

fn terminal(source: File, key: &str, note: &str) -> Vec<u8> {
    let at = match source {
        Kimi => 1,
        Codex => 2,
        Claude => 4,
        _ => unreachable!(),
    };
    let mut row: serde_json::Value =
        serde_json::from_str(source.text().lines().nth(at).unwrap()).unwrap();
    row["fixtureNote"] = note.into();
    match source {
        Codex => row["response"]["id"] = key.into(),
        Claude => row["message"]["id"] = key.into(),
        Kimi => (),
        _ => unreachable!(),
    }
    let mut bytes = serde_json::to_vec(&row).unwrap();
    bytes.extend_from_slice(b"\r\n");
    bytes
}

fn read_terminals(
    source: File,
    run: &Run,
    stream: &str,
    known: &[(usize, &'static str)],
) -> Result<Progress, SyncError> {
    use app::{claude, codex, kimi};
    let root = &run.0;
    let file = Path::new(source.name());
    let db = run.open();
    let key_at = |at: u64| {
        known
            .iter()
            .find(|(offset, _)| *offset as u64 == at)
            .expect("only completed, newly visible records may request evidence")
            .1
    };
    match source {
        Kimi => kimi::sync_file(
            &db,
            kimi::WireInput {
                sessions_root: root,
                relative_wire: file,
                stream,
            },
            |at, kind| {
                assert_eq!(kind, kimi::Kind::StepEnd);
                Some(kimi::Binding::Independent(kimi::Identity {
                    key: key_at(at).into(),
                    session: "synthetic-twins".into(),
                    agent: None,
                    parent_agent: None,
                }))
            },
        ),
        Codex => codex::replay_file(
            &db,
            codex::Input {
                root,
                relative_jsonl: file,
                stream,
            },
            |at| {
                key_at(at);
                Some(codex::Binding::Response)
            },
        ),
        Claude => claude::replay_file(
            &db,
            claude::Input {
                root,
                relative_jsonl: file,
                stream,
            },
            |at| {
                key_at(at);
                Some(claude::Evidence::Snapshot {
                    stamp: claude::Stamp {
                        stage: claude::Stage::Terminal,
                        revision: 1,
                    },
                    association: None,
                })
            },
        ),
        _ => unreachable!(),
    }
}

fn exercise(source: File) {
    let run = Run::new();
    let path = run.0.join(source.name());
    let (a, b) = (
        terminal(source, "twin-a", "合成"),
        terminal(source, "twin-b", "合成"),
    );
    let header = if source == Codex {
        &Codex.text()[..Codex.end(1)]
    } else {
        ""
    };
    let h = header.len();
    let mut writer = OpenOptions::new()
        .append(true)
        .create_new(true)
        .open(&path)
        .unwrap();
    writer.write_all(header.as_bytes()).unwrap();
    writer.write_all(&a).unwrap();
    let mtime = writer.metadata().unwrap().modified().unwrap();
    let read =
        |stream, known: &[(usize, &'static str)]| read_terminals(source, &run, stream, known);
    let pos = h + a.len();
    let first = read("live", &[(h, "twin-a")]).unwrap();
    assert_eq!(
        (first.from, first.through, first.complete_lines),
        (0, pos as u64, 1 + usize::from(source == Codex))
    );
    let original = run.rows();
    assert_eq!(original.len(), 1);
    assert_eq!(original[0].key, "twin-a");
    let write_same_mtime = |file: &mut fs::File, bytes: &[u8]| {
        file.write_all(bytes).unwrap();
        file.set_modified(mtime).unwrap();
        assert_eq!(file.metadata().unwrap().modified().unwrap(), mtime);
    };
    let split = b
        .windows("合".len())
        .position(|w| w == "合".as_bytes())
        .unwrap()
        + 1;
    write_same_mtime(&mut writer, &a);
    write_same_mtime(&mut writer, &b[..split]);
    let b_at = pos + a.len();
    assert_eq!(
        read("live", &[(pos, "twin-a")]).unwrap(),
        Progress {
            from: pos as u64,
            through: b_at as u64,
            complete_lines: 1,
            partial_tail: true
        }
    );
    assert_eq!(run.rows(), original);
    let before_lf = run.open().source_revision(source.source()).unwrap();
    write_same_mtime(&mut writer, &b[split..b.len() - 1]);
    assert_eq!(
        read("live", &[]).unwrap(),
        Progress {
            from: b_at as u64,
            through: b_at as u64,
            complete_lines: 0,
            partial_tail: true
        }
    );
    assert_eq!(
        run.open().source_revision(source.source()).unwrap(),
        before_lf
    );
    write_same_mtime(&mut writer, b"\n");
    let end = (b_at + b.len()) as u64;
    assert_eq!(
        read("live", &[(b_at, "twin-b")]).unwrap(),
        Progress {
            from: b_at as u64,
            through: end,
            complete_lines: 1,
            partial_tail: false
        }
    );
    let two = run.rows();
    assert_eq!(two.len(), 2);
    assert_eq!(two[0], original[0]);
    assert_eq!(two[1].key, "twin-b");
    assert_eq!(two[0].tokens, two[1].tokens);
    assert_eq!(two[0].charge, two[1].charge);
    assert_eq!(two[0].raw_model, two[1].raw_model);
    assert_eq!(two[0].occurred_at_ms, two[1].occurred_at_ms);
    read("full", &[(h, "twin-a"), (pos, "twin-a"), (b_at, "twin-b")]).unwrap();
    assert_eq!(run.rows(), two);
    writer.set_len(h as u64).unwrap();
    writer.set_modified(mtime).unwrap();
    let before_rotation = run.open().source_revision(source.source()).unwrap();
    assert!(
        matches!(read("live",&[]),Err(SyncError::Input(e)) if e.kind()==ErrorKind::InvalidData)
    );
    assert_eq!(
        run.open().source_revision(source.source()).unwrap(),
        before_rotation
    );
    assert_eq!(run.open().cursor(source.source(), "live").unwrap(), end);
    assert_eq!(run.rows(), two);
    // Same inode, size and mtime as the confirmed file, but a different prefix.
    let (overlap, c) = (
        terminal(source, "twin-b", "重放"),
        terminal(source, "twin-c", "重放"),
    );
    for bytes in [&overlap, &c, &c] {
        write_same_mtime(&mut writer, bytes);
    }
    assert_eq!(writer.metadata().unwrap().len(), end);
    assert!(
        matches!(read("live",&[]),Err(SyncError::Input(e)) if e.kind()==ErrorKind::InvalidData)
    );
    assert_eq!(
        run.open().source_revision(source.source()).unwrap(),
        before_rotation
    );
    assert_eq!(run.rows(), two);
    let c_at = h + overlap.len();
    let rotated = read(
        "next-generation",
        &[(h, "twin-b"), (c_at, "twin-c"), (c_at + c.len(), "twin-c")],
    )
    .unwrap();
    assert_eq!(
        rotated,
        Progress {
            from: 0,
            through: end,
            complete_lines: 3 + usize::from(source == Codex),
            partial_tail: false
        }
    );
    let three = run.rows();
    assert_eq!(three.len(), 3);
    assert_eq!(three[..2], two);
    assert_eq!(three[2].key, "twin-c");
    assert_eq!(three[2].tokens, three[0].tokens);
    assert_eq!(three[2].charge, three[0].charge);
    assert_eq!(read("next-generation", &[]).unwrap().complete_lines, 0);
    assert_eq!(run.rows(), three);
}

#[test]
fn kimi_twins_survive_torn_utf8_and_rotation() {
    exercise(Kimi);
}

#[test]
fn codex_twins_survive_torn_utf8_and_rotation() {
    exercise(Codex);
}

#[test]
fn claude_twins_survive_torn_utf8_and_rotation() {
    exercise(Claude);
}
