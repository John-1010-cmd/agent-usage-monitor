#[cfg(unix)]
mod console;

#[cfg(unix)]
fn wait_after(seconds: u64) -> Result<std::time::Instant, &'static str> {
    use std::{
        io::{self, Read, Write},
        sync::mpsc,
        thread,
        time::{Duration, Instant},
    };

    let deadline = Instant::now() + Duration::from_secs(seconds);
    // A fixed second answer could already be in stdin's read-ahead buffer.
    // This nonce enforces the ordering of prompts, not the archive action.
    let mut bytes = [0_u8; 8];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut source| source.read_exact(&mut bytes))
        .map_err(|_| "ERROR")?;
    let nonce = format!("{:016x}", u64::from_be_bytes(bytes));
    writeln!(io::stderr(), "READY {nonce}").map_err(|_| "ERROR")?;
    // A partial line on an open pipe must not keep the process alive. This
    // worker owns only stdin, never an archive handle or a path to reopen.
    let (tx, rx) = mpsc::channel();
    thread::Builder::new()
        .spawn(move || {
            let answer = format!("AFTER {nonce}");
            let confirmed =
                console::line(&mut io::stdin().lock(), answer.len()).as_ref() == Some(&answer);
            let _ = tx.send(confirmed);
        })
        .map_err(|_| "ERROR")?;
    let confirmed = rx
        .recv_timeout(deadline.saturating_duration_since(Instant::now()))
        .map_err(|_| "ERROR")?;
    if Instant::now() >= deadline {
        return Err("ERROR");
    }
    confirmed.then_some(deadline).ok_or("INVALID")
}

#[cfg(unix)]
fn main() -> std::process::ExitCode {
    use agent_usage_monitor::{
        monitor::Tool,
        observation::{ArchiveSet, FollowSet, inspect_set},
    };
    use std::path::PathBuf;

    enum Mode {
        Snapshot,
        Follow(u64),
        Archive(u64),
    }

    console::run(|tool, version, args| {
        let (count, answer, mode) = match args {
            [mode, count] if mode == "snapshot" => (count, "SNAPSHOT", Mode::Snapshot),
            [mode, count, seconds] if mode == "follow" => (
                count,
                "FOLLOW_SET",
                Mode::Follow(console::number(seconds, 120)?),
            ),
            [mode, count, seconds] if mode == "archive" && tool == Tool::Kimi => (
                count,
                "ARCHIVE_SET",
                Mode::Archive(console::number(seconds, 120)?),
            ),
            _ => return Err("INVALID"),
        };
        let count = console::number(count, 4)? as usize;
        let paths = console::confirmed_paths(count, answer).ok_or("INVALID")?;
        let paths: Vec<_> = paths.iter().map(PathBuf::as_path).collect();
        match mode {
            Mode::Snapshot => {
                console::emit(&inspect_set(tool, &paths, version).map_err(|_| "ERROR")?)
            }
            Mode::Follow(seconds) => {
                let mut follow = FollowSet::start(tool, &paths, version).map_err(|_| "ERROR")?;
                console::poll_for(seconds, |end| follow.poll_before(end).map_err(|_| "ERROR"))?;
                console::emit(&follow.finish().map_err(|_| "ERROR")?)
            }
            Mode::Archive(seconds) => {
                let archive = ArchiveSet::start(tool, &paths, version).map_err(|_| "ERROR")?;
                let deadline = wait_after(seconds)?;
                console::emit(&archive.finish_before(deadline).map_err(|_| "ERROR")?)
            }
        }
    })
}

#[cfg(not(unix))]
fn main() -> std::process::ExitCode {
    std::process::ExitCode::FAILURE
}
