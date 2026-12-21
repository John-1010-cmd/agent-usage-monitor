use crate::{
    antigravity::{self, Binding as Independent},
    codex::{Binding, Continuity, PayloadEvidence, PayloadField, Total},
    kimi::nested::{Evidence, Profile, Step, TimeUnit},
    sync::Source,
};

use super::{Summary, codex, kimi};

#[derive(serde::Serialize)]
pub struct SamplePreview {
    pub kimi: Summary,
    pub codex: Summary,
    pub antigravity_app: Summary,
    pub antigravity_ide: Summary,
}

// The two bundled inputs deliberately use the same response key in
// different clients. Only the fixture author can supply the attestations.
// For general file imports use the transactional preview and its real ledger.
fn desktop_sample(source: Source, bytes: &[u8], verified_lines: usize) -> Summary {
    let mut summary = Summary::default();
    let mut seen = std::collections::BTreeMap::new();
    for (index, line) in bytes.split_inclusive(|b| *b == b'\n').enumerate() {
        let text = match super::line_text(line) {
            Ok(text) => text,
            Err(gap) => {
                summary.gap(gap);
                continue;
            }
        };
        if index >= verified_lines {
            summary.hold(super::Pending::MissingEvidence);
            continue;
        }
        let proof = Independent {
            conversation_id: "demo-session".into(),
            response_id: "demo-first".into(),
        };
        let Ok(event) = antigravity::decode(source, text, Some(proof)) else {
            summary.gap(super::Gap::InvalidRecord);
            continue;
        };
        let fields = (event.tokens, event.raw_model, event.occurred_at_ms);
        seen.entry(event.key)
            .and_modify(|previous: &mut Option<_>| {
                if previous.as_ref() == Some(&fields) {
                    summary.folded += 1;
                } else {
                    *previous = None;
                }
            })
            .or_insert(Some(fields));
    }
    for event in seen.into_values() {
        if let Some((tokens, ..)) = event {
            summary.count(&tokens);
        } else {
            summary.hold(super::Pending::Conflict);
        }
    }
    summary
}

pub fn sample() -> SamplePreview {
    let profile = Profile {
        session: "example",
        time: TimeUnit::Unknown,
        input_other_is_new: false,
        stream_is_generation: false,
    };
    let kimi = kimi(
        include_bytes!("../../tests/fixtures/preview/wire.jsonl"),
        profile,
        |line| {
            matches!(line, 2 | 3).then(|| {
                Evidence::Independent(Step {
                    agent: "worker".into(),
                    turn_id: "turn".into(),
                    message_id: "msg".into(),
                    uuid: "step-a".into(),
                })
            })
        },
    );
    let codex = codex(
        include_bytes!("../../tests/fixtures/preview/rollout.jsonl"),
        |line| match line {
            2 | 5 => Some(Binding::Count {
                last: None,
                total: Some(Total::Checkpoint {
                    key: if line == 2 { "start" } else { "middle" }.into(),
                }),
            }),
            3 | 4 | 8 => Some(Binding::Payload(PayloadEvidence {
                field: PayloadField::Usage,
                thread: "preview-thread".into(),
                response: if line == 8 { "r-invalid" } else { "r-a" }.into(),
                turn: None,
                input_is_total: true,
                timestamp_is_completion: false,
            })),
            7 => Some(Binding::Count {
                last: None,
                total: Some(Total::Interval {
                    key: "end".into(),
                    baseline: "middle".into(),
                    continuity: Continuity::SameThread,
                    covered_responses: None,
                }),
            }),
            _ => None,
        },
    );
    SamplePreview {
        kimi,
        codex,
        antigravity_app: desktop_sample(
            Source::AntigravityApp,
            include_bytes!("../../tests/fixtures/antigravity/app.jsonl"),
            2,
        ),
        antigravity_ide: desktop_sample(
            Source::AntigravityIde,
            include_bytes!("../../tests/fixtures/antigravity/ide.jsonl"),
            1,
        ),
    }
}
