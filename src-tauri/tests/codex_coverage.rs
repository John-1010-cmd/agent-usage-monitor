use agent_usage_monitor::codex::{Entry, Evidence, Observation, Pending, PendingReason, normalize};
use serde_json::{Value, from_str};
use std::{collections::BTreeMap, fs, path::Path};

struct Fixtures {
    scenario: Value,
    files: BTreeMap<String, Vec<Value>>,
}

impl Fixtures {
    fn load() -> Self {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/codex");
        let scenario: Value = from_str(include_str!("fixtures/codex/scenario.json")).unwrap();
        let files = scenario["files"]
            .as_array()
            .unwrap()
            .iter()
            .map(|file| {
                let file = text(file);
                let content = fs::read_to_string(root.join(file)).unwrap();
                let records = content
                    .lines()
                    .map(|line| from_str(line).unwrap())
                    .collect();
                (file.to_owned(), records)
            })
            .collect();
        Self { scenario, files }
    }

    fn record(&self, at: &Value) -> (&str, &Value) {
        let records = &self.files[text(&at["file"])];
        assert_eq!(records[0]["type"], "session_meta");
        let line = usize::try_from(count(&at["line"])).unwrap();
        (text(&records[0]["payload"]["id"]), &records[line - 1])
    }

    fn response<'a>(&'a self, at: &Value) -> Observation<'a> {
        let (thread, record) = self.record(at);
        assert_eq!(record["type"], "response.completed");
        let response = &record["response"];
        Observation {
            key: text(&response["id"]),
            thread,
            output_tokens: count(&response["usage"]["output_tokens"]),
            evidence: Evidence::Response,
        }
    }

    fn token_count<'a>(
        &'a self,
        at: &'a Value,
        usage_field: &str,
        evidence: Evidence<'a>,
    ) -> Observation<'a> {
        self.count_at(at, text(&at["key"]), usage_field, evidence)
    }

    fn count_at<'a>(
        &'a self,
        at: &Value,
        key: &'a str,
        usage_field: &str,
        evidence: Evidence<'a>,
    ) -> Observation<'a> {
        let (thread, record) = self.record(at);
        assert_eq!(record["type"], "event_msg");
        assert_eq!(record["payload"]["type"], "token_count");
        Observation {
            key,
            thread,
            output_tokens: count(&record["payload"]["info"][usage_field]["output_tokens"]),
            evidence,
        }
    }

    fn covered_responses<'a>(&'a self, interval: &Value) -> Option<Vec<&'a str>> {
        let covered = interval
            .get("coveredResponses")
            .expect("interval coverage must be explicit");
        if covered.is_null() {
            return None;
        }
        Some(
            covered
                .as_array()
                .unwrap()
                .iter()
                .map(|at| self.response(at).key)
                .collect(),
        )
    }

    fn interval<'a>(
        &'a self,
        interval: &'a Value,
        covered: Option<&'a [&'a str]>,
    ) -> Observation<'a> {
        self.token_count(
            &interval["to"],
            "total_token_usage",
            Evidence::Interval {
                baseline: text(&interval["from"]["key"]),
                covered_responses: covered,
            },
        )
    }
}

fn text(value: &Value) -> &str {
    value
        .as_str()
        .expect("expected a string in the synthetic fixture")
}

fn count(value: &Value) -> u64 {
    value
        .as_u64()
        .expect("expected an unsigned count in the synthetic fixture")
}

#[test]
fn response_usage_and_its_paired_token_count_book_only_once() {
    let fixtures = Fixtures::load();
    let case = &fixtures.scenario["cases"]["pairedResponse"];
    let same_call = &case["sameCall"];
    let response = fixtures.response(&same_call["response"]);
    let duplicate = fixtures.token_count(
        &same_call["tokenCount"],
        "last_token_usage",
        Evidence::PairedResponse(response.key),
    );
    let equal_but_independent = fixtures.response(&case["independentResponse"]);

    let complete = normalize(&[response, duplicate, equal_but_independent]);
    let a = Entry {
        key: "resp_synthetic_pair_a",
        thread: "synthetic-pair-thread",
        response: Some("resp_synthetic_pair_a"),
        output_tokens: 12,
    };
    let b = Entry {
        key: "resp_synthetic_pair_b",
        thread: "synthetic-pair-thread",
        response: Some("resp_synthetic_pair_b"),
        output_tokens: 12,
    };
    assert_eq!(complete.entries, [a, b]);
    assert!(complete.pending.is_empty());

    let before_a = normalize(&[duplicate, equal_but_independent]);
    assert_eq!(before_a.entries, [b]);
    assert_eq!(
        before_a.pending,
        [Pending {
            key: "paired-token-count",
            reason: PendingReason::MissingResponse("resp_synthetic_pair_a"),
        }]
    );
    assert_eq!(
        normalize(&[duplicate, equal_but_independent, response]),
        complete
    );
}

fn thread_entry(key: &'static str, thread: &'static str, output_tokens: u64) -> Entry<'static> {
    Entry {
        key,
        thread,
        response: None,
        output_tokens,
    }
}

#[test]
fn independent_child_suffix_books_before_late_parent_and_only_the_head_is_added() {
    let fixtures = Fixtures::load();
    let case = &fixtures.scenario["cases"]["lateIndependentSuffix"];
    let head_coverage = fixtures.covered_responses(&case["forkHead"]);
    let tail_coverage = fixtures.covered_responses(&case["independentTail"]);
    let head = fixtures.interval(&case["forkHead"], head_coverage.as_deref());
    let tail = fixtures.interval(&case["independentTail"], tail_coverage.as_deref());
    let parent_checkpoint = fixtures.token_count(
        &case["forkHead"]["from"],
        "total_token_usage",
        Evidence::Checkpoint,
    );
    let parent_usage = fixtures.token_count(
        &case["parentUsage"],
        "last_token_usage",
        Evidence::Standalone,
    );

    let tail_entry = thread_entry("suffix-child-tail", "synthetic-suffix-child", 20);
    let before_parent = normalize(&[head, tail]);
    assert_eq!(before_parent.entries, [tail_entry]);
    assert_eq!(
        before_parent.pending,
        [Pending {
            key: "suffix-child-head",
            reason: PendingReason::MissingBaseline("suffix-parent-fork"),
        }]
    );

    let after_parent = normalize(&[head, tail, parent_checkpoint, parent_usage]);
    assert_eq!(
        after_parent.entries,
        [
            thread_entry("suffix-child-head", "synthetic-suffix-child", 10),
            tail_entry,
            thread_entry("suffix-parent-output", "synthetic-suffix-parent", 100),
        ]
    );
    assert!(after_parent.pending.is_empty());
    assert_eq!(
        normalize(&[parent_usage, parent_checkpoint, tail, head]),
        after_parent
    );
}

#[test]
fn proven_mixed_coverage_leaves_only_the_unassigned_thread_remainder() {
    let fixtures = Fixtures::load();
    let case = &fixtures.scenario["cases"]["mixedCoverage"];
    let interval = &case["proven"];
    let covered = fixtures.covered_responses(interval);
    let end = fixtures.interval(interval, covered.as_deref());
    let start = fixtures.token_count(&interval["from"], "total_token_usage", Evidence::Checkpoint);
    let response = fixtures.response(&case["response"]);

    let result = normalize(&[end, response, start]);
    assert_eq!(
        result.entries,
        [
            thread_entry("overlap-remainder", "synthetic-overlap-thread", 20),
            Entry {
                key: "resp_synthetic_overlap_a",
                thread: "synthetic-overlap-thread",
                response: Some("resp_synthetic_overlap_a"),
                output_tokens: 10,
            },
        ]
    );
    assert!(result.pending.is_empty());

    let before_response = normalize(&[start, end]);
    assert!(before_response.entries.is_empty());
    assert_eq!(
        before_response.pending,
        [Pending {
            key: "overlap-remainder",
            reason: PendingReason::MissingResponse("resp_synthetic_overlap_a"),
        }]
    );
}

#[test]
fn unknown_overlap_keeps_only_the_independently_proven_response() {
    let fixtures = Fixtures::load();
    let case = &fixtures.scenario["cases"]["mixedCoverage"];
    let interval = &case["unproven"];
    let covered = fixtures.covered_responses(interval);
    let end = fixtures.interval(interval, covered.as_deref());
    let start = fixtures.token_count(&interval["from"], "total_token_usage", Evidence::Checkpoint);
    let response = fixtures.response(&case["response"]);

    let result = normalize(&[start, end, response]);
    assert_eq!(
        result.entries,
        [Entry {
            key: "resp_synthetic_overlap_a",
            thread: "synthetic-overlap-thread",
            response: Some("resp_synthetic_overlap_a"),
            output_tokens: 10,
        }]
    );
    assert_eq!(
        result.pending,
        [Pending {
            key: "overlap-remainder",
            reason: PendingReason::UnprovenOverlap,
        }]
    );
}

#[test]
fn counter_rollback_does_not_invent_output_or_a_new_origin() {
    let fixtures = Fixtures::load();
    let case = &fixtures.scenario["cases"]["mixedCoverage"];
    let interval = &case["rollback"];
    let covered = fixtures.covered_responses(interval);
    let rollback = fixtures.interval(interval, covered.as_deref());
    let start = fixtures.token_count(&interval["from"], "total_token_usage", Evidence::Checkpoint);

    let result = normalize(&[start, rollback]);
    assert!(result.entries.is_empty());
    assert_eq!(
        result.pending,
        [Pending {
            key: "overlap-rollback",
            reason: PendingReason::CounterRollback,
        }]
    );
}

#[test]
fn the_original_120_case_deduplicates_archive_and_rescan_by_stable_key() {
    let fixtures = Fixtures::load();
    let evidence = &fixtures.scenario["evidence"];
    let fork = &evidence["fork"];
    let (_, parent_boundary) = fixtures.record(&fork["parentBoundary"]);
    let (_, replayed_boundary) = fixtures.record(&fork["childReplayedBoundary"]);
    assert_eq!(parent_boundary["payload"]["type"], "task_complete");
    assert_eq!(parent_boundary, replayed_boundary);

    let archive_copy = &evidence["archiveCopy"];
    let original = &fork["childCurrentUsage"];
    assert_eq!(original["file"], archive_copy["original"]);
    let archive = serde_json::json!({ "file": archive_copy["copy"], "line": original["line"] });
    let delta = Evidence::Interval {
        baseline: "original-fork",
        covered_responses: Some(&[]),
    };
    let live = fixtures.count_at(original, "child-after-fork", "total_token_usage", delta);
    let archived = fixtures.count_at(&archive, "child-after-fork", "total_token_usage", delta);
    let parent = &evidence["parentNativeUsage"];
    let baseline = fixtures.count_at(
        parent,
        "original-fork",
        "total_token_usage",
        Evidence::Checkpoint,
    );
    let parent_usage = fixtures.count_at(
        parent,
        "parent-output",
        "last_token_usage",
        Evidence::Standalone,
    );

    let child_only = normalize(&[live]);
    assert!(child_only.entries.is_empty());
    assert_eq!(
        child_only.pending,
        [Pending {
            key: "child-after-fork",
            reason: PendingReason::MissingBaseline("original-fork"),
        }]
    );
    let complete = normalize(&[live, baseline, parent_usage, archived, live, parent_usage]);
    assert_eq!(
        complete.entries,
        [
            thread_entry(
                "child-after-fork",
                "00000000-0000-4000-8000-000000000002",
                20
            ),
            thread_entry("parent-output", "00000000-0000-4000-8000-000000000001", 100),
        ]
    );
    assert!(complete.pending.is_empty());
    assert_eq!(normalize(&[baseline, parent_usage, live]), complete);
}
