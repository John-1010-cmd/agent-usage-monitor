use std::{
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
};

use agent_usage_monitor::{
    kimi::{Binding, Identity, Kind, Progress, WireInput, sync_file},
    ledger::Ledger,
    pricing::Tokens,
};

struct Replay(PathBuf);

impl Replay {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let root = Path::new(env!("CARGO_TARGET_TMPDIR"));
        loop {
            let dir = root.join(format!(
                "kimi-decoding-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match fs::create_dir(&dir) {
                Ok(()) => return Self(dir),
                Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
                Err(error) => panic!("create {dir:?}: {error}"),
            }
        }
    }

    fn wire(&self, stream: &str, bytes: &[u8]) {
        let dir = self.0.join(stream);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("wire.jsonl"), bytes).unwrap();
    }

    fn open(&self) -> Ledger {
        Ledger::open(self.0.join("usage.sqlite3")).unwrap()
    }

    fn sync(
        &self,
        ledger: &Ledger,
        stream: &str,
        bind: impl FnMut(u64, Kind) -> Option<Binding>,
    ) -> Progress {
        sync_file(
            ledger,
            WireInput {
                sessions_root: &self.0,
                relative_wire: &Path::new(stream).join("wire.jsonl"),
                stream,
            },
            bind,
        )
        .unwrap()
    }
}

impl Drop for Replay {
    fn drop(&mut self) {
        if let Err(error) = fs::remove_dir_all(&self.0)
            && !std::thread::panicking()
        {
            panic!("remove {:?}: {error}", self.0);
        }
    }
}

fn identity(key: &str) -> Identity {
    Identity {
        key: key.into(),
        session: "synthetic-session".into(),
        agent: None,
        parent_agent: None,
    }
}

#[test]
fn only_reliable_wire_timestamps_participate_in_utc_ranges() {
    let replay = Replay::new();
    let ledger = replay.open();
    for (stream, timestamp) in [
        ("known-time", r#""2025-01-01T05:30:00.123+05:30""#),
        ("local-time", r#""2025-01-01T05:30:00.123""#),
        ("numeric-time", "1735689600123"),
    ] {
        let line = format!(
            "{{\"type\":\"turn\",\"timestamp\":{timestamp},\"payload\":{{\"usage\":{{\"output_tokens\":1}}}}}}\n"
        );
        replay.wire(stream, line.as_bytes());
        replay.sync(&ledger, stream, |offset, kind| {
            (offset == 0 && kind == Kind::Turn).then(|| Binding::Fallback(identity(stream)))
        });
    }
    drop(ledger);

    let ledger = replay.open();
    for key in ["local-time", "numeric-time"] {
        let row = ledger
            .get("kimi", key)
            .unwrap()
            .expect("usage without a trustworthy time");
        assert_eq!(row.occurred_at_ms, None);
        assert_eq!(row.tokens.output, Some(1));
    }
    let rows = ledger
        .events_between(1_735_689_600_123, 1_735_689_600_124)
        .unwrap();
    let [only] = rows.as_slice() else {
        panic!("expected a single event with a trustworthy UTC timestamp: {rows:?}");
    };
    assert_eq!(only.key, "known-time");
    assert_eq!(only.occurred_at_ms, Some(1_735_689_600_123));
}

#[test]
fn old_turn_fixture_books_only_the_fallback_bound_at_its_byte_offset() {
    let replay = Replay::new();
    let fixture = include_bytes!("fixtures/kimi/parent.wire.jsonl");
    let mut lines = fixture.split_inclusive(|byte| *byte == b'\n');
    let start = lines.next().unwrap();
    let fallback = lines.next().unwrap();
    let through = start.len() + fallback.len();
    replay.wire("parent", &fixture[..through]);
    let key = "turn:fixture-turn-a";
    let progress = replay.sync(&replay.open(), "parent", |offset, kind| {
        (offset == start.len() as u64 && kind == Kind::Turn).then(|| {
            Binding::Fallback(Identity {
                key: key.into(),
                session: "fixture-session-a".into(),
                agent: Some("fixture-parent".into()),
                parent_agent: None,
            })
        })
    });

    let ledger = replay.open();
    assert_eq!(progress.complete_lines, 2);
    assert_eq!(progress.through, through as u64);
    let row = ledger
        .get("kimi", key)
        .unwrap()
        .expect("bound fallback turn");
    assert_eq!(row.session.as_deref(), Some("fixture-session-a"));
    assert_eq!(row.tokens.output, Some(30));
}

#[test]
fn bound_synthetic_step_end_keeps_its_given_key_and_only_reported_output() {
    let replay = Replay::new();
    let key = "step:independent-output";
    replay.wire(
        "terminal",
        b"{\"type\":\"step.end\",\"timestamp\":\"2025-01-01T00:00:03.100Z\",\"payload\":{\"usage\":{\"output_tokens\":10}}}\n",
    );
    replay.sync(&replay.open(), "terminal", |offset, kind| {
        (offset == 0 && kind == Kind::StepEnd).then(|| Binding::Independent(identity(key)))
    });

    let ledger = replay.open();
    let row = ledger
        .get("kimi", key)
        .unwrap()
        .expect("bound terminal step");
    assert_eq!(row.key, key);
    assert_eq!(row.session.as_deref(), Some("synthetic-session"));
    assert_eq!(
        row.tokens,
        Tokens {
            output: Some(10),
            ..Tokens::default()
        }
    );
}

#[test]
fn explicit_token_buckets_keep_cache_independent_and_distinguish_null_from_zero() {
    let replay = Replay::new();
    let ledger = replay.open();
    for (stream, usage) in [
        (
            "reported-zero",
            r#"{"new_input_tokens":0,"cache_read_tokens":8,"cache_write_tokens":0,"output_tokens":0}"#,
        ),
        (
            "reported-null",
            r#"{"new_input_tokens":null,"cache_read_tokens":8,"cache_write_tokens":null,"output_tokens":null,"input_tokens":5}"#,
        ),
    ] {
        let wire = format!("{{\"type\":\"turn\",\"payload\":{{\"usage\":{usage}}}}}\n");
        replay.wire(stream, wire.as_bytes());
        replay.sync(&ledger, stream, |offset, kind| {
            (offset == 0 && kind == Kind::Turn).then(|| Binding::Fallback(identity(stream)))
        });
    }
    drop(ledger);

    let ledger = replay.open();
    let zero = ledger.get("kimi", "reported-zero").unwrap().unwrap();
    assert_eq!(
        zero.tokens,
        Tokens {
            new_input: Some(0),
            cache_read: Some(8),
            cache_write: Some(0),
            output: Some(0),
            total_input: None,
        }
    );
    let null = ledger.get("kimi", "reported-null").unwrap().unwrap();
    assert_eq!(
        null.tokens,
        Tokens {
            cache_read: Some(8),
            ..Tokens::default()
        }
    );
}

#[test]
fn generation_duration_is_not_a_total_duration_or_first_token_wait() {
    let replay = Replay::new();
    let ledger = replay.open();
    for (stream, timing) in [
        (
            "generation-present",
            r#", "llmStreamDurationMs":900, "totalDurationMs":4000"#,
        ),
        (
            "generation-unknown",
            r#", "llmStreamDurationMs":-1, "totalDurationMs":4000"#,
        ),
        (
            "total-only",
            r#", "durationMs":4000, "totalDurationMs":4000"#,
        ),
    ] {
        let line = format!(
            "{{\"type\":\"turn\",\"payload\":{{\"usage\":{{\"output_tokens\":7}}{timing}}}}}\n"
        );
        replay.wire(stream, line.as_bytes());
        replay.sync(&ledger, stream, |offset, kind| {
            (offset == 0 && kind == Kind::Turn).then(|| Binding::Fallback(identity(stream)))
        });
    }
    drop(ledger);

    let ledger = replay.open();
    for (key, timing) in [
        ("generation-present", Some(900)),
        ("generation-unknown", None),
        ("total-only", None),
    ] {
        let row = ledger.get("kimi", key).unwrap().unwrap();
        let detail = ledger.kimi_detail(key).unwrap().unwrap();
        assert_eq!(row.tokens.output, Some(7));
        assert_eq!(detail.generation_ms, timing);
        assert_eq!(detail.ttft_ms, None);
    }
}

#[test]
fn bound_usage_record_adds_only_model_even_when_its_usage_differs() {
    let replay = Replay::new();
    let key = "step:with-alias";
    replay.wire(
        "finish",
        b"{\"type\":\"step.end\",\"timestamp\":\"2025-01-01T00:00:00Z\",\"payload\":{\"usage\":{\"output_tokens\":10}}}\n",
    );
    replay.sync(&replay.open(), "finish", |at, kind| {
        (at == 0 && kind == Kind::StepEnd).then(|| Binding::Independent(identity(key)))
    });
    replay.wire(
        "model-link",
        b"{\"payload\":{\"model\":\"synthetic-kimi-alias\",\"usage\":{\"output_tokens\":17,\"output_tokens\":23}},\"type\":\"usage.record\"}\n",
    );
    replay.sync(&replay.open(), "model-link", |at, kind| {
        (at == 0 && kind == Kind::UsageRecord).then(|| Binding::Independent(identity(key)))
    });

    let ledger = replay.open();
    let row = ledger.get("kimi", key).unwrap().unwrap();
    assert_eq!(row.raw_model.as_deref(), Some("synthetic-kimi-alias"));
    assert_eq!(row.tokens.output, Some(10));
    assert_eq!(ledger.events_between(i64::MIN, i64::MAX).unwrap(), [row]);
    assert_eq!(ledger.kimi_deferred_count().unwrap(), 0);
}

#[test]
fn complete_bad_rows_are_quarantined_not_booked_even_with_identity_evidence() {
    let replay = Replay::new();
    let ledger = replay.open();
    let cases: [(&str, &[u8]); 6] = [
        (
            "array-payload",
            br#"{"type":"step.end","payload":[{"output_tokens":10},null]}"#,
        ),
        (
            "array-usage",
            br#"{"type":"step.end","payload":{"usage":[null,null,null,10]}}"#,
        ),
        (
            "duplicate-count",
            br#"{"type":"step.end","payload":{"usage":{"output_tokens":10,"output_tokens":10}}}"#,
        ),
        (
            "unknown-count",
            br#"{"type":"step.end","payload":{"usage":{"output_tokens":null,"input_tokens":10},"llmStreamDurationMs":900}}"#,
        ),
        (
            "invalid-utf8",
            b"{\"type\":\"step.end\",\"payload\":{\"usage\":{\"output_tokens\":10},\"arguments\":\"\xff\"}}",
        ),
        (
            "overflowing-counts",
            br#"{"type":"step.end","payload":{"usage":{"new_input_tokens":18446744073709551615,"output_tokens":10}}}"#,
        ),
    ];
    for (stream, contents) in cases {
        let mut line = contents.to_vec();
        line.push(b'\n');
        replay.wire(stream, &line);
        let progress = replay.sync(&ledger, stream, |at, kind| {
            (at == 0 && kind == Kind::StepEnd).then(|| Binding::Independent(identity(stream)))
        });
        assert_eq!(progress.through, line.len() as u64);
        assert_eq!(progress.complete_lines, 1);
    }
    drop(ledger);

    let ledger = replay.open();
    for (key, contents) in cases {
        assert!(
            ledger.get("kimi", key).unwrap().is_none(),
            "bad record: {key}"
        );
        assert_eq!(ledger.kimi_detail(key).unwrap(), None);
        assert_eq!(
            ledger.cursor("kimi", key).unwrap(),
            (contents.len() + 1) as u64
        );
    }
    assert_eq!(ledger.kimi_deferred_count().unwrap(), cases.len());
}

#[test]
fn starts_waits_and_unknown_non_metering_rows_do_not_make_requests() {
    let replay = Replay::new();
    let wire = concat!(
        "{\"type\":\"turn.start\",\"payload\":{}}\n",
        "{\"type\":\"step.start\",\"payload\":{}}\n",
        "{\"type\":\"tool.wait\",\"payload\":{\"arguments\":[{\"output_tokens\":99}]}}\n",
        "{\"type\":\"unknown.message\",\"payload\":[\"synthetic body\"]}\n",
        "{\"type\":\"unknown.metered\",\"payload\":{\"usage\":{\"output_tokens\":10}}}\n",
    );
    replay.wire("non-terminal", wire.as_bytes());
    let progress = replay.sync(&replay.open(), "non-terminal", |_, _| {
        panic!("a non-terminal or unsupported row cannot request terminal binding")
    });

    let ledger = replay.open();
    assert!(
        ledger
            .events_between(i64::MIN, i64::MAX)
            .unwrap()
            .is_empty()
    );
    assert_eq!(ledger.kimi_deferred_count().unwrap(), 1);
    assert_eq!(progress.complete_lines, 5);
    assert_eq!(
        ledger.cursor("kimi", "non-terminal").unwrap(),
        wire.len() as u64
    );
}

#[test]
fn measurement_retains_only_a_bounded_model_label_and_never_wire_identity() {
    let replay = Replay::new();
    let ledger = replay.open();
    let long_model = "x".repeat(257);
    for (stream, model) in [
        ("known-model", "synthetic-kimi-2.0"),
        ("path-shaped-model", "/synthetic/location"),
        ("oversized-model", &long_model),
    ] {
        let line = format!(
            "{{\"type\":\"turn\",\"payload\":{{\"usage\":{{\"output_tokens\":7}},\"model\":\"{model}\",\"key\":\"wrong-wire-key\",\"session\":\"wrong-wire-session\",\"prompt\":\"synthetic prompt\",\"arguments\":{{\"token\":\"synthetic argument\"}}}}}}\n"
        );
        replay.wire(stream, line.as_bytes());
        replay.sync(&ledger, stream, |offset, kind| {
            (offset == 0 && kind == Kind::Turn).then(|| Binding::Fallback(identity(stream)))
        });
    }
    drop(ledger);

    let ledger = replay.open();
    for (key, model) in [
        ("known-model", Some("synthetic-kimi-2.0")),
        ("path-shaped-model", None),
        ("oversized-model", None),
    ] {
        let row = ledger.get("kimi", key).unwrap().unwrap();
        assert_eq!(row.raw_model.as_deref(), model);
        assert_eq!(row.session.as_deref(), Some("synthetic-session"));
        assert_eq!(row.tokens.output, Some(7));
    }
    assert!(ledger.get("kimi", "wrong-wire-key").unwrap().is_none());
}

#[test]
fn ill_formed_closure_cannot_replace_a_fallback_even_when_its_only_step_is_known() {
    let replay = Replay::new();
    let turn = identity("turn:available");
    let step = identity("step:available");
    let turn_line = b"{\"type\":\"turn\",\"timestamp\":\"2025-01-01T00:00:00Z\",\"payload\":{\"usage\":{\"output_tokens\":10}}}\n";
    replay.wire("fallback", turn_line);
    replay.sync(&replay.open(), "fallback", |_, kind| {
        (kind == Kind::Turn).then(|| Binding::Fallback(turn.clone()))
    });
    let step_line = b"{\"type\":\"step.end\",\"timestamp\":\"2025-01-01T00:00:00Z\",\"payload\":{\"usage\":{\"output_tokens\":10}}}\n";
    replay.wire("member", step_line);
    replay.sync(&replay.open(), "member", |_, kind| {
        (kind == Kind::StepEnd).then(|| Binding::Member {
            turn: turn.clone(),
            step: step.clone(),
        })
    });

    for (stream, line, steps) in [
        ("raw-closure", r#"{"type":"turn.end","payload":{}}"#, None),
        (
            "repeated-member",
            r#"{"type":"turn.end","payload":{}}"#,
            Some(vec![step.key.clone(), step.key.clone()]),
        ),
        (
            "malformed-closure",
            r#"{"type":"turn.end","payload":[]}"#,
            Some(vec![step.key.clone()]),
        ),
    ] {
        replay.wire(stream, format!("{line}\n").as_bytes());
        replay.sync(&replay.open(), stream, |_, kind| {
            if kind != Kind::TurnEnd {
                return None;
            }
            Some(Binding::Complete {
                turn: turn.clone(),
                steps: steps.clone()?,
            })
        });
    }

    let ledger = replay.open();
    let rows = ledger.events_between(i64::MIN, i64::MAX).unwrap();
    let [fallback] = rows.as_slice() else {
        panic!("expected one fallback row, got {rows:?}");
    };
    assert_eq!(fallback.key, turn.key);
    assert_eq!(fallback.tokens.output, Some(10));
    assert!(ledger.get("kimi", &step.key).unwrap().is_none());
    assert_eq!(ledger.kimi_deferred_count().unwrap(), 2);
}

#[test]
fn a_proven_key_is_kept_verbatim_but_mismatched_binding_is_quarantined() {
    let replay = Replay::new();
    let ledger = replay.open();
    let exact_key = "step:合成-步骤.1";
    let mut wrong_session = identity("step:wrong-session");
    wrong_session.session = "other-session".into();
    let mut no_session = identity("step:no-session");
    no_session.session.clear();
    let line = b"{\"type\":\"step.end\",\"payload\":{\"usage\":{\"output_tokens\":10}}}\n";
    for (stream, binding) in [
        ("exact-id", Binding::Independent(identity(exact_key))),
        ("wrong-kind", Binding::Fallback(identity("turn:wrong-kind"))),
        (
            "wrong-session",
            Binding::Member {
                turn: identity("turn:wrong-session"),
                step: wrong_session,
            },
        ),
        ("no-session", Binding::Independent(no_session)),
        ("long-id", Binding::Independent(identity(&"a".repeat(257)))),
    ] {
        replay.wire(stream, line);
        let mut once = Some(binding);
        replay.sync(&ledger, stream, |at, kind| {
            (at == 0 && kind == Kind::StepEnd)
                .then(|| once.take())
                .flatten()
        });
    }
    drop(ledger);

    let ledger = replay.open();
    let row = ledger
        .get("kimi", exact_key)
        .unwrap()
        .expect("evidence-backed logical key");
    assert_eq!(row.key, exact_key);
    assert_eq!(row.tokens.output, Some(10));
    assert_eq!(ledger.kimi_deferred_count().unwrap(), 4);
    for rejected in ["turn:wrong-kind", "step:wrong-session", "step:no-session"] {
        assert!(ledger.get("kimi", rejected).unwrap().is_none());
    }
}
