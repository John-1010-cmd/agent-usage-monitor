use agent_usage_monitor::{
    codex::{PayloadEvidence, PayloadField},
    preview::{Gap, Pending, Summary, review::codex},
};

const ROLLOUT: &str = include_str!("fixtures/b2/rollout-synthetic.jsonl");

fn evidence(response: &str) -> PayloadEvidence {
    PayloadEvidence {
        thread: "thread-b2".into(),
        turn: Some("turn".into()),
        response: response.into(),
        field: PayloadField::Usage,
        input_is_total: true,
        timestamp_is_completion: false,
    }
}

#[test]
fn only_independently_attested_unique_responses_contribute_to_rollout_usage() {
    let proof = [evidence("response-a")];
    let review = codex(ROLLOUT.as_bytes(), &proof);
    assert_eq!(
        review.summary,
        Summary {
            ready: 1,
            known_tokens: Some(200), // 110 includes 80 cached, 90 includes 40 reasoning
            incomplete: 0,
            folded: 1,
            pending: [(Pending::UnpairedCount, 1)].into(),
            uncovered: Default::default(),
        }
    );
    assert_eq!((review.with_model, review.timed), (1, 0));

    let unproven = codex(ROLLOUT.as_bytes(), &[]);
    assert_eq!(unproven.summary.known_tokens, None);
    assert_eq!(
        unproven.summary.pending,
        [(Pending::MissingEvidence, 2), (Pending::UnpairedCount, 1)].into()
    );

    let header = r#"{"type":"session_meta","payload":{"id":"thread-b2"}}"#;
    let response = r#"{"type":"response_item","payload":{"turn_id":"turn","response_id":"response-a","usage":{"output_tokens":90}}}"#;
    let single = format!("{header}\n{response}\n");
    for mismatch in [
        PayloadEvidence {
            thread: "elsewhere".into(),
            ..evidence("response-a")
        },
        PayloadEvidence {
            turn: None,
            ..evidence("response-a")
        },
        PayloadEvidence {
            field: PayloadField::TokenUsage,
            ..evidence("response-a")
        },
        evidence("response-b"),
    ] {
        let held = codex(single.as_bytes(), &[mismatch]);
        assert_eq!(held.summary.pending, [(Pending::MissingEvidence, 1)].into());
        assert_eq!(held.summary.known_tokens, None);
    }
    for incomplete in [
        response.replace(r#""turn_id":"turn","#, ""),
        response.replace(r#""response_id":"response-a","#, ""),
    ] {
        let held = codex(format!("{header}\n{incomplete}\n").as_bytes(), &proof);
        assert_eq!(held.summary.pending, [(Pending::MissingEvidence, 1)].into());
    }

    for broken in [
        r#"{"type":"session_meta","payload":{}}"#,
        r#"{"type":"session_meta","payload":{"id":"other"}}"#,
        r#"{"type":"session_meta","payload":{"id":"thread-b2","id":"other"}}"#,
    ] {
        let wire = format!("{response}\n{header}\n{broken}\n{response}\n{response}");
        let held = codex(wire.as_bytes(), &proof);
        assert_eq!(
            held.summary,
            Summary {
                pending: [(Pending::MissingEvidence, 2)].into(),
                uncovered: [(Gap::InvalidRecord, 1), (Gap::PartialTail, 1)].into(),
                ..Summary::default()
            }
        );
    }

    let conflict = response.replace("90", "91");
    let other = response
        .replace("response-a", "response-b")
        .replace("usage", "token_usage");
    let both = [
        PayloadEvidence {
            field: PayloadField::TokenUsage,
            ..evidence("response-b")
        },
        evidence("response-a"),
    ];
    for wire in [
        format!("{ROLLOUT}{other}\n{conflict}\n"),
        format!("{header}\n{conflict}\n{other}\n{ROLLOUT}"),
    ] {
        let review = codex(wire.as_bytes(), &both);
        assert_eq!(
            review.summary,
            Summary {
                ready: 1,
                known_tokens: Some(90),
                incomplete: 1,
                pending: [(Pending::Conflict, 1), (Pending::UnpairedCount, 1)].into(),
                ..Summary::default()
            }
        );
        assert_eq!((review.with_model, review.timed), (0, 0));
    }
}
