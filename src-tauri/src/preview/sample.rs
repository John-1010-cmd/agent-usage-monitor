use crate::{
    codex::{Binding, Continuity, PayloadEvidence, PayloadField, Total},
    kimi::nested::{Evidence, Profile, Step, TimeUnit},
};

use super::{Summary, codex, kimi};

#[derive(serde::Serialize)]
pub struct SamplePreview {
    pub kimi: Summary,
    pub codex: Summary,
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
    SamplePreview { kimi, codex }
}
