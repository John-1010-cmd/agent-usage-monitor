use agent_usage_monitor::{
    codex::{Binding, Continuity, PayloadEvidence, PayloadField, Total},
    kimi::nested::{Evidence, Profile, Step, TimeUnit},
    preview::{self, Gap, Pending},
};

const CODEX: &[u8] = include_bytes!("fixtures/preview/rollout.jsonl");
const KIMI: &[u8] = include_bytes!("fixtures/preview/wire.jsonl");

fn response(key: &str) -> Binding {
    Binding::Payload(PayloadEvidence {
        field: PayloadField::Usage,
        thread: "preview-thread".into(),
        response: key.into(),
        turn: None,
        input_is_total: true,
        timestamp_is_completion: false,
    })
}

fn checkpoint(key: &str) -> Binding {
    Binding::Count {
        last: None,
        total: Some(Total::Checkpoint { key: key.into() }),
    }
}

fn interval(key: &str, baseline: &str) -> Binding {
    Binding::Count {
        last: None,
        total: Some(Total::Interval {
            key: key.into(),
            baseline: baseline.into(),
            continuity: Continuity::SameThread,
            covered_responses: Some(vec![]),
        }),
    }
}

#[test]
fn packaged_preview_is_deterministic_and_returns_only_aggregates() {
    let snapshot = serde_json::to_value(preview::sample()).unwrap();
    assert_eq!(
        snapshot,
        serde_json::json!({
            "kimi": {"ready":1, "knownTokens":"27", "incomplete":1, "folded":1,
                "pending":{"unpairedModel":1}, "uncovered":{"invalidRecord":1}},
            "codex": {"ready":1, "knownTokens":"73", "incomplete":0, "folded":1,
                "pending":{"unpairedCount":1,"missingEvidence":1,"counterRollback":1}, "uncovered":{"invalidRecord":1}},
            "antigravity_app": {"ready":1,"knownTokens":"22","incomplete":0,"folded":1,
                "pending":{}, "uncovered":{}},
            "antigravity_ide": {"ready":1,"knownTokens":"9","incomplete":1,"folded":0,
                "pending":{"missingEvidence":1}, "uncovered":{}}
        })
    );
    assert_eq!(serde_json::to_value(preview::sample()).unwrap(), snapshot);
}

#[test]
fn oversized_windows_are_rejected_as_one_gap_not_a_trusted_prefix() {
    let many = b"{}\n".repeat(257);
    let large = vec![b' '; 1024 * 1024 + 1];
    for input in [many, large] {
        for report in [
            preview::kimi(&input, PROFILE, |_| panic!()),
            preview::codex(&input, |_| panic!()),
        ] {
            assert_eq!(report.known_tokens, None);
            assert_eq!(report.uncovered, [(Gap::WindowLimit, 1)].into());
        }
    }
}

#[test]
fn codex_unknown_meter_format_and_corrupt_session_never_inherit_a_previous_header() {
    let wire = std::str::from_utf8(CODEX).unwrap();
    let header = wire.lines().next().unwrap();
    let response_line = wire.lines().nth(2).unwrap();
    let other_header = header.replace("preview-thread", "other");
    let input = format!(
        "{header}\n{{\"type\":\"unmapped\",\"usage\":{{\"output_tokens\":4}}}}\n{other_header}\n{response_line}\n"
    );
    let result = preview::codex(input.as_bytes(), |_| Some(response("r-a")));
    assert_eq!(result.ready, 0);
    assert_eq!(result.uncovered, [(Gap::InvalidRecord, 3)].into());
}

#[test]
fn codex_never_books_across_a_broken_segment_or_uses_a_dependency_name_as_a_reason() {
    let wire = std::str::from_utf8(CODEX).unwrap();
    let header = wire.lines().next().unwrap();
    let checkpoint_line = wire.lines().nth(1).unwrap();
    let next = checkpoint_line.replace("120", "150");
    let broken = format!("{header}\n{checkpoint_line}\nINVALID\n{next}\n{next}\n");
    let result = preview::codex(broken.as_bytes(), |n| match n {
        2 => Some(checkpoint("first")),
        4 => Some(interval("second", "first")),
        5 => Some(interval("third", "counter_rollback")), // missing key, not a diagnosis
        _ => None,
    });
    assert_eq!(result.known_tokens, None);
    assert_eq!(result.uncovered, [(Gap::InvalidRecord, 1)].into());
    assert_eq!(
        result.pending,
        [(Pending::CoverageGap, 1), (Pending::MissingEvidence, 1)].into()
    );
}

#[test]
fn codex_reports_unpaired_last_extra_meter_and_rollback_without_adding_them() {
    let result = preview::codex(CODEX, |n| match n {
        2 => Some(checkpoint("start")),
        3 | 4 => Some(response("r-a")),
        5 => Some(checkpoint("middle")),
        7 => Some(interval("end", "middle")),
        8 => Some(response("r-invalid")),
        _ => None,
    });
    assert_eq!(result.ready, 1);
    assert_eq!(result.known_tokens, Some(73)); // 64 includes 48 cached, 9 includes 5 reasoning
    assert_eq!(result.incomplete, 0);
    assert_eq!(result.folded, 1);
    assert_eq!(
        result.pending,
        [
            (Pending::UnpairedCount, 1),
            (Pending::MissingEvidence, 1),
            (Pending::CounterRollback, 1)
        ]
        .into()
    );
    assert_eq!(result.uncovered, [(Gap::InvalidRecord, 1)].into());
}

const PROFILE: Profile<'static> = Profile {
    session: "example",
    time: TimeUnit::Unknown,
    input_other_is_new: false,
    stream_is_generation: false,
};

fn step(uuid: &str) -> Step {
    Step {
        agent: "worker".into(),
        turn_id: "turn".into(),
        message_id: "msg".into(),
        uuid: uuid.into(),
    }
}

#[test]
fn preview_counts_only_proven_buckets_once_and_keeps_equal_model_hint_separate() {
    let result = preview::kimi(KIMI, PROFILE, |line| match line {
        2 | 3 => Some(Evidence::Independent(step("step-a"))),
        _ => None,
    });
    assert_eq!(result.ready, 1);
    assert_eq!(result.known_tokens, Some(27)); // 20 cached + 7 output, neither 3 nor 8 is attested
    assert_eq!(result.incomplete, 1);
    assert_eq!(result.folded, 1);
    assert_eq!(result.pending, [(Pending::UnpairedModel, 1)].into());
    assert_eq!(result.uncovered, [(Gap::InvalidRecord, 1)].into());
}

#[test]
fn a_bound_model_waits_for_its_terminal_even_when_evidence_arrives_first() {
    let wire = std::str::from_utf8(KIMI).unwrap();
    let hint = wire.split_inclusive('\n').next().unwrap();
    let evidence = |n| {
        Some(if n == 1 {
            Evidence::ModelFor(step("step-a"))
        } else {
            Evidence::Independent(step("step-a"))
        })
    };
    let pending = preview::kimi(hint.as_bytes(), PROFILE, evidence);
    assert_eq!(pending.pending, [(Pending::UnpairedModel, 1)].into());
    assert_eq!(pending.known_tokens, None);
    let complete = preview::kimi(KIMI, PROFILE, evidence);
    assert!(complete.pending.is_empty());
    assert_eq!(complete.known_tokens, Some(27));
}

#[test]
fn broken_lines_and_partial_tail_are_not_candidates_or_known_zero() {
    let line = std::str::from_utf8(KIMI).unwrap().lines().nth(1).unwrap();
    let mut bytes = vec![b'x'; 256 * 1024 + 1];
    bytes.extend_from_slice(b"\n\xff\n");
    bytes.extend_from_slice(format!("{line}\r\n{line}").as_bytes());
    let mut seen = vec![];
    let result = preview::kimi(&bytes, PROFILE, |n| {
        seen.push(n);
        None
    });
    assert_eq!(seen, [3]);
    assert_eq!(result.known_tokens, None);
    assert_eq!(result.pending, [(Pending::MissingEvidence, 1)].into());
    assert_eq!(
        result.uncovered,
        [
            (Gap::InvalidRecord, 1),
            (Gap::TooLarge, 1),
            (Gap::PartialTail, 1)
        ]
        .into()
    );
}

#[test]
fn a_conflict_quarantines_the_identity_not_the_other_step_with_equal_counts() {
    let line = std::str::from_utf8(KIMI).unwrap().lines().nth(1).unwrap();
    let other = line.replace("step-a", "step-b");
    let conflict = line.replace("\"output\":7", "\"output\":9");
    for input in [
        format!("{line}\n{other}\n{conflict}\n"),
        format!("{conflict}\n{other}\n{line}\n"),
    ] {
        let result = preview::kimi(input.as_bytes(), PROFILE, |n| {
            Some(Evidence::Independent(step(if n == 2 {
                "step-b"
            } else {
                "step-a"
            })))
        });
        assert_eq!(result.known_tokens, Some(27));
        assert_eq!(result.ready, 1);
        assert_eq!(result.folded, 0);
        assert_eq!(result.pending, [(Pending::Conflict, 1)].into());
    }
}
