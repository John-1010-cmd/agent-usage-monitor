use agent_usage_monitor::monitor::Tool;
use std::{
    io::{self, BufRead, Read, Write},
    path::PathBuf,
    process::ExitCode,
    thread::sleep,
    time::{Duration, Instant},
};

pub type Outcome = Result<(), &'static str>;

pub(super) fn line(input: &mut impl BufRead, limit: usize) -> Option<String> {
    let mut text = String::new();
    input.take((limit + 2) as u64).read_line(&mut text).ok()?;
    if text.pop() != Some('\n') {
        return None;
    }
    if text.ends_with('\r') {
        text.pop();
    }
    (text.len() <= limit && !text.contains(['\r', '\0'])).then_some(text)
}

pub fn confirmed_paths(count: usize, answer: &str) -> Option<Vec<PathBuf>> {
    let mut input = io::stdin().lock();
    let mut paths = Vec::with_capacity(count);
    for _ in 0..count {
        let path = PathBuf::from(line(&mut input, 4096)?);
        if !path.is_absolute() {
            return None;
        }
        paths.push(path);
    }
    (line(&mut input, answer.len())? == answer).then_some(paths)
}

pub fn number(text: &str, max: u64) -> Result<u64, &'static str> {
    if !text.bytes().all(|c| c.is_ascii_digit()) {
        return Err("INVALID");
    }
    text.parse()
        .ok()
        .filter(|n| (1..=max).contains(n))
        .ok_or("INVALID")
}

pub fn poll_for(seconds: u64, mut poll: impl FnMut(Instant) -> Outcome) -> Outcome {
    let deadline = Instant::now() + Duration::from_secs(seconds);
    io::stderr().write_all(b"READY\n").map_err(|_| "ERROR")?;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        sleep(remaining.min(Duration::from_millis(100)));
        if Instant::now() >= deadline {
            return Ok(());
        }
        poll(deadline)?;
    }
}

pub fn emit(report: &impl serde::Serialize) -> Outcome {
    let mut summary = serde_json::to_vec(report).map_err(|_| "ERROR")?;
    summary.push(b'\n');
    let mut output = io::stdout().lock();
    output
        .write_all(&summary)
        .and_then(|()| output.flush())
        .map_err(|_| "ERROR")
}

fn args() -> Option<(Tool, String, Vec<String>)> {
    let mut args = std::env::args_os().skip(1);
    let tool = match args.next()?.to_str()? {
        "kimi" => Tool::Kimi,
        "codex" => Tool::Codex,
        _ => return None,
    };
    let version = args.next()?.into_string().ok()?;
    let rest = args.map(|s| s.into_string().ok()).collect::<Option<_>>()?;
    Some((tool, version, rest))
}

pub fn run(observe: fn(Tool, &str, &[String]) -> Outcome) -> ExitCode {
    let result = args()
        .ok_or("INVALID")
        .and_then(|(tool, version, rest)| observe(tool, &version, &rest));
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            let _ = writeln!(io::stderr(), "{message}");
            ExitCode::FAILURE
        }
    }
}
