#![cfg(unix)]
use agent_usage_monitor::{
    monitor::Tool,
    observation::{Error, FollowSet, inspect_set},
};
use std::{
    fs,
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU32, Ordering},
};

struct Samples(PathBuf);
impl Samples {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
            "set-files-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
        Self(dir)
    }
    fn file(&self, name: &str, data: &str) -> PathBuf {
        let path = self.0.join(name);
        fs::write(&path, data).unwrap();
        path
    }
}
impl Drop for Samples {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn rejected(tool: Tool, paths: &[&Path], version: &str, error: Error) {
    assert_eq!(FollowSet::start(tool, paths, version).err(), Some(error));
    assert_eq!(inspect_set(tool, paths, version).err(), Some(error));
}

#[test]
fn empty_and_five_file_selections_are_rejected() {
    let samples = Samples::new();
    let files = [1, 2, 3, 4, 5].map(|n| samples.file(&format!("rollout-{n}.jsonl"), ""));
    let paths = files.each_ref().map(PathBuf::as_path);
    for selection in [&paths[..0], &paths[..]] {
        rejected(Tool::Codex, selection, "test", Error::InvalidSelection);
    }
}

#[test]
fn repeated_files_are_rejected_even_under_a_path_alias() {
    let samples = Samples::new();
    let path = samples.file("wire.jsonl", "");
    let alias = samples.0.join("./wire.jsonl");
    for same in [&path, &alias] {
        rejected(Tool::Kimi, &[&path, same], "test", Error::InvalidSelection);
    }
}

#[test]
fn unsafe_members_reject_the_whole_selection() {
    use std::{
        ffi::CString,
        os::unix::{ffi::OsStrExt, fs::symlink},
    };
    let samples = Samples::new();
    let first = samples.file("rollout-first.jsonl", "");
    let other = samples.file("rollout-other.jsonl", "");
    let alias = samples.0.join("alias");
    symlink(&samples.0, &alias).unwrap();
    let link = samples.0.join("rollout-link.jsonl");
    symlink(&other, &link).unwrap();
    let pipe = samples.0.join("rollout-pipe.jsonl");
    let name = CString::new(pipe.as_os_str().as_bytes()).unwrap();
    // The NUL-terminated synthetic path lives through mkfifo.
    assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
    for unsafe_path in [
        link,
        alias.join("rollout-other.jsonl"),
        pipe,
        samples.0.join("rollout-missing.jsonl"),
    ] {
        rejected(
            Tool::Codex,
            &[&first, &unsafe_path],
            "test",
            Error::Unavailable,
        );
    }
    fs::hard_link(&other, samples.0.join("extra")).unwrap();
    rejected(Tool::Codex, &[&first, &other], "test", Error::Unavailable);
}

#[test]
fn every_member_must_match_the_selected_tool_and_version_syntax() {
    let samples = Samples::new();
    let codex = samples.file("rollout-one.jsonl", "");
    let kimi = samples.file("wire.jsonl", "");
    rejected(
        Tool::Codex,
        &[&codex, &kimi],
        "test",
        Error::InvalidSelection,
    );
    rejected(Tool::Kimi, &[&kimi, &codex], "test", Error::Unavailable);
    rejected(Tool::Claude, &[&kimi], "test", Error::Unsupported);
    for version in ["", "v1/v2", &"x".repeat(65)] {
        rejected(Tool::Kimi, &[&kimi], version, Error::InvalidSelection);
    }
    rejected(
        Tool::Codex,
        &[&codex, Path::new("rollout-two.jsonl")],
        "test",
        Error::InvalidSelection,
    );
    let sub = samples.0.join("sub");
    fs::DirBuilder::new().mode(0o700).create(&sub).unwrap();
    let traversal = sub.join("../wire.jsonl");
    rejected(Tool::Kimi, &[&traversal], "test", Error::Unavailable);
}

#[test]
fn snapshots_read_from_zero_and_keep_partial_tails_in_selection_order() {
    let samples = Samples::new();
    let record = r#"{"type":"session_meta","payload":{"id":"test"}}"#;
    let a = samples.file("rollout-a.jsonl", &format!("{record}\r\n{record}"));
    let b = samples.file("rollout-b.jsonl", "");
    let c = samples.file("rollout-c.jsonl", &format!("{record}\n{record}\n"));
    let d = samples.file("rollout-d.jsonl", record);
    let paths = [&d as &Path, &c, &a, &b];
    let report = serde_json::to_value(inspect_set(Tool::Codex, &paths, "test").unwrap()).unwrap();
    let files = report["files"].as_array().unwrap();
    assert_eq!(files.len(), 4);
    for (file, (lines, partial)) in files
        .iter()
        .zip([(0, true), (2, false), (1, true), (0, false)])
    {
        assert_eq!(file["meters"]["lines"], lines);
        assert_eq!(file["meters"]["invalid"], 0);
        assert_eq!(file["meters"]["partialTail"], partial);
    }
    FollowSet::start(Tool::Codex, &paths, "test").unwrap();
}

#[test]
fn snapshot_cannot_combine_an_old_first_file_with_a_new_last_file() {
    use std::{io::Write, os::unix::fs::FileExt, thread, time::Duration};
    let samples = Samples::new();
    // Give the writer a window between the two small files. Scheduling may also
    // put the whole snapshot before or after the writes; both orders are valid.
    let middle = samples.file(
        "rollout-middle.jsonl",
        &format!("{}\n", " ".repeat(250_000)).repeat(8),
    );
    let record = "{\"type\":\"session_meta\"}\n";
    for change in ["rewrite", "append", "replace"] {
        let first = samples.file("rollout-first.jsonl", record);
        let last = samples.file("rollout-last.jsonl", "");
        let replacement = samples.file("replacement", &"?".repeat(record.len()));
        let result = thread::scope(|scope| {
            scope.spawn(|| {
                thread::sleep(Duration::from_millis(2));
                match change {
                    "append" => fs::OpenOptions::new()
                        .append(true)
                        .open(&first)
                        .unwrap()
                        .write_all(record.as_bytes())
                        .unwrap(),
                    "rewrite" => fs::OpenOptions::new()
                        .write(true)
                        .open(&first)
                        .unwrap()
                        .write_all_at(b"?", 0)
                        .unwrap(),
                    _ => fs::rename(&replacement, &first).unwrap(),
                }
                fs::write(&last, record).unwrap();
            });
            inspect_set(Tool::Codex, &[&first, &middle, &last], "test")
        });
        match result {
            Ok(report) => {
                let report = serde_json::to_value(report).unwrap();
                let files = &report["files"];
                let old = files[0]["meters"]["lines"] == 1 && files[0]["meters"]["invalid"] == 0;
                assert!(!old || files[2]["meters"]["lines"] == 0, "{change}");
            }
            Err(error) => assert!(matches!(error, Error::Changed | Error::Unavailable)),
        }
    }
}

#[test]
fn file_limit_applies_to_each_member_but_follow_only_checks_the_baseline_delimiter() {
    use std::io::Write;
    let samples = Samples::new();
    let first = samples.file("rollout-first.jsonl", "old\n");
    let second = samples.file("rollout-second.jsonl", &"x".repeat(2 * 1024 * 1024));
    let paths: [&Path; 2] = [&first, &second];
    let mut follow = FollowSet::start(Tool::Codex, &paths, "test").unwrap();
    let mut writer = fs::OpenOptions::new().append(true).open(&second).unwrap();
    writer
        .write_all(b"end\n{\"type\":\"session_meta\"}\n")
        .unwrap();
    follow.poll().unwrap();
    let doc = serde_json::to_value(follow.finish().unwrap()).unwrap();
    assert_eq!(doc["files"][0]["meters"]["lines"], 0);
    assert_eq!(doc["files"][1]["meters"]["lines"], 1);
    assert_eq!(doc["files"][1]["timeline"][0]["kind"], "sessionMeta");
    writer.set_len(2 * 1024 * 1024 + 1).unwrap();
    rejected(Tool::Codex, &paths, "test", Error::TooLarge);
}

#[test]
fn snapshot_line_limit_includes_pending_bytes_but_excludes_crlf() {
    let samples = Samples::new();
    let first = samples.file("rollout-first.jsonl", "{}\n");
    let line = "x".repeat(256 * 1024);
    let second = samples.file("rollout-second.jsonl", &format!("{line}\r\n{line}"));
    let paths: [&Path; 2] = [&first, &second];
    let report = serde_json::to_value(inspect_set(Tool::Codex, &paths, "test").unwrap()).unwrap();
    assert_eq!(report["files"][1]["meters"]["lines"], 1);
    assert_eq!(report["files"][1]["meters"]["partialTail"], true);
    for ending in ["", "\n", "\r\n"] {
        fs::write(&second, format!("{line}x{ending}")).unwrap();
        assert_eq!(
            inspect_set(Tool::Codex, &paths, "test").err(),
            Some(Error::TooLarge)
        );
    }
}
