#[cfg(unix)]
mod console;

#[cfg(unix)]
fn main() -> std::process::ExitCode {
    use agent_usage_monitor::observation::Follow;

    console::run(|tool, version, args| {
        let [seconds] = args else {
            return Err("INVALID");
        };
        let seconds = console::number(seconds, 120)?;
        let paths = console::confirmed_paths(1, "FOLLOW").ok_or("INVALID")?;
        let mut follow = Follow::start(tool, &paths[0], version).map_err(|_| "ERROR")?;
        console::poll_for(seconds, |end| follow.poll_before(end).map_err(|_| "ERROR"))?;
        console::emit(&follow.finish().map_err(|_| "ERROR")?)
    })
}

#[cfg(not(unix))]
fn main() -> std::process::ExitCode {
    std::process::ExitCode::FAILURE
}
