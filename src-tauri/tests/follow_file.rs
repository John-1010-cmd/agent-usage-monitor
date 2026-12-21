#![cfg(unix)]
use agent_usage_monitor::{
    monitor::Tool,
    observation::{Error, Follow},
};
use std::{
    fs::{self, OpenOptions},
    io::Write,
    os::unix::fs::{DirBuilderExt, FileExt},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU32, Ordering},
};

const LIMIT: usize = 2 * 1024 * 1024;

struct Recording(PathBuf);
impl Recording {
    fn new(name: &str, data: &[u8]) -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
            "follow-file-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
        let path = dir.join(name);
        fs::write(&path, data).unwrap();
        Self(path)
    }
    fn wire(data: &[u8]) -> Self {
        Self::new("wire.jsonl", data)
    }
    fn append(&self, bytes: &[u8]) {
        OpenOptions::new()
            .append(true)
            .open(&self.0)
            .unwrap()
            .write_all(bytes)
            .unwrap();
    }
    fn start(&self) -> Result<Follow, Error> {
        Follow::start(Tool::Kimi, &self.0, "0.1-test")
    }
}
impl Drop for Recording {
    fn drop(&mut self) {
        fs::remove_dir_all(self.0.parent().unwrap()).unwrap();
    }
}

#[test]
fn baseline_is_bounded_even_when_it_contains_no_complete_lines() {
    let file = Recording::wire(&vec![b'x'; LIMIT + 1]);
    assert!(matches!(file.start(), Err(Error::TooLarge)));
    fs::write(&file.0, vec![b'x'; LIMIT]).unwrap();
    file.start().unwrap();
}

#[test]
fn polling_rechecks_the_selected_path_and_pins_the_original_file() {
    use std::os::unix::fs::symlink;
    let file = Recording::wire(b"old\n");
    let mut follow = file.start().unwrap();
    follow.poll().unwrap();
    let moved = file.0.with_extension("old");
    fs::rename(&file.0, &moved).unwrap();
    fs::write(&file.0, b"old\n").unwrap();
    assert_eq!(follow.poll(), Err(Error::Changed));

    let mut follow = file.start().unwrap();
    let alias = file.0.with_extension("alias");
    fs::hard_link(&file.0, &alias).unwrap();
    assert_eq!(follow.poll(), Err(Error::Unavailable));
    assert!(matches!(file.start(), Err(Error::Unavailable)));
    fs::remove_file(&alias).unwrap();

    let mut follow = file.start().unwrap();
    fs::rename(&file.0, &alias).unwrap();
    symlink(&alias, &file.0).unwrap();
    assert_eq!(follow.poll(), Err(Error::Unavailable));
    assert!(matches!(file.start(), Err(Error::Unavailable)));
}

#[test]
fn observed_bytes_include_complete_lines_and_the_pending_tail_even_at_the_same_mtime() {
    for (offset, extra) in [(4, b"".as_slice()), (8, b"\n".as_slice())] {
        let file = Recording::wire(b"old\n");
        let mut follow = file.start().unwrap();
        file.append(b"one\ntwo");
        follow.poll().unwrap();
        let writer = OpenOptions::new().write(true).open(&file.0).unwrap();
        let modified = writer.metadata().unwrap().modified().unwrap();
        writer.write_all_at(b"X", offset).unwrap();
        file.append(extra);
        writer.set_modified(modified).unwrap();
        assert_eq!(follow.poll(), Err(Error::Changed));
    }
}

#[test]
fn shrinking_below_either_the_baseline_or_the_observed_end_stops_following() {
    for extra in [b"".as_slice(), b"next\n".as_slice()] {
        let file = Recording::wire(b"old\n");
        let mut follow = file.start().unwrap();
        file.append(extra);
        follow.poll().unwrap();
        let writer = OpenOptions::new().write(true).open(&file.0).unwrap();
        writer.set_len(3 + extra.len() as u64).unwrap();
        assert_eq!(follow.poll(), Err(Error::Changed));
    }
}

#[test]
fn appended_limit_is_cumulative_and_independent_of_the_initial_size() {
    let mut block = vec![b' '; LIMIT / 8];
    *block.last_mut().unwrap() = b'\n';
    let file = Recording::wire(&block.repeat(8));
    let mut follow = file.start().unwrap();
    for _ in 0..2 {
        file.append(&block.repeat(4));
        follow.poll().unwrap();
    }
    file.append(b"x");
    assert_eq!(follow.poll(), Err(Error::TooLarge));
}

#[test]
fn split_utf8_and_crlf_are_metered_once_on_lf_even_with_unchanged_mtime() {
    let file = Recording::new("rollout-demo.jsonl", b"baseline\n");
    let mut follow = Follow::start(Tool::Codex, &file.0, "1.2.3").unwrap();
    let writer = OpenOptions::new().write(true).open(&file.0).unwrap();
    let modified = writer.metadata().unwrap().modified().unwrap();
    for bytes in [
        b"{\"type\":\"\xe4".as_slice(),
        b"\xb8\xad\"}\r",
        b"\n\xff\nnext",
    ] {
        file.append(bytes);
        writer.set_modified(modified).unwrap();
        follow.poll().unwrap();
        follow.poll().unwrap();
    }
    let meters = follow.finish().unwrap().meters;
    assert_eq!(meters.lines, 2);
    assert_eq!(meters.invalid, 1);
    assert!(meters.partial_tail);
}

#[test]
fn a_record_started_before_follow_is_excluded_through_its_first_lf() {
    let file = Recording::wire(b"history\n{\"type\":\"old");
    let mut follow = file.start().unwrap();
    follow.poll().unwrap();
    file.append(b"\"}\r");
    follow.poll().unwrap();
    file.append(b"\n{\"type\":\"new\"}\n");
    follow.poll().unwrap();
    let meters = follow.finish().unwrap().meters;
    assert_eq!(meters.lines, 1);
    assert_eq!(meters.invalid, 0);
    assert!(!meters.partial_tail);
}

#[test]
fn line_limit_excludes_split_crlf_but_applies_before_lf_arrives() {
    let mut line = br#"{"type":"test"}"#.to_vec();
    line.resize(256 * 1024, b' ');
    let file = Recording::wire(b"");
    let mut follow = file.start().unwrap();
    file.append(&line);
    file.append(b"\r");
    follow.poll().unwrap();
    file.append(b"\n");
    follow.poll().unwrap();
    let meters = follow.finish().unwrap().meters;
    assert_eq!((meters.lines, meters.invalid), (1, 0));
    assert!(!meters.partial_tail);

    for excess in [b"x".as_slice(), b"x\n"] {
        let file = Recording::wire(b"");
        let mut follow = file.start().unwrap();
        file.append(&line);
        follow.poll().unwrap();
        file.append(excess);
        assert_eq!(follow.poll(), Err(Error::TooLarge));
    }
}

#[test]
fn a_symlink_in_a_parent_component_is_rejected_even_if_it_reaches_the_pinned_file() {
    let file = Recording::wire(b"");
    let dir = file.0.with_extension("live");
    let moved = file.0.with_extension("moved");
    fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
    let path = dir.join("wire.jsonl");
    fs::rename(&file.0, &path).unwrap();
    let mut follow = Follow::start(Tool::Kimi, &path, "0.1-test").unwrap();
    fs::rename(&dir, &moved).unwrap();
    std::os::unix::fs::symlink(&moved, &dir).unwrap();
    assert_eq!(follow.poll(), Err(Error::Unavailable));
}

#[test]
fn rewriting_the_baseline_delimiter_cannot_create_an_online_record() {
    let file = Recording::wire(b"past\n");
    let mut follow = file.start().unwrap();
    let writer = OpenOptions::new().write(true).open(&file.0).unwrap();
    writer.write_all_at(b" ", 4).unwrap();
    file.append(b"{\"type\":\"usage.record\"}\n");
    assert_eq!(follow.poll(), Err(Error::Changed));
    assert!(matches!(follow.finish(), Err(Error::Changed)));
}
