//! Native profile integration without any registry entry, profile access or
//! persistent consent. The fixture provider is compiled out of normal builds.
use super::*;
use crate::{client_capabilities::HistoryProfile, kimi::nested, local_store};
use std::{fs, io::Write, os::unix::fs::DirBuilderExt, path::PathBuf};

struct Run(PathBuf);
impl Run {
    fn new() -> Self {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/tmp");
        fs::create_dir_all(&root).unwrap();
        let path = root.join(format!("native-ledger-{}", crate::beta::token()));
        fs::DirBuilder::new().mode(0o700).create(&path).unwrap();
        Self(path)
    }
    fn append(&self, path: &str, rows: &str) {
        let path = self.0.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut out = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .unwrap();
        out.write_all(rows.as_bytes()).unwrap();
    }
    fn workflow(&self, store: &Store, source: Source) -> Workflow {
        let home = self.0.join("client");
        let homes = Homes::new(
            Roots {
                kimi: (source == Source::Kimi).then_some(&home),
                codex: (source == Source::Codex).then_some(&home),
            },
            Default::default(),
        )
        .unwrap();
        Workflow::selected(store, homes, 1, Some((source, profile))).unwrap()
    }
}
impl Drop for Run {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}
fn no_fixture(_: &Candidate) -> Option<Evidence<'static>> {
    panic!("unexpected synthetic evidence")
}
fn step(id: &str) -> nested::Step {
    nested::Step {
        agent: "main".into(),
        turn_id: "turn".into(),
        message_id: "msg".into(),
        uuid: id.into(),
    }
}
fn profile(file: &Candidate) -> Option<HistoryProfile> {
    Some(HistoryProfile {
        source: file.area().source(),
        session: "demo-thread".into(),
        independent: |session, key| {
            session == "demo-thread"
                && (matches!(key, "demo-a" | "demo-b")
                    || ["a", "b"]
                        .into_iter()
                        .any(|id| step(id).key(session) == key))
        },
        input_verified: file.area().source() == Source::Codex,
        event_time_verified: true,
        terminal_model_verified: true,
        auxiliary_only: true,
    })
}
const WIRE: &str = "client/sessions/wm_space/session_demo-thread/agents/main/wire.jsonl";
const LOG: &str = "client/sessions/2025/01/01/rollout-live.jsonl";
const ARCHIVE: &str = "client/archived_sessions/rollout-archive.jsonl";
const END: &str = r#"{"type":"context.append_loop_event","time":1735689600000,"agentId":"main","event":{"type":"step.end","turnId":"turn","messageId":"msg","uuid":"a","model":"demo","llmStreamDurationMs":999,"usage":{"inputOther":18,"inputCacheRead":190,"output":7}}}
"#;
fn rollout() -> String {
    include_str!("../../tests/fixtures/codex-meters/rollout.jsonl").replace(
        r#""id":"demo-thread""#,
        r#""id":"demo-thread","source":"vscode""#,
    )
}
fn accept(flow: &mut Workflow, store: &Store, source: Source, added: u64) {
    let cancel = AtomicBool::new(false);
    let index = flow.status().confirmed + 1;
    let review = flow
        .preview(store, &cancel, no_fixture, |i, _| assert_eq!(i, index - 1))
        .unwrap()
        .unwrap();
    assert_eq!(review.totals(source).unwrap().added.records, added);
    review
        .confirm_client(&cancel, WriteConsent::ImportGroup { source, index })
        .unwrap();
}
#[test]
fn reviewed_nested_follows_only_new_bytes_and_resumes_after_fresh_grant() {
    let run = Run::new();
    let store = local_store::initialize(&run.0).unwrap();
    run.append(
        WIRE,
        r#"{"type":"subagent.spawned","parentAgentId":"main","subagentId":"worker"}
{"type":"usage.record","agentId":"main","model":"ignored","usage":{"output":900}}
"#,
    );
    run.append(WIRE, END);
    let mut flow = run.workflow(&store, Source::Kimi);
    let cancel = AtomicBool::new(false);
    accept(&mut flow, &store, Source::Kimi, 1);
    let row = store
        .ledger()
        .unwrap()
        .get("kimi", &step("a").key("demo-thread"))
        .unwrap()
        .unwrap();
    assert_eq!(row.raw_model.as_deref(), Some("demo"));
    assert_eq!(row.tokens.new_input, None);
    assert_eq!(row.tokens.cache_read, Some(190));
    assert_eq!(row.tokens.output, Some(7));
    drop(flow);
    drop(store);
    let store = local_store::open_existing(&run.0).unwrap();
    let mut flow = run.workflow(&store, Source::Kimi);
    assert_eq!(
        flow.poll(&store, &cancel, no_fixture),
        Err(Error::WrongPhase)
    );
    flow.start_client_following(&store, WriteConsent::Follow(Source::Kimi))
        .unwrap();
    flow.pause().unwrap();
    run.append(WIRE, &END.replace(r#""uuid":"a""#, r#""uuid":"b""#));
    flow.resume().unwrap();
    assert_eq!(
        flow.poll(&store, &cancel, no_fixture).unwrap()[0].lines,
        "1"
    );
    assert_eq!(
        flow.poll(&store, &cancel, no_fixture).unwrap()[0].lines,
        "0"
    );
    assert_eq!(
        store
            .ledger()
            .unwrap()
            .events_between(i64::MIN, i64::MAX)
            .unwrap()
            .len(),
        2
    );
}

#[test]
fn reviewed_rollout_and_archive_fold_payload_receipts_without_charging_counts() {
    let run = Run::new();
    let store = local_store::initialize(&run.0).unwrap();
    let data = rollout();
    run.append(LOG, &data);
    run.append(ARCHIVE, &data);
    let mut flow = run.workflow(&store, Source::Codex);
    assert_eq!(flow.status().groups, 2);
    accept(&mut flow, &store, Source::Codex, 2);
    accept(&mut flow, &store, Source::Codex, 0);
    let rows = store
        .ledger()
        .unwrap()
        .events_between(i64::MIN, i64::MAX)
        .unwrap();
    assert_eq!(rows.len(), 2);
    for row in &rows {
        assert_eq!(row.raw_model.as_deref(), Some("synthetic-meters"));
        assert_eq!(row.tokens.known_total().unwrap(), (50, true));
        assert_eq!(row.tokens.cache_read, Some(16));
    }
    let mut reopened = run.workflow(&store, Source::Codex);
    accept(&mut reopened, &store, Source::Codex, 0);
    accept(&mut reopened, &store, Source::Codex, 0);
    assert_eq!(
        store
            .ledger()
            .unwrap()
            .events_between(i64::MIN, i64::MAX)
            .unwrap(),
        rows
    );
}

#[test]
fn reviewed_unknown_key_fork_malformed_buckets_or_wrong_owner_never_commit() {
    let run = Run::new();
    let store = local_store::initialize(&run.0).unwrap();
    for (source, path, data) in [
        (
            Source::Kimi,
            WIRE,
            END.to_owned() + &END.replace(r#""uuid":"a""#, r#""uuid":"unknown""#),
        ),
        (
            Source::Kimi,
            WIRE,
            END.replace(r#""agentId":"main""#, r#""agentId":"worker""#),
        ),
        (
            Source::Kimi,
            WIRE,
            END.replace(r#""usage":{"#, r#""parentAgentId":"other","usage":{"#),
        ),
        (Source::Codex, LOG, rollout().replace("demo-b", "other")),
        (
            Source::Codex,
            LOG,
            rollout().replace(
                r#""source":"vscode""#,
                r#""source":"vscode","forked_from_id":"other""#,
            ),
        ),
        (
            Source::Codex,
            LOG,
            rollout().replace(r#""cached_input_tokens":16"#, r#""cached_input_tokens":41"#),
        ),
        (
            Source::Codex,
            LOG,
            rollout().replace("demo-thread", "unauthorized"),
        ),
    ] {
        let absolute = run.0.join(path);
        fs::create_dir_all(absolute.parent().unwrap()).unwrap();
        fs::write(absolute, data).unwrap();
        let mut flow = run.workflow(&store, source);
        assert!(
            flow.preview(&store, &AtomicBool::new(false), no_fixture, |_, _| {})
                .is_err()
        );
        assert_eq!(flow.status().confirmed, 0);
        let ledger = store.ledger().unwrap();
        assert_eq!(
            ledger
                .cursor(source.name(), flow.files()[0].stream())
                .unwrap(),
            0
        );
        assert!(
            ledger
                .events_between(i64::MIN, i64::MAX)
                .unwrap()
                .is_empty()
        );
    }
}
