//! Single fixed workload shared by the direct ledger and the WebView benchmarks.
use agent_usage_monitor::{
    ledger::{Batch, Candidate, Ledger},
    monitor::{History, HistoryRequest, Range, Scope, Tab, Tool},
    pricing::{Price, Tokens},
};

pub const START: i64 = 1_735_660_800_000; // 2025-01-01T00:00:00+08:00
pub const NOW: i64 = 1_738_252_799_000; // 2025-01-30T23:59:59+08:00
pub const GENERATION: &str = "history-bench-v1";

pub fn verify(view: &History) {
    assert_eq!(view.summary.records, 100_000);
    assert_eq!(view.summary.known_cost_usd.as_deref(), Some("14.94"));
    assert_eq!(view.snapshot.generation, GENERATION);
    assert_eq!(view.snapshot.scope, request().scope);
    assert_eq!(view.snapshot.as_of_ms, NOW);
    assert_eq!(
        view.snapshot.digest,
        "f5970f952106a826ea1451238c17e371d773f00c9cd6b31c7f9a4d32a52d2209"
    );
    assert_eq!(view.summary.output.as_deref(), Some("5050000"));
    assert_eq!(view.summary.known_tokens.as_deref(), Some("17650000"));
    assert_eq!(view.summary.incomplete_token_records, 20_000);
    assert_eq!(view.summary.priced_records, 20_000);
    assert_eq!(view.snapshot.watermark, "100000");
    assert_eq!((view.snapshot.start_ms, view.snapshot.end_ms), (START, NOW));
    assert_eq!(view.sources, [Tool::Kimi, Tool::Codex, Tool::Claude]);
    assert_eq!(view.models.len(), 12);
    assert_eq!(
        (view.tab, view.page, view.page_count),
        (Tab::Usage, 1, 5000)
    );
    assert_eq!(view.rows.len(), 20);
    for (i, row) in view.rows.iter().enumerate() {
        assert_eq!(row.occurred_at_ms, START + (99_999 - i as i64) * 25_920);
    }
    assert!(!view.hourly);
    assert_eq!(view.trend.len(), 30);
    for (day, bucket) in view.trend.iter().enumerate() {
        assert_eq!(bucket.start_ms, START + day as i64 * 86_400_000);
        assert_eq!(
            bucket.metrics.records,
            if day % 3 == 0 { 3334 } else { 3333 }
        );
    }
}

pub const SEED: u64 = 17;

fn fixture(i: u64) -> Candidate {
    let n = i * 37 + SEED;
    Candidate {
        key: format!("event-{i}"),
        revision: 1,
        occurred_at_ms: Some(START + i as i64 * 25_920),
        session: Some(format!("session-{}", n % 1000)),
        response: Some(format!("response-{i}")),
        raw_model: Some(format!("model-{}", n % 4)),
        tokens: Tokens {
            new_input: Some(100),
            cache_read: Some(10),
            cache_write: (!n.is_multiple_of(5)).then_some(20),
            output: Some(n % 100 + 1),
            total_input: None,
        },
        price: (n % 5 == 1).then(|| Price {
            version: "bench".into(),
            price_key: "fixed".into(),
            rates: ["2", "0.2", "2.5", "10"].map(String::from),
            multiplier: "1".into(),
        }),
    }
}

pub fn seed(db: Ledger) {
    for (index, source) in ["kimi", "codex", "claude"].into_iter().enumerate() {
        let mut ids = (index as u64..100_000).step_by(3);
        let mut from = 0;
        loop {
            let events: Vec<_> = ids.by_ref().take(512).map(fixture).collect();
            if events.is_empty() {
                break;
            }
            let through = from + events.len() as u64;
            db.commit(Batch {
                source,
                stream: "synthetic",
                from,
                through,
                events: &events,
                states: &[],
            })
            .unwrap();
            from = through;
        }
        println!("{source}={from}");
    }
}

#[cfg(target_os = "macos")]
pub fn machine() {
    let mut bytes = [0u8; 128];
    let mut len = bytes.len();
    // SAFETY: fixed NUL-terminated name, writable buffer and size, no new value.
    let result = unsafe {
        libc::sysctlbyname(
            c"hw.model".as_ptr(),
            bytes.as_mut_ptr().cast(),
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    if result == 0
        && let Ok(name) = std::ffi::CStr::from_bytes_until_nul(&bytes)
    {
        println!("machine={}", name.to_string_lossy());
    }
}

pub fn request() -> HistoryRequest {
    HistoryRequest {
        scope: Scope {
            range: Range::Days { days: 30 },
            zone: "Asia/Shanghai".into(),
            source: None,
            model: None,
        },
        tab: Tab::Usage,
        page: 1,
        snapshot: None,
    }
}
