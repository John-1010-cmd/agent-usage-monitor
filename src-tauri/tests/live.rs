use agent_usage_monitor::{
    live::Live,
    monitor::{Active, NoRate, Range, ResponseKey, Scope, Signal, SignalKind, Tool},
};

const EPOCH: i64 = 1_735_689_600_000;

fn all() -> Scope {
    Scope {
        range: Range::Today,
        zone: "UTC".into(),
        source: None,
        model: None,
    }
}

fn active(live: &Live, ms: i64) -> Vec<Active> {
    live.read(&all(), EPOCH, EPOCH + ms, &Default::default())
        .active
}

#[test]
fn ac2_01_two_children_and_codex_with_and_without_second_child_evidence() {
    let fixture: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/alpha/signals.json")).unwrap();
    for (counted, visible) in [(true, true), (false, true), (false, false)] {
        let mut live = Live::default();
        for (batch, read_ms) in [("first", 1_200), ("second", 3_600)] {
            for (i, line) in fixture[batch].as_array().unwrap().iter().enumerate().rev() {
                if i == 1 && !visible {
                    continue;
                }
                let id = &line["alpha"];
                live.observe(Signal {
                    key: ResponseKey {
                        source: if i == 2 { Tool::Codex } else { Tool::Kimi },
                        session: id["session"].as_str().unwrap().into(),
                        agent: id["agent"].as_str().unwrap().into(),
                        response: id["response"].as_str().unwrap().into(),
                    },
                    model: Some("alpha".into()),
                    source_ms: chrono::DateTime::parse_from_rfc3339(
                        line["timestamp"].as_str().unwrap(),
                    )
                    .unwrap()
                    .timestamp_millis(),
                    observed_ms: EPOCH + read_ms,
                    kind: if i == 1 && !counted {
                        SignalKind::NoCounter
                    } else {
                        SignalKind::Count(line["count"].as_u64().unwrap())
                    },
                });
            }
        }
        let rows = active(&live, 3_700);
        let mut expected = vec![(Tool::Kimi, Some(60.0), None)];
        if counted {
            expected.push((Tool::Kimi, Some(40.0), None));
        } else if visible {
            expected.push((Tool::Kimi, None, Some(NoRate::Unsupported)));
        }
        expected.push((Tool::Codex, Some(45.0), None));
        assert_eq!(
            rows.iter()
                .map(|a| (a.source, a.tok_s, a.reason))
                .collect::<Vec<_>>(),
            expected
        );
        assert_eq!(
            (rows[0].source_ms, rows[0].observed_ms),
            (EPOCH + 3_000, EPOCH + 3_600)
        );
    }
}

fn signal(ms: i64, kind: SignalKind) -> Signal {
    Signal {
        key: ResponseKey {
            source: Tool::Kimi,
            session: "private-session".into(),
            agent: "private-agent".into(),
            response: "private-response".into(),
        },
        model: Some("alpha".into()),
        source_ms: EPOCH + ms,
        observed_ms: EPOCH + ms + 100,
        kind,
    }
}

fn count(ms: i64, n: u64) -> Signal {
    signal(ms, SignalKind::Count(n))
}

#[test]
fn source_window_slides_on_read_and_activity_expires_without_polling_history() {
    let mut live = Live::default();
    live.observe(count(1_000, 10));
    assert_eq!(active(&live, 1_100)[0].reason, Some(NoRate::Waiting));
    live.observe(count(3_000, 130));
    assert_eq!(active(&live, 3_100)[0].tok_s, Some(60.0));
    live.observe(count(4_000, 160));
    assert_eq!(active(&live, 4_100)[0].tok_s, Some(50.0));
    assert_eq!(active(&live, 6_000)[0].tok_s, Some(30.0));
    let stale = &active(&live, 8_000)[0];
    assert_eq!((stale.tok_s, stale.reason), (None, Some(NoRate::Stale)));
    assert_eq!(active(&live, 13_999)[0].reason, Some(NoRate::Stale));
    assert!(active(&live, 14_000).is_empty());
    let mut delayed = count(1_000, 30);
    delayed.observed_ms = EPOCH + 14_100;
    live.observe(delayed);
    assert!(active(&live, 14_100).is_empty());
}

#[test]
fn terminal_or_cancel_is_final_even_for_a_delayed_batch_and_reset_begins_empty() {
    for kind in [SignalKind::End, SignalKind::Cancel] {
        for started in [true, false] {
            let mut live = Live::default();
            if started {
                live.observe(count(100, 1));
                live.observe(count(200, 2));
            }
            live.observe(signal(300, kind));
            assert!(active(&live, 400).is_empty());
            for mut late in [count(150, 1), count(250, 2), count(450, 3)] {
                late.observed_ms = EPOCH + 500;
                live.observe(late);
            }
            assert!(active(&live, 500).is_empty());
            live.reset();
            live.observe(count(600, 12));
            assert_eq!(active(&live, 700)[0].reason, Some(NoRate::Waiting));
            live.reset();
            assert!(active(&live, 700).is_empty());
        }
    }
}

#[test]
fn a_counter_break_requires_fresh_comparable_points() {
    for mut broken in [
        count(2_000, 90),
        count(1_500, 90),
        count(2_100, 6),
        signal(2_100, SignalKind::NoCounter),
    ] {
        let mut live = Live::default();
        live.observe(count(1_000, 10));
        live.observe(count(2_000, 30));
        broken.observed_ms = EPOCH + 2_200;
        live.observe(broken);
        assert_eq!(active(&live, 2_200)[0].tok_s, None);
        live.observe(count(3_000, 5));
        live.observe(count(4_000, 15));
        assert_eq!(active(&live, 4_100)[0].tok_s, Some(10.0));
    }
}

#[test]
fn unread_future_or_reversed_read_times_cannot_prove_a_rate() {
    let mut live = Live::default();
    let mut delayed = count(100, 10);
    delayed.observed_ms = EPOCH + 1_000;
    live.observe(delayed);
    assert!(active(&live, 999).is_empty());
    live.observe(count(600, 20));
    assert!(active(&live, 1_000).iter().all(|a| a.tok_s.is_none()));
    live.reset();
    let mut future = count(3_000, 30);
    future.observed_ms = EPOCH + 2_000;
    live.observe(future);
    assert!(active(&live, 3_500).is_empty());
}

#[test]
fn one_agent_can_generate_twice_without_inheriting_or_reordering_rates() {
    let mut live = Live::default();
    live.observe(count(100, 0));
    live.observe(count(1_100, 10));
    let mut other = count(1_100, 100);
    other.key.response = "private-second".into();
    live.observe(other.clone());
    let rows = active(&live, 1_200);
    assert_eq!(rows.len(), 2);
    assert_eq!((rows[0].tok_s, rows[1].tok_s), (Some(10.0), None));
    assert_eq!(rows[0].session_mark, rows[1].session_mark);
    assert_eq!(rows[0].agent_mark, rows[1].agent_mark);
    assert_ne!(rows[0].response_mark, rows[1].response_mark);
    for row in &rows {
        for mark in [&row.session_mark, &row.agent_mark, &row.response_mark] {
            assert!((8..=16).contains(&mark.len()) && mark.bytes().all(|b| b.is_ascii_hexdigit()));
        }
    }
    assert!(!serde_json::to_string(&rows).unwrap().contains("private"));
    live.observe(Signal {
        key: other.key,
        ..count(2_100, 150)
    });
    let updated = active(&live, 2_200);
    assert_eq!(updated[1].response_mark, rows[1].response_mark);
    assert_eq!(updated[1].tok_s, Some(50.0));
    live.observe(signal(2_300, SignalKind::End));
    assert_eq!(active(&live, 2_400), vec![updated[1].clone()]);
}

fn by_model(source: Tool, name: Option<&str>) -> Scope {
    Scope {
        model: Some(agent_usage_monitor::monitor::Model {
            source,
            name: name.map(str::to_owned),
        }),
        ..all()
    }
}

fn fixed() -> Scope {
    Scope {
        range: Range::Custom {
            start: "2025-01-01T00:00".into(),
            end: Some("2025-01-01T00:01".into()),
        },
        ..all()
    }
}

#[test]
fn only_matching_activity_and_counts_since_start_in_a_range_ending_now() {
    let mut live = Live::default();
    live.observe(count(100, 10));
    live.observe(count(1_100, 60));
    let mut other = signal(1_200, SignalKind::Active);
    other.key.source = Tool::Codex;
    live.observe(other);
    let read = |scope: &Scope, start| {
        live.read(scope, EPOCH + start, EPOCH + 1_300, &Default::default())
            .active
    };
    let kimi = by_model(Tool::Kimi, Some("alpha"));
    assert_eq!(read(&kimi, 100).len(), 1);
    assert_eq!(read(&kimi, 100)[0].tok_s, Some(50.0));
    assert_eq!(read(&kimi, 101)[0].tok_s, None);
    assert!(read(&kimi, 1_101).is_empty());
    assert!(read(&by_model(Tool::Kimi, None), 0).is_empty());
    assert!(read(&fixed(), 0).is_empty());
    let codex = read(
        &Scope {
            source: Some(Tool::Codex),
            ..all()
        },
        0,
    );
    assert_eq!(codex.len(), 1);
    assert_eq!(codex[0].reason, Some(NoRate::Waiting));
}

#[cfg(unix)]
#[path = "live/completions.rs"]
mod completions;

#[test]
fn terminal_only_pass_expires_other_activity_even_if_old_input_is_replayed() {
    let mut live = Live::default();
    live.observe(count(100, 0));
    live.observe(count(1_100, 60));
    let mut terminal = signal(11_000, SignalKind::End);
    terminal.key.response = "other".into();
    live.observe(terminal);
    assert!(active(&live, 11_100).is_empty());
    // Redelivery with the original read timestamps must not restore the expired window.
    live.observe(count(100, 0));
    live.observe(count(1_100, 60));
    assert!(active(&live, 1_200).is_empty());
    live.observe(count(11_200, 77));
    assert_eq!(active(&live, 11_300)[0].reason, Some(NoRate::Waiting));
}

#[test]
fn reconciled_rounds_guard_replays_and_keep_new_responses_after_churn() {
    let mut live = Live::default();
    let mut cancelled = signal(100, SignalKind::Cancel);
    cancelled.key.response = "cancelled".into();
    let mut unbooked = signal(100, SignalKind::End);
    unbooked.key.response = "unbooked".into();
    let booked = count(100, 0).key;
    live.observe_reconciled(
        EPOCH + 200,
        &[],
        [cancelled.clone(), unbooked.clone(), count(100, 0)],
    );
    assert_eq!(active(&live, 200).len(), 1);
    // A completion without a source timestamp can appear in the ledger alone.
    live.observe_reconciled(EPOCH + 300, std::slice::from_ref(&booked), []);
    assert!(active(&live, 300).is_empty());
    for i in 0..10_000 {
        let mut end = signal(400 + i, SignalKind::End);
        end.key.response = format!("other-{i}");
        let persisted = [end.key.clone()];
        live.observe_reconciled(end.observed_ms, &persisted, [end]);
    }
    live.observe_reconciled(EPOCH + 25_000, &[], []);
    for (ms, n) in [(26_000, 0), (27_000, 60)] {
        let mut batch = vec![count(ms, n)];
        for key in [&cancelled.key, &unbooked.key] {
            batch.push(Signal {
                key: key.clone(),
                ..count(ms, n)
            });
        }
        for i in 0..128 {
            let mut fresh = count(ms, n);
            fresh.key.response = format!("fresh-{i}");
            batch.push(fresh);
        }
        live.observe_reconciled(EPOCH + ms + 100, std::slice::from_ref(&booked), batch);
    }
    let rows = active(&live, 27_100);
    assert_eq!(rows.len(), 128);
    assert!(rows.iter().all(|row| row.tok_s == Some(60.0)));
    live.observe_reconciled(EPOCH + 32_000, &[], []);
    let rows = active(&live, 32_000);
    assert_eq!(rows.len(), 128);
    assert!(rows.iter().all(|row| row.reason == Some(NoRate::Stale)));
    live.observe_reconciled(EPOCH + 37_000, &[], []);
    assert!(active(&live, 37_000).is_empty());
}
