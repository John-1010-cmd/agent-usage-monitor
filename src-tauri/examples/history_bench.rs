//! Opt-in AC4-03 ledger baseline (no IPC). Optional arguments: warmups samples.
#[cfg(unix)]
use std::path::Path;
use std::{
    fs,
    path::PathBuf,
    time::{Duration, Instant},
};

#[path = "support/history_fixture.rs"]
mod fixture;
use agent_usage_monitor::ledger::Ledger;
use fixture::{GENERATION, NOW, SEED, START, seed, verify};

struct PrivateDir(PathBuf);

impl PrivateDir {
    #[cfg(unix)]
    fn create() -> Self {
        use std::os::unix::fs::DirBuilderExt;
        let work = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .join(".work");
        assert!(work.symlink_metadata().unwrap().is_dir());
        let path = work.join(format!("history-bench-{}", std::process::id()));
        fs::DirBuilder::new().mode(0o700).create(&path).unwrap();
        Self(path)
    }

    #[cfg(not(unix))]
    fn create() -> Self {
        panic!("requires private Unix directory creation")
    }
}

impl Drop for PrivateDir {
    fn drop(&mut self) {
        if let Err(error) = fs::remove_dir_all(&self.0) {
            eprintln!("benchmark cleanup failed: {error}");
        }
    }
}

fn ms(time: Duration) -> f64 {
    time.as_secs_f64() * 1000.0
}

fn main() {
    let mut args = std::env::args().skip(1);
    let warmups: usize = args.next().map_or(10, |n| n.parse().unwrap());
    let samples: usize = args.next().map_or(100, |n| n.parse().unwrap());
    assert!(
        args.next().is_none() && (1..=1000).contains(&warmups) && (1..=1000).contains(&samples)
    );
    #[cfg(target_os = "macos")]
    fixture::machine();
    println!(
        "ledger_only={} app={} arch={} os={} sqlite={} debug_assertions={} seed={SEED} zone=Asia/Shanghai start_ms={START} now_ms={NOW} warmups={warmups} samples={samples}",
        GENERATION,
        env!("CARGO_PKG_VERSION"),
        std::env::consts::ARCH,
        std::env::consts::OS,
        rusqlite::version(),
        cfg!(debug_assertions)
    );
    let dir = PrivateDir::create();
    let path = dir.0.join("usage.sqlite3");
    let begin = Instant::now();
    seed(Ledger::open(&path).unwrap());
    println!(
        "seed_ms={:.3} db_bytes={}",
        ms(begin.elapsed()),
        path.metadata().unwrap().len()
    );
    let db = Ledger::open_dashboard_readonly(&path).unwrap().unwrap();
    let request = fixture::request();
    let query = || {
        let start = Instant::now();
        let result = db.history(&request, NOW, GENERATION);
        let duration = start.elapsed();
        (result.unwrap(), duration)
    };
    let (first, cold) = query();
    verify(&first);
    println!(
        "cold_ms={:.3} models={} daily_buckets={} digest={} summary={:?}",
        ms(cold),
        first.models.len(),
        first.trend.len(),
        first.snapshot.digest,
        first.summary
    );
    let run = |label: &str, count: usize| {
        let mut durations = Vec::with_capacity(count);
        for _ in 0..count {
            let (view, elapsed) = query();
            assert_eq!(view, first);
            durations.push(elapsed);
        }
        print!("{label}_ms=");
        for time in &durations {
            print!(" {:.3}", ms(*time));
        }
        println!();
        durations
    };
    run("warmup", warmups);
    let mut times = run("hot", samples);
    times.sort_unstable();
    let rank = (samples * 95).div_ceil(100);
    println!(
        "verified={} rank={rank} p95_ms={:.3} min_ms={:.3} max_ms={:.3}",
        1 + warmups + samples,
        ms(times[rank - 1]),
        ms(times[0]),
        ms(times[samples - 1])
    );
}
