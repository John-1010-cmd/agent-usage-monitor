#[cfg(unix)]
fn main() -> std::process::ExitCode {
    use agent_usage_monitor::{monitor::Tool, observation::inspect};
    use std::{
        io::{self, BufRead, Read},
        path::Path,
        process::ExitCode,
    };

    let mut args = std::env::args_os().skip(1);
    let tool = match args.next().as_deref().and_then(|s| s.to_str()) {
        Some("kimi") => Tool::Kimi,
        Some("codex") => Tool::Codex,
        _ => {
            eprintln!("用法：observe_meters kimi|codex 客户端版本；从标准输入读取一个绝对路径");
            return ExitCode::FAILURE;
        }
    };
    let Some(version) = args
        .next()
        .and_then(|s| s.into_string().ok())
        .filter(|_| args.next().is_none())
    else {
        return ExitCode::FAILURE;
    };
    eprintln!("仅输入一份获准的测试文件路径（绝对路径），只汇总结构，不写账：");
    let mut path = String::new();
    if io::stdin().lock().take(4097).read_line(&mut path).is_err() || path.len() > 4096 {
        return ExitCode::FAILURE;
    }
    let path = Path::new(path.trim_end_matches(['\r', '\n']));
    match inspect(tool, path, &version) {
        Ok(report) => match serde_json::to_string(&report) {
            Ok(summary) => {
                println!("{summary}");
                ExitCode::SUCCESS
            }
            Err(_) => ExitCode::FAILURE,
        },
        Err(error) => {
            eprintln!("取证未完成：{error:?}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(not(unix))]
fn main() -> std::process::ExitCode {
    std::process::ExitCode::FAILURE
}
