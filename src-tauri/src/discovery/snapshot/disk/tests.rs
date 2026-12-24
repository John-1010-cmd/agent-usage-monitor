use super::super::tests::Fixture;
use super::*;
use std::{
    fs,
    os::unix::fs::{PermissionsExt, symlink},
    path::PathBuf,
};

fn folder(home: &Fixture) -> PathBuf {
    ROOT.iter().fold(home.0.clone(), |path, name| {
        path.join(OsStr::from_bytes(name.to_bytes()))
    })
}

#[test]
fn lazy_roundtrip_and_scoped_clear_include_interrupted_publications() {
    let home = Fixture::new();
    let dir = folder(&home);
    assert!(load(&home.0, Client::Codex).is_none());
    assert!(clear(&home.0));
    assert!(!save(&home.0, Client::AntigravityIde, b"ignored"));
    assert!(!save(&home.0, Client::Codex, b""));
    assert!(!home.0.join("Library").exists());

    for client in [Client::Codex, Client::AntigravityApp, Client::Kimi] {
        assert!(save(&home.0, client, b"one"));
        assert!(save(&home.0, client, b"two"));
        assert_eq!(load(&home.0, client).unwrap(), b"two");
    }
    assert_eq!(dir.metadata().unwrap().mode() & 0o777, 0o700);
    let codex = dir.join("codex.cache");
    assert_eq!(codex.metadata().unwrap().mode() & 0o777, 0o600);
    fs::rename(&codex, dir.join("codex.pending")).unwrap();
    fs::write(dir.join("unrelated"), b"keep").unwrap();
    assert!(clear(&home.0));
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
    assert_eq!(fs::read(dir.join("unrelated")).unwrap(), b"keep");
}

#[test]
fn corruption_wrong_client_version_and_size_never_reach_the_reader() {
    let home = Fixture::new();
    let dir = folder(&home);
    let path = dir.join("codex.cache");
    assert!(save(&home.0, Client::Codex, b"ok"));
    let original = fs::read(&path).unwrap();
    for index in [FORMAT.len() - 1, HEADER - 1, HEADER] {
        let mut modified = original.clone();
        modified[index] ^= 1;
        fs::write(&path, &modified).unwrap();
        assert!(load(&home.0, Client::Codex).is_none());
        assert!(save(&home.0, Client::Codex, b"ok"));
    }
    let wrong = dir.join("kimi.cache");
    fs::rename(&path, &wrong).unwrap();
    assert!(load(&home.0, Client::Kimi).is_none());
    fs::rename(&wrong, &path).unwrap();
    assert!(!save(&home.0, Client::Codex, &vec![0; CAP + 1]));
    assert_eq!(fs::read(&path).unwrap(), original);
    File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_len((HEADER + CAP + 1) as u64)
        .unwrap();
    assert!(load(&home.0, Client::Codex).is_none());
}

#[test]
fn links_unsafe_modes_and_unrelated_files_are_never_followed_or_replaced() {
    let home = Fixture::new();
    let dir = folder(&home);
    let path = dir.join("codex.cache");
    let outside = home.0.join("other");
    let refuse = || {
        assert!(load(&home.0, Client::Codex).is_none());
        assert!(!save(&home.0, Client::Codex, b"new"));
        assert!(!clear(&home.0));
    };
    assert!(save(&home.0, Client::Codex, b"old"));
    fs::rename(&path, &outside).unwrap();
    symlink(&outside, &path).unwrap();
    refuse();
    fs::remove_file(&path).unwrap();
    fs::hard_link(&outside, &path).unwrap();
    refuse();
    fs::remove_file(&path).unwrap();
    fs::rename(&outside, &path).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
    refuse();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    fs::rename(&dir, &outside).unwrap();
    symlink(&outside, &dir).unwrap();
    refuse();
    fs::remove_file(&dir).unwrap();
    fs::rename(&outside, &dir).unwrap();
    assert_eq!(load(&home.0, Client::Codex).unwrap(), b"old");
    fs::write(&path, b"unrelated").unwrap();
    refuse();
    assert_eq!(fs::read(&path).unwrap(), b"unrelated");
}

#[test]
fn an_active_publisher_cannot_be_interrupted_by_other_writers_or_clear() {
    let home = Fixture::new();
    assert!(save(&home.0, Client::Kimi, b"complete"));
    let lock = locked(&home.0, false).unwrap().unwrap();
    assert!(!save(&home.0, Client::Kimi, b"partial"));
    assert!(!clear(&home.0));
    assert_eq!(load(&home.0, Client::Kimi).unwrap(), b"complete");
    drop(lock);
    assert!(clear(&home.0));
}

#[test]
fn a_late_writer_cannot_reverse_a_clear_or_replace_a_newer_result() {
    let home = Fixture::new();
    let client = Client::Kimi;
    let late = begin(&home.0, client).unwrap();
    assert!(clear(&home.0));
    let first = begin(&home.0, client).unwrap();
    assert!(!save_current(&home.0, &late, b"stale"));
    assert!(save_current(&home.0, &first, b"first"));
    let old = begin(&home.0, client).unwrap();
    assert!(save(&home.0, client, b"newer"));
    assert!(!save_current(&home.0, &old, b"old"));
    assert_eq!(load(&home.0, client).unwrap(), b"newer");
    let old = begin(&home.0, client).unwrap();
    assert!(clear(&home.0));
    assert!(!save_current(&home.0, &old, b"late"));
    assert!(load(&home.0, client).is_none());
}
