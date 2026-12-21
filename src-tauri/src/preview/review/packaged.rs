use serde::Serialize;

use super::{Audit, Review, audit, codex, failed, kimi, project};
use crate::{
    codex::{PayloadEvidence, PayloadField},
    kimi::nested::{Evidence, Profile, Step, TimeUnit},
    ledger::Ledger,
    preview::{SamplePreview, ScanTotals, Summary},
    sync::{Failure, Source},
};

#[derive(Serialize)]
pub struct Sample {
    #[serde(flatten)]
    original: SamplePreview,
    review: Pair,
}

#[derive(Serialize)]
struct Pair {
    kimi: FormatReview,
    codex: FormatReview,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Coverage {
    snapshots: usize,
    accepted_meters: usize,
    distinct_keys: usize,
    folded_within: usize,
    repeated_across: usize,
    unchanged: usize,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct FormatReview {
    version: &'static str,
    release: &'static str,
    coverage: Coverage,
    summary: Summary,
    with_model: usize,
    timed: usize,
    added: ScanTotals,
    corrected_before: ScanTotals,
    corrected_after: ScanTotals,
    removed: ScanTotals,
}

impl FormatReview {
    fn new(version: &'static str, review: Review, audit: Audit) -> Self {
        let changes = audit.changes;
        Self {
            version,
            release: "unverified",
            coverage: Coverage {
                snapshots: audit.snapshots,
                accepted_meters: audit.accepted_meters,
                distinct_keys: audit.distinct_keys,
                folded_within: audit.folded_within,
                repeated_across: audit.repeated_across,
                unchanged: audit.unchanged,
            },
            summary: review.summary,
            with_model: review.with_model,
            timed: review.timed,
            added: changes.added,
            corrected_before: changes.corrected_before,
            corrected_after: changes.corrected_after,
            removed: changes.removed,
        }
    }
}

/// Only the packaged fixtures have these explicit synthetic attestations. The version labels
/// are references to the observations; neither the WebView nor the log supplies the proofs.
pub fn sample() -> Result<Sample, Failure> {
    let steps = [Evidence::IndependentWithModel(Step {
        agent: "worker".into(),
        turn_id: "turn".into(),
        message_id: "msg".into(),
        uuid: "step-a".into(),
    })];
    let profile = Profile {
        session: "sample-b2",
        time: TimeUnit::UnixMilliseconds,
        input_other_is_new: true,
        stream_is_generation: false,
    };
    let responses = [PayloadEvidence {
        field: PayloadField::Usage,
        thread: "thread-b2".into(),
        response: "response-a".into(),
        turn: Some("turn".into()),
        input_is_total: true,
        timestamp_is_completion: false,
    }];
    let initial = codex(
        include_bytes!("../../../tests/fixtures/b2/rollout-baseline.jsonl"),
        &responses,
    );
    let empty = Ledger::open(":memory:").map_err(failed)?;
    let (baseline, _) = project(&empty, &[initial])?;
    let reviews = [
        kimi(
            include_bytes!("../../../tests/fixtures/b2/wire.jsonl"),
            profile,
            &steps,
        ),
        codex(
            include_bytes!("../../../tests/fixtures/b2/rollout-synthetic.jsonl"),
            &responses,
        ),
    ];
    let mut reports = audit(&baseline, &reviews)?;
    let [steps, responses] = reviews;
    let mut take = |source| reports.remove(&source).ok_or(Failure::Conflict);
    Ok(Sample {
        original: crate::preview::sample(),
        review: Pair {
            kimi: FormatReview::new("1.7.1", steps, take(Source::Kimi)?),
            codex: FormatReview::new("26.1215.22330", responses, take(Source::Codex)?),
        },
    })
}
