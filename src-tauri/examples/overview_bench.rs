//! Opt-in, read-only dashboard scan. "Cold" clears only this process's
//! projections, leaving the operating system's filesystem cache untouched.
//! Serial refers to source scheduling. Each uses the production file reader.
//! Report only totals, elapsed time, and whether reconciled results agree.
use std::process::ExitCode;

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn measure() -> Option<()> {
    use agent_usage_monitor::discovery::snapshot::{
        Client, Overview, clear_history_cache, read_history, read_overview,
    };
    use sha2::{Digest, Sha256};
    use std::{sync::atomic::AtomicBool, time::Instant};

    let home = std::env::home_dir()?;
    let cancel = AtomicBool::new(false);
    let mut baseline = None;
    let mut previous = None;
    let mut initial_usage = None;
    let mut initial_input = None;
    for (label, cold, parallel) in [
        ("serial_cold", true, false),
        ("parallel_cold", true, true),
        ("parallel_warm_1", false, true),
        ("parallel_warm_2", false, true),
        ("parallel_warm_3", false, true),
    ] {
        if cold {
            clear_history_cache();
        }
        let start = Instant::now();
        let mut view = if parallel {
            read_overview(&home, &cancel).ok()?
        } else {
            let read = |source| read_history(&home, source, &cancel).ok();
            Overview {
                codex: read(Client::Codex),
                antigravity_app: read(Client::AntigravityApp),
                kimi: read(Client::Kimi),
            }
        };
        let elapsed_ms = start.elapsed().as_secs_f64() * 1_000.0;
        // Equal counts alone can hide a change in amounts or attribution.
        // Compare after timing and never print the snapshot or its digest.
        // Active log files can legitimately change between successive runs.
        let mut records = 0u64;
        let mut usage = Sha256::new();
        let mut input = Sha256::new();
        for source in [&mut view.codex, &mut view.antigravity_app, &mut view.kimi] {
            let snapshot = source.as_mut()?;
            snapshot.as_of_ms = 0;
            records += u64::from(snapshot.coverage.unique);
            let h = snapshot.history.as_ref()?;
            input.update(serde_json::to_vec(&(&h.bytes, snapshot.coverage.lines, h.scanned)).ok()?);
            usage.update(
                serde_json::to_vec(&(
                    &snapshot.fields,
                    &snapshot.days,
                    &h.breakdown,
                    &h.events,
                    &h.errors,
                ))
                .ok()?,
            );
        }
        let usage = usage.finalize();
        let input = input.finalize();
        let same_usage = usage == *initial_usage.get_or_insert(usage);
        let same_input_sizes = input == *initial_input.get_or_insert(input);
        let digest = Sha256::digest(serde_json::to_vec(&view).ok()?);
        let same_serial = digest == *baseline.get_or_insert(digest);
        let same_previous = previous.replace(digest).is_none_or(|prior| prior == digest);
        println!(
            "{label} elapsed_ms={elapsed_ms:.2} records={records} same_serial={same_serial} same_previous={same_previous} same_usage={same_usage} same_input_sizes={same_input_sizes}"
        );
    }
    Some(())
}

fn main() -> ExitCode {
    if !std::env::args_os()
        .skip(1)
        .eq([std::ffi::OsString::from("--read-local")])
    {
        eprintln!("Usage: overview_bench --read-local");
        return ExitCode::FAILURE;
    }
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    if measure().is_some() {
        return ExitCode::SUCCESS;
    }
    eprintln!("Overview unavailable");
    ExitCode::FAILURE
}
