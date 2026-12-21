//! Explicit one-shot statistics, never run by the offline acceptance suite.
//! No path arguments, ledger, history import, dates, identifiers or raw rows.
#[cfg(any(target_os = "macos", target_os = "linux"))]
use agent_usage_monitor::discovery::snapshot::Client;

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn selection(args: &[std::ffi::OsString]) -> Option<(Vec<Client>, Option<usize>)> {
    let (flag, extra) = args.split_first()?;
    if flag != "--read-local" {
        return None;
    }
    let all_sources = || {
        vec![
            Client::Kimi,
            Client::Codex,
            Client::AntigravityApp,
            Client::AntigravityIde,
        ]
    };
    match extra {
        [] => Some((all_sources(), Some(8))),
        [scope] if scope == "all" => Some((all_sources(), None)),
        [source, limit] => {
            let client = match source.to_str()? {
                "kimi" => Client::Kimi,
                "codex" => Client::Codex,
                "antigravity_app" => Client::AntigravityApp,
                "antigravity_ide" => Client::AntigravityIde,
                _ => return None,
            };
            let cap = match limit.to_str()? {
                "8" => Some(8),
                "32" => Some(32),
                "all" => None,
                _ => return None,
            };
            Some((vec![client], cap))
        }
        _ => None,
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn main() -> std::process::ExitCode {
    use agent_usage_monitor::discovery::snapshot::{read, read_history};
    use std::{env, process::ExitCode, sync::atomic::AtomicBool};
    let Some((sources, limit)) = selection(&env::args_os().skip(1).collect::<Vec<_>>()) else {
        eprintln!(
            "使用 --read-local all 读取全部历史，或 --read-local <来源> <all|8|32>。省略参数时每个来源抽样 8 份。"
        );
        return ExitCode::from(2);
    };
    let Some(home) = env::home_dir().filter(|p| p.is_absolute()) else {
        return ExitCode::FAILURE;
    };
    let mut reports = Vec::new();
    for source in sources {
        let stop = AtomicBool::new(false);
        let report = match limit {
            Some(count) => read(&home, source, count, &stop),
            None => read_history(&home, source, &stop),
        };
        let Ok(snapshot) = report else {
            return ExitCode::FAILURE;
        };
        let mut row = serde_json::json!({
            "source":source,"coverage":snapshot.coverage,"fields":snapshot.fields,
            "observedDays":snapshot.days.len()
        });
        if let Some(mut stats) = snapshot.history {
            stats.events.clear();
            stats.errors.clear();
            stats.breakdown.clear();
            // Only the local window receives per-day model labels.
            let mut counts = serde_json::json!(stats);
            if let Some(fields) = counts.as_object_mut() {
                fields.remove("breakdown");
                fields.remove("events");
                fields.remove("errors");
            }
            row["history"] = counts;
        }
        reports.push(row);
    }
    println!("{}", serde_json::Value::Array(reports));
    ExitCode::SUCCESS
}

#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
#[test]
fn explicit_scope_only_and_no_paths() {
    let parse = |s: &str| selection(&s.split_whitespace().map(Into::into).collect::<Vec<_>>());
    assert_eq!(
        parse("--read-local codex 32"),
        Some((vec![Client::Codex], Some(32)))
    );
    assert_eq!(
        parse("--read-local antigravity_ide 8"),
        Some((vec![Client::AntigravityIde], Some(8)))
    );
    assert_eq!(parse("--read-local").unwrap().0.len(), 4);
    let (sources, scope) = parse("--read-local all").unwrap();
    assert_eq!((sources.len(), scope), (4, None));
    assert_eq!(
        parse("--read-local kimi all"),
        Some((vec![Client::Kimi], None))
    );
    for input in [
        "",
        "codex 32",
        "--read-local codex",
        "--read-local /tmp 8",
        "--read-local all 32",
        "--read-local /tmp all",
        "--read-local codex all 32",
        "--read-local kimi 99",
        "--read-local codex 8 extra",
    ] {
        assert_eq!(parse(input), None);
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn main() -> std::process::ExitCode {
    std::process::ExitCode::FAILURE
}
