//! Release-only WebView benchmark. Launch with scripts/bench-history-ipc.py.
//! Neither the scenario nor its seed path is selectable from the main application.

#[cfg(not(all(target_os = "macos", not(debug_assertions))))]
fn main() {
    eprintln!("requires a macOS release build");
    std::process::exit(1);
}

#[cfg(all(target_os = "macos", not(debug_assertions)))]
#[path = "support/history_fixture.rs"]
mod fixture;

#[cfg(all(target_os = "macos", not(debug_assertions)))]
#[path = "support/history_ipc.rs"]
mod bench;

#[cfg(all(target_os = "macos", not(debug_assertions)))]
fn main() {
    bench::run();
}
