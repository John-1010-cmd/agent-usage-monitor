#![cfg(all(debug_assertions, target_os = "macos"))]

use agent_usage_monitor::{alpha::AlphaHome, ledger::Ledger};
use std::{
    fs,
    os::unix::fs::{DirBuilderExt, PermissionsExt},
    path::PathBuf,
};

struct Run(PathBuf);
impl Run {
    fn new(name: &str) -> Self {
        let work = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .join(".work");
        fs::create_dir_all(&work).unwrap();
        let root = work.join(format!("alpha-{name}-{}", std::process::id()));
        for dir in [
            root.clone(),
            root.join("home"),
            root.join("tmp"),
            root.join("data"),
        ] {
            fs::DirBuilder::new().mode(0o700).create(dir).unwrap();
        }
        Self(root)
    }
    fn claim(&self) -> Option<AlphaHome> {
        let home = self.0.join("home");
        AlphaHome::claim(&self.0, &home, &home, &self.0.join("tmp")).ok()
    }
}
impl Drop for Run {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

#[test]
fn only_the_isolated_run_can_open_its_private_ledger_and_only_once() {
    let run = Run::new("private");
    let path = run.0.join("data/usage.sqlite3");
    let home = run.0.join("home");
    assert!(AlphaHome::claim(&run.0, &run.0, &home, &run.0.join("tmp")).is_err());
    assert!(!path.exists());
    let holder = run.claim().unwrap();
    assert_eq!(holder.ledger_path(), path);
    assert!(run.claim().is_none());
    let db = holder.open_ledger().unwrap();
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert!(Ledger::open_dashboard_readonly(&path).unwrap().is_some());
    drop((db, holder));
    assert!(run.claim().unwrap().open_ledger().is_ok());
}

#[test]
fn a_linked_database_or_sidecar_cannot_redirect_writes_out_of_the_data_dir() {
    use std::os::unix::fs::symlink;
    let run = Run::new("links");
    let holder = run.claim().unwrap();
    let outside = run.0.join("tmp/sentinel");
    fs::File::create(&outside).unwrap();
    for suffix in ["", "-journal", "-shm", "-wal"] {
        let path = run.0.join(format!("data/usage.sqlite3{suffix}"));
        for link in [true, false] {
            if link {
                symlink(&outside, &path).unwrap();
            } else {
                fs::hard_link(&outside, &path).unwrap();
            }
            assert!(holder.open_ledger().is_err());
            assert_eq!(fs::metadata(&outside).unwrap().len(), 0);
            fs::remove_file(&path).unwrap();
        }
    }
    assert!(!holder.ledger_path().exists());
}
