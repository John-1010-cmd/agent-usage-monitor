use agent_usage_monitor::{
    kimi::nested::{Evidence, Profile, Step, TimeUnit},
    preview::{Gap, Pending, Summary, review::kimi},
};

const WIRE: &str = include_str!("fixtures/b2/wire.jsonl");
const PROFILE: Profile<'static> = Profile {
    session: "sample-b2",
    time: TimeUnit::UnixMilliseconds,
    input_other_is_new: true,
    stream_is_generation: false,
};

fn step(uuid: &str) -> Evidence {
    Evidence::IndependentWithModel(Step {
        agent: "worker".into(),
        turn_id: "turn".into(),
        message_id: "msg".into(),
        uuid: uuid.into(),
    })
}

#[test]
fn shared_wire_counts_the_terminal_once_and_keeps_the_hint_separate() {
    let review = kimi(WIRE.as_bytes(), PROFILE, &[step("step-a")]);
    assert_eq!(
        review.summary,
        Summary {
            ready: 1,
            known_tokens: Some(160),
            incomplete: 1,
            folded: 1,
            pending: [(Pending::UnpairedModel, 1)].into(),
            ..Default::default()
        }
    );
    assert_eq!((review.with_model, review.timed), (1, 0));
}

#[test]
fn only_the_exact_terminal_keeps_usage_without_borrowing_a_model_or_unknown_buckets() {
    let wire = WIRE.replace("\"model\":\"synthetic-k\",", "").replace(
        "\"inputCacheCreation\":0",
        "\"inputCacheCreation\":11,\"inputCacheWrite\":12",
    );
    let terminal = wire.lines().last().unwrap();
    let input = format!(
        "{}\n{}\n{wire}{}\n{}\n",
        terminal.replace("worker", "other"),
        terminal.replace("\"turn\"", "\"other\""),
        terminal.replace("msg", "other"),
        terminal.replace("step-a", "other")
    );
    let profile = Profile {
        input_other_is_new: false,
        ..PROFILE
    };
    let review = kimi(input.as_bytes(), profile, &[step("unused"), step("step-a")]);
    assert_eq!(
        review.summary,
        Summary {
            ready: 1,
            known_tokens: Some(140),
            incomplete: 1,
            folded: 1,
            pending: [(Pending::MissingEvidence, 4), (Pending::UnpairedModel, 1)].into(),
            ..Default::default()
        }
    );
    assert_eq!(review.with_model, 0);
}

#[test]
fn a_conflict_quarantines_all_replays_but_keeps_the_equal_usage_of_another_step() {
    let a = WIRE.lines().last().unwrap();
    let b = a.replace("step-a", "step-b");
    for conflict in [
        a.replace("synthetic-k", "other"),
        a.replace("\"output\":60", "\"output\":61"),
    ] {
        for input in [
            format!("{a}\n{b}\n{a}\n{conflict}\n"),
            format!("{conflict}\n{a}\n{b}\n{a}\n"),
        ] {
            let review = kimi(input.as_bytes(), PROFILE, &[step("step-b"), step("step-a")]);
            assert_eq!(
                review.summary,
                Summary {
                    ready: 1,
                    known_tokens: Some(160),
                    incomplete: 1,
                    pending: [(Pending::Conflict, 1)].into(),
                    ..Default::default()
                }
            );
            assert_eq!(review.with_model, 1);
        }
    }
}

#[test]
fn a_step_without_session_scoped_proof_is_never_a_candidate() {
    for (session, independent) in [
        ("", vec![step("step-a")]),
        ("bad/session", vec![step("step-a")]),
        (PROFILE.session, vec![]),
    ] {
        let review = kimi(
            WIRE.as_bytes(),
            Profile { session, ..PROFILE },
            &independent,
        );
        assert_eq!(
            review.summary,
            Summary {
                pending: [(Pending::MissingEvidence, 2), (Pending::UnpairedModel, 1)].into(),
                ..Default::default()
            }
        );
        assert_eq!((review.with_model, review.timed), (0, 0));
    }
}

#[test]
fn timing_needs_positive_output_a_trusted_timestamp_and_at_least_100_generation_ms() {
    let profile = Profile {
        stream_is_generation: true,
        ..PROFILE
    };
    let wire = WIRE.replace(
        "\"llmStreamDurationMs\":2000",
        "\"llmStreamDurationMs\":100",
    );
    for (input, profile, timed) in [
        (wire.clone(), profile, 1),
        (
            wire.replace("DurationMs\":100", "DurationMs\":99"),
            profile,
            0,
        ),
        (wire.replace("\"output\":60", "\"output\":0"), profile, 0),
        (wire.replace("1735689602000", "null"), profile, 0),
        (
            wire,
            Profile {
                time: TimeUnit::Unknown,
                ..profile
            },
            0,
        ),
    ] {
        let review = kimi(input.as_bytes(), profile, &[step("step-a")]);
        assert_eq!(review.summary.ready, 1);
        assert_eq!(review.timed, timed);
    }
}

#[test]
fn line_gaps_are_local_but_an_oversized_window_rejects_even_the_valid_prefix() {
    let line = WIRE.lines().last().unwrap();
    let duplicate = line.replace("\"output\":60", "\"output\":60,\"output\":61");
    let bad_model = line.replace("synthetic-k", "bad/model");
    let mut bytes = vec![b'x'; 256 * 1024 + 1];
    bytes.extend_from_slice(b"\n\xff\n");
    bytes.extend_from_slice(format!("{duplicate}\n{bad_model}\n{line}\r\n{line}").as_bytes());
    let review = kimi(&bytes, PROFILE, &[step("step-a")]);
    assert_eq!(
        review.summary,
        Summary {
            ready: 1,
            known_tokens: Some(160),
            incomplete: 1,
            uncovered: [
                (Gap::InvalidRecord, 3),
                (Gap::TooLarge, 1),
                (Gap::PartialTail, 1)
            ]
            .into(),
            ..Default::default()
        }
    );
    for input in [
        format!("{line}\n{}", "\n".repeat(256)),
        format!("{line}\n{}", " ".repeat(1024 * 1024)),
    ] {
        let review = kimi(input.as_bytes(), PROFILE, &[step("step-a")]);
        assert_eq!(
            review.summary,
            Summary {
                uncovered: [(Gap::WindowLimit, 1)].into(),
                ..Default::default()
            }
        );
        assert_eq!((review.with_model, review.timed), (0, 0));
    }
}

#[test]
fn identity_alone_does_not_attest_the_model_on_a_terminal() {
    let proof = Evidence::Independent(Step {
        agent: "worker".into(),
        turn_id: "turn".into(),
        message_id: "msg".into(),
        uuid: "step-a".into(),
    });
    let review = kimi(WIRE.as_bytes(), PROFILE, &[proof]);
    assert_eq!(review.summary.known_tokens, Some(160));
    assert_eq!(review.with_model, 0);
}
