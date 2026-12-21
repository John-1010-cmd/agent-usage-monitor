//! One test per process: measure retained heap through the public Live interface.
use agent_usage_monitor::{
    live::Live,
    monitor::{ResponseKey, Signal, SignalKind, Tool},
};
use std::{
    alloc::{GlobalAlloc, Layout, System},
    sync::atomic::{AtomicUsize, Ordering::Relaxed},
};

#[global_allocator]
static HEAP: Measured = Measured;
static BYTES: AtomicUsize = AtomicUsize::new(0);
struct Measured;

// SAFETY: all requests pass through unchanged to System, and accounting never allocates.
unsafe impl GlobalAlloc for Measured {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null() {
            BYTES.fetch_add(layout.size(), Relaxed);
        }
        ptr
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        BYTES.fetch_sub(layout.size(), Relaxed);
        unsafe { System.dealloc(ptr, layout) };
    }
}

fn event(id: usize, ms: i64, kind: SignalKind) -> Signal {
    Signal {
        key: ResponseKey {
            source: Tool::Kimi,
            session: "s".into(),
            agent: "a".into(),
            response: id.to_string(),
        },
        source_ms: ms,
        observed_ms: ms,
        kind,
        model: None,
    }
}

#[test]
fn retained_heap_after_reconciled_rounds() {
    let mut live = Live::default();
    let baseline = BYTES.load(Relaxed);
    for i in 0..10_000 {
        let end = event(i, i as i64, SignalKind::End);
        let persisted = [end.key.clone()];
        live.observe_reconciled(end.observed_ms, &persisted, [end]);
    }
    let retained = BYTES.load(Relaxed).saturating_sub(baseline);
    assert!(
        retained < 65_536,
        "persisted terminals retained {retained} bytes"
    );
    for i in 0..2_000 {
        live.observe(event(i, 10_000, SignalKind::Active));
    }
    live.observe_reconciled(20_000, &[], []);
    let idle = BYTES.load(Relaxed).saturating_sub(baseline);
    assert!(idle < 65_536, "expired activity retained {idle} bytes");

    for ms in 20_000..25_000 {
        live.observe(event(20_000, ms, SignalKind::Count(ms as u64)));
    }
    live.observe_reconciled(30_000, &[], [event(20_000, 30_000, SignalKind::Active)]);
    let quiet = BYTES.load(Relaxed).saturating_sub(baseline);
    assert!(
        quiet < 65_536,
        "stale counter window retained {quiet} bytes"
    );
    println!("retained heap bytes: booked={retained}, idle={idle}, quiet={quiet}");
    #[cfg(unix)]
    long_running_cancellations();
    std::hint::black_box(&live);
}

#[cfg(unix)]
fn long_running_cancellations() {
    use std::os::unix::fs::OpenOptionsExt;
    let path = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("live-{}", std::process::id()));
    let file = std::fs::OpenOptions::new()
        .create_new(true)
        .read(true)
        .write(true)
        .mode(0o600)
        .open(&path)
        .unwrap();
    assert!(Live::with_replay_file(file.try_clone().unwrap()).is_err());
    let readonly = std::fs::File::open(&path).unwrap();
    let writeonly = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
    let append = std::fs::OpenOptions::new()
        .read(true)
        .append(true)
        .open(&path)
        .unwrap();
    std::fs::remove_file(&path).unwrap();
    for invalid in [readonly, writeonly, append] {
        assert!(Live::with_replay_file(invalid).is_err());
    }
    let mut live = Live::with_replay_file(file.try_clone().unwrap()).unwrap();
    live.reset();
    let before = BYTES.load(Relaxed);
    let scope = agent_usage_monitor::monitor::Scope {
        range: agent_usage_monitor::monitor::Range::Today,
        zone: "UTC".into(),
        source: None,
        model: None,
    };
    for i in 0..100_000 {
        let kind = if i % 2 == 0 {
            SignalKind::Cancel
        } else {
            SignalKind::End
        };
        live.observe_reconciled(i as i64, &[], [event(i, i as i64, kind)]);
    }
    let closed = BYTES.load(Relaxed).saturating_sub(before);
    let stored = file.metadata().unwrap().len();
    println!("anonymous scratch bytes {stored}");
    assert!(stored > 0 && !path.exists());
    for id in [0, 4096, 99_999] {
        live.observe(event(id, 110_000, SignalKind::Cancel));
    }
    assert_eq!(file.metadata().unwrap().len(), stored);
    println!("100000 cancelled or unconfirmed responses retained {closed} Rust heap bytes");
    assert!(
        closed < 1_048_576,
        "unbounded closed-response heap: {closed}"
    );
    for ms in [120_000, 121_000] {
        for id in [0, 1, 4095, 4096, 50_000, 99_999, 100_000] {
            live.observe(event(id, ms, SignalKind::Count((ms - 120_000) as u64)));
        }
    }
    let rows = live.read(&scope, 0, 121_000, &Default::default()).active;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].tok_s, Some(1000.0));
    // Simulate a short read and a damaged full record without using a path.
    file.set_len(0).unwrap();
    for ms in [121_100, 121_200] {
        if ms == 121_200 {
            file.set_len(stored).unwrap();
        }
        live.observe(event(4096, ms, SignalKind::Active));
        assert_eq!(
            live.read(&scope, 0, ms, &Default::default()).active.len(),
            1
        );
    }
    live.reset();
    assert_eq!(file.metadata().unwrap().len(), 0);
    live.observe(event(0, 122_000, SignalKind::Active));
    assert_eq!(
        live.read(&scope, 0, 122_000, &Default::default())
            .active
            .len(),
        1
    );
    std::hint::black_box(&live);
}
