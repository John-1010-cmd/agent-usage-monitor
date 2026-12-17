use std::{
    env, fs,
    io::{ErrorKind, Read, Write},
    os::unix::{fs::DirBuilderExt, process::ExitStatusExt},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::atomic::{AtomicUsize, Ordering},
    thread,
    time::{Duration, Instant},
};

const WORKER: &str = "AUM_TEST_CRASH_WORKER";
const NOTICE: &str = "caller-notified";
const DEADLINE: Duration = Duration::from_secs(15);

fn base() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .join(".work/native")
}

pub(super) struct Scratch(pub PathBuf);
impl Scratch {
    pub(super) fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let base = base();
        for path in [base.parent().unwrap(), base.as_path()] {
            match fs::DirBuilder::new().mode(0o700).create(path) {
                Ok(()) => (),
                Err(e) if e.kind() == ErrorKind::AlreadyExists => assert!(
                    fs::symlink_metadata(path).unwrap().is_dir(),
                    "unsafe scratch parent"
                ),
                Err(e) => panic!("could not prepare scratch parent: {e}"),
            }
        }
        loop {
            let dir = base.join(format!(
                "ac1-crash-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match fs::DirBuilder::new().mode(0o700).create(&dir) {
                Ok(()) => return Self(dir),
                Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
                Err(error) => panic!("could not create crash fixture: {error}"),
            }
        }
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

pub(super) fn worker_root() -> Option<PathBuf> {
    env::var_os(WORKER)?;
    let root = env::current_dir().unwrap().canonicalize().unwrap();
    assert_eq!(
        root.parent(),
        Some(base().canonicalize().unwrap().as_path())
    );
    assert!(
        root.file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("ac1-crash-")
    );
    assert!(root.join("usage.sqlite3").is_file());
    Some(root)
}

pub(super) fn gate(marker: &str) {
    fs::File::create_new(marker).unwrap();
    let mut byte = [0];
    // The parent either releases this exact point, kills this child, or closes the pipe on exit.
    if std::io::stdin().read_exact(&mut byte).is_err() || byte != [1] {
        std::process::exit(3);
    }
}

pub(super) fn notify_caller() {
    fs::File::create_new(NOTICE).unwrap();
}

struct Reap(Child);
impl Drop for Reap {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

pub(super) fn at_gate(root: &Path, marker: &str, terminate: bool) {
    let test = thread::current();
    let mut child = Reap(
        Command::new(env::current_exe().unwrap())
            .args([
                "--exact",
                test.name().unwrap(),
                "--test-threads=1",
                "--nocapture",
            ])
            .current_dir(root)
            .env_clear()
            .env(WORKER, "1")
            .env("HOME", root)
            .env("TMPDIR", root)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let deadline = Instant::now() + DEADLINE;
    while !root.join(marker).is_file() {
        assert!(
            child.0.try_wait().unwrap().is_none(),
            "worker exited without reaching {marker}"
        );
        assert!(Instant::now() < deadline, "worker did not reach {marker}");
        thread::sleep(Duration::from_millis(5));
    }
    assert!(
        !root.join(NOTICE).exists(),
        "notification preceded {marker}"
    );
    if terminate {
        child.0.kill().unwrap();
    } else {
        child.0.stdin.take().unwrap().write_all(&[1]).unwrap();
    }
    let status = loop {
        if let Some(status) = child.0.try_wait().unwrap() {
            break status;
        }
        assert!(
            Instant::now() < deadline,
            "worker did not exit after {marker}"
        );
        thread::sleep(Duration::from_millis(5));
    };
    if terminate {
        assert_eq!(status.signal(), Some(libc::SIGKILL));
    } else {
        assert!(status.success(), "{status}");
    }
    assert_eq!(root.join(NOTICE).exists(), !terminate);
}
