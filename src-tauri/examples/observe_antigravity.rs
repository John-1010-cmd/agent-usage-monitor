//! Static field-presence checks only. Never accept a path in argv, discover
//! sessions, infer a client, or enable the live observation protocol.
#[cfg(unix)]
fn run() -> Result<(), &'static str> {
    use agent_usage_monitor::{
        antigravity_inspect::{Error, inspect},
        sync::Source,
    };
    use std::{
        io::{self, Read, Write},
        path::Path,
    };

    let mut args = std::env::args_os().skip(1);
    let (source, confirmation) = match args.next().as_deref().and_then(|s| s.to_str()) {
        Some("--help") if args.next().is_none() => {
            println!(
                "observe_antigravity antigravity_app|antigravity_ide VERSION\n\
                 逐客户端使用本轮明确授权的一份专用 transcript.jsonl，版本为 2–4 段数字。\n\
                 标准输入第一行为绝对路径，第二行为 INSPECT_APP 或 INSPECT_IDE，换行后结束输入。\n\
                 首遍只统计字段出现情况，第二遍复读相同范围核对一致性。\n\
                 事件角色不证明客户端身份。来源不明的行单独隔离，客户端或版本冲突则整份拒绝。\n\
                 每遍最多 2 MiB，单行 256 KiB，最多 512 条（含尾行）。不跟读、不入账。"
            );
            return Ok(());
        }
        Some("antigravity_app") => (Source::AntigravityApp, "INSPECT_APP"),
        Some("antigravity_ide") => (Source::AntigravityIde, "INSPECT_IDE"),
        _ => return Err("INVALID"),
    };
    let version = args.next().ok_or("INVALID")?;
    let version = version.to_str().ok_or("INVALID")?;
    if args.next().is_some() {
        return Err("INVALID");
    }

    // Require EOF after both lines, before allowing even the first open.
    // Bound the entire message, allowing CRLF on each line.
    const MAX_PATH: usize = 4096;
    let limit = MAX_PATH + confirmation.len() + 4;
    let mut request = String::new();
    io::stdin()
        .lock()
        .take((limit + 1) as u64)
        .read_to_string(&mut request)
        .map_err(|_| "INVALID")?;
    let mut lines = request.lines();
    let path = lines.next().ok_or("INVALID")?;
    if request.len() > limit
        || !request.ends_with('\n')
        || path.len() > MAX_PATH
        || path.contains(['\0', '\r'])
        || !Path::new(path).is_absolute()
        || lines.next() != Some(confirmation)
        || lines.next().is_some()
    {
        return Err("INVALID");
    }

    let report = inspect(source, Path::new(path), version).map_err(|error| match error {
        Error::InvalidSelection => "SELECTION",
        Error::MismatchedClient => "MISMATCH",
        Error::Unavailable => "UNAVAILABLE",
        Error::Changed => "CHANGED",
        Error::TooLarge => "LIMIT",
    })?;
    let mut summary = serde_json::to_vec(&report).map_err(|_| "ERROR")?;
    summary.push(b'\n');
    io::stdout().lock().write_all(&summary).map_err(|_| "ERROR")
}

#[cfg(unix)]
fn main() -> std::process::ExitCode {
    match run() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("{message}");
            std::process::ExitCode::FAILURE
        }
    }
}

#[cfg(not(unix))]
fn main() -> std::process::ExitCode {
    std::process::ExitCode::FAILURE
}
