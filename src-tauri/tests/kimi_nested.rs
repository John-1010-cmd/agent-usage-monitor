#![cfg(unix)]

use std::{
    fs::{self, DirBuilder, OpenOptions},
    io::{ErrorKind, Write},
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
};

use agent_usage_monitor::{
    kimi::{
        WireInput,
        nested::{Evidence, Profile, Step, TimeUnit},
    },
    ledger::{Effects, Ledger},
    pricing::Tokens,
    sync::{SelectedFile, Status, sync_once},
};

const WIRE: &str = include_str!("fixtures/kimi-nested/wire.jsonl");
const SESSION: &str = "demo-session";
fn line(n: usize) -> &'static str {
    WIRE.split_inclusive('\n').nth(n - 1).unwrap()
}
fn step() -> Step {
    Step {
        agent: "demo-worker".into(),
        turn_id: "turn-demo".into(),
        message_id: "message-demo".into(),
        uuid: "end-demo".into(),
    }
}
fn profile() -> Profile<'static> {
    Profile {
        session: SESSION,
        time: TimeUnit::UnixMilliseconds,
        input_other_is_new: true,
        stream_is_generation: true,
    }
}
struct Run(PathBuf);
impl Run {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        loop {
            let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
                "nested-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match DirBuilder::new().mode(0o700).create(&dir) {
                Ok(()) => return Self(dir),
                Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("cannot create isolated replay: {e}"),
            }
        }
    }
    fn open(&self) -> Ledger {
        Ledger::open(self.0.join("usage.sqlite3")).unwrap()
    }
    fn append(&self, content: &str) {
        OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.0.join("wire.jsonl"))
            .unwrap()
            .write_all(content.as_bytes())
            .unwrap();
    }
    fn input<'a>(&'a self, stream: &'a str) -> WireInput<'a> {
        WireInput {
            sessions_root: &self.0,
            relative_wire: Path::new("wire.jsonl"),
            stream,
        }
    }
}
impl Drop for Run {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

#[test]
fn only_the_attested_terminal_is_booked_with_its_own_time_buckets_and_stream_duration() {
    let run = Run::new();
    run.append(line(1));
    run.append(line(2));
    let selected = SelectedFile::kimi_nested(run.input("live"), profile(), |offset| {
        assert_eq!(offset, line(1).len() as u64);
        Some(Evidence::Independent(step()))
    });
    let report = sync_once(&run.open(), &mut [selected]);
    assert_eq!(report.kimi.status(), Status::ReadThrough);
    assert_eq!(report.kimi.confirmed_lines(), 2);
    assert_eq!(
        report.kimi.effects(),
        Effects {
            inserted: 1,
            ..Default::default()
        }
    );
    let db = run.open();
    let rows = db.events_between(i64::MIN, i64::MAX).unwrap();
    assert_eq!(rows.len(), 1);
    let item = &rows[0];
    assert_eq!(item.occurred_at_ms, Some(1_735_689_602_123));
    assert_eq!(item.session.as_deref(), Some(SESSION));
    assert_eq!(item.response.as_deref(), Some(item.key.as_str()));
    assert_eq!(
        item.tokens,
        Tokens {
            new_input: Some(36),
            cache_read: Some(12),
            output: Some(18),
            ..Tokens::default()
        }
    );
    assert_eq!(item.tokens.known_total().unwrap(), (66, false));
    assert!(item.charge.is_none() && item.raw_model.is_none());
    let detail = db.kimi_detail(&item.key).unwrap().unwrap();
    assert_eq!(detail.agent.as_deref(), Some("demo-worker"));
    assert_eq!(detail.generation_ms, Some(1500));
    assert_eq!(detail.ttft_ms, None);
}

#[test]
fn unknown_input_and_time_semantics_do_not_hide_the_known_output_or_invent_a_timestamp() {
    let run = Run::new();
    run.append(line(2));
    let unknown = Profile {
        session: SESSION,
        time: TimeUnit::Unknown,
        input_other_is_new: false,
        stream_is_generation: false,
    };
    let result = sync_once(
        &run.open(),
        &mut [SelectedFile::kimi_nested(
            run.input("unverified"),
            unknown,
            |_| Some(Evidence::Independent(step())),
        )],
    );
    assert_eq!(result.kimi.effects().inserted, 1);
    let key = step().key(SESSION);
    let db = run.open();
    let stored = db.get("kimi", &key).unwrap().unwrap();
    assert_eq!(
        stored.tokens,
        Tokens {
            cache_read: Some(12),
            output: Some(18),
            ..Tokens::default()
        }
    );
    assert_eq!(stored.tokens.known_total().unwrap(), (30, false));
    assert_eq!(stored.occurred_at_ms, None);
    assert_eq!(db.kimi_detail(&key).unwrap().unwrap().generation_ms, None);
    assert!(db.events_between(i64::MIN, i64::MAX).unwrap().is_empty());
}

#[test]
fn a_torn_model_link_resumes_after_reopen_and_only_corrects_the_step_model() {
    use agent_usage_monitor::{
        catalog::{Catalog, CatalogEntry, Layer, Rule},
        dashboard::{Mode, Reply, Request, Source},
        dashboard_data::DashboardData,
    };
    let run = Run::new();
    run.open()
        .activate_catalog(&Catalog {
            version: "demo-rate".into(),
            entries: vec![CatalogEntry {
                source: "kimi".into(),
                layer: Layer::Builtin,
                model: "synthetic-loop".into(),
                rule: Rule::Rates(["2", "0.2", "2.5", "10"].map(String::from)),
            }],
            ..Default::default()
        })
        .unwrap();
    let prefix = [line(1), line(2)].concat();
    let hint = line(3).replace("\"output\":18", "\"output\":999");
    let (head, tail) = hint.split_at(hint.len() - 2);
    run.append(&prefix);
    run.append(head);
    let first = sync_once(
        &run.open(),
        &mut [SelectedFile::kimi_nested(
            run.input("live"),
            profile(),
            |at| {
                assert_eq!(
                    at,
                    line(1).len() as u64,
                    "no evidence for half-lines or step.begin"
                );
                Some(Evidence::Independent(step()))
            },
        )],
    );
    assert_eq!(first.kimi.status(), Status::Incomplete);
    assert_eq!(first.kimi.files[0].through, Some(prefix.len() as u64));
    let key = step().key(SESSION);
    let old = run.open().get("kimi", &key).unwrap().unwrap();
    assert!(old.raw_model.is_none());
    run.append(tail);
    let next = sync_once(
        &run.open(),
        &mut [SelectedFile::kimi_nested(
            run.input("live"),
            profile(),
            |at| {
                assert_eq!(at, prefix.len() as u64);
                Some(Evidence::ModelFor(step()))
            },
        )],
    );
    assert_eq!(
        next.kimi.effects(),
        Effects {
            corrected: 1,
            ..Default::default()
        }
    );
    let db = run.open();
    let corrected = db.get("kimi", &key).unwrap().unwrap();
    assert_eq!(corrected.first_ingest_seq, old.first_ingest_seq);
    assert_eq!(corrected.tokens, old.tokens);
    assert_eq!(corrected.occurred_at_ms, old.occurred_at_ms);
    assert_eq!(corrected.raw_model.as_deref(), Some("synthetic-loop"));
    assert!(
        corrected.charge.is_none(),
        "a rate cannot supply an unknown cache-write bucket"
    );
    let revision = db.historical_revision().unwrap();
    assert_eq!(revision, 1);
    drop(db);
    let replay = sync_once(
        &run.open(),
        &mut [SelectedFile::kimi_nested(
            run.input("rescan"),
            profile(),
            |at| {
                Some(if at == prefix.len() as u64 {
                    Evidence::ModelFor(step())
                } else {
                    Evidence::Independent(step())
                })
            },
        )],
    );
    assert_eq!(replay.kimi.confirmed_lines(), 3);
    assert_eq!(replay.kimi.effects(), Effects::default());
    assert_eq!(run.open().historical_revision().unwrap(), revision);
    assert_eq!(run.open().get("kimi", &key).unwrap(), Some(corrected));
    let data = DashboardData::new(run.0.join("usage.sqlite3"));
    let Reply::Ready { data: page, .. } = data
        .read(&Request {
            mode: Mode::Local,
            source: Source::Kimi,
            page: 1,
            snapshot: None,
        })
        .unwrap()
    else {
        panic!("missing history")
    };
    assert_eq!(page.summary.records, 1);
    assert_eq!(page.summary.known_tokens, "66");
    assert_eq!(page.summary.incomplete_token_records, 1);
    assert_eq!(page.summary.known_cost_usd, None);
    assert_eq!(page.rows[0].cache_write, None);
    assert_eq!(page.rows[0].output.as_deref(), Some("18"));
    assert_eq!(page.rows[0].raw_model.as_deref(), Some("synthetic-loop"));
}

#[test]
fn wrong_or_malformed_model_evidence_does_not_acknowledge_any_part_of_the_batch() {
    use agent_usage_monitor::sync::{Failure, Outcome};
    for hint in [
        line(3).replace("demo-worker", "unrelated"),
        line(3).replace("\"model\":", "\"turnId\":\"another\",\"model\":"),
        line(3).replace("\"model\":", "\"messageId\":\"another\",\"model\":"),
        line(3).replace("synthetic-loop", "/private/not-a-model"),
        line(3).replace("\"usage\":{", "\"usage\":17,\"other\":{"),
        line(3).replace(
            "\"model\":",
            "\"event\":{\"type\":\"step.end\",\"usage\":{\"output\":2}},\"model\":",
        ),
    ] {
        let run = Run::new();
        run.append(line(2));
        run.append(&hint);
        let report = sync_once(
            &run.open(),
            &mut [SelectedFile::kimi_nested(
                run.input("mismatch"),
                profile(),
                |at| {
                    Some(if at == 0 {
                        Evidence::Independent(step())
                    } else {
                        Evidence::ModelFor(step())
                    })
                },
            )],
        );
        assert_eq!(
            report.kimi.files[0].outcome,
            Outcome::Failed(Failure::RecordRejected {
                offset: line(2).len() as u64
            })
        );
        assert_eq!(report.kimi.last_success_ms, None);
        assert_eq!(run.open().cursor("kimi", "mismatch").unwrap(), 0);
        assert!(
            run.open()
                .get("kimi", &step().key(SESSION))
                .unwrap()
                .is_none()
        );
        assert!(!format!("{report:?}").contains("private"));
    }
}

#[test]
fn a_model_hint_that_arrives_first_can_only_attach_to_its_exact_step() {
    let run = Run::new();
    run.append(line(3));
    let hint = sync_once(
        &run.open(),
        &mut [SelectedFile::kimi_nested(
            run.input("live"),
            profile(),
            |_| Some(Evidence::ModelFor(step())),
        )],
    );
    assert_eq!(hint.kimi.effects(), Effects::default());
    assert!(
        run.open()
            .events_between(i64::MIN, i64::MAX)
            .unwrap()
            .is_empty()
    );
    let other = Step {
        uuid: "another-uuid".into(),
        ..step()
    };
    let separate = line(2).replace("end-demo", "another-uuid");
    run.append(&separate);
    run.append(line(2));
    let second = sync_once(
        &run.open(),
        &mut [SelectedFile::kimi_nested(
            run.input("live"),
            profile(),
            |at| {
                Some(Evidence::Independent(if at == line(3).len() as u64 {
                    other.clone()
                } else {
                    step()
                }))
            },
        )],
    );
    assert_eq!(
        second.kimi.effects(),
        Effects {
            inserted: 2,
            ..Default::default()
        }
    );
    let db = run.open();
    let a = db.get("kimi", &step().key(SESSION)).unwrap().unwrap();
    let b = db.get("kimi", &other.key(SESSION)).unwrap().unwrap();
    assert_eq!(a.tokens, b.tokens);
    assert_eq!(a.occurred_at_ms, b.occurred_at_ms);
    assert_eq!(a.raw_model.as_deref(), Some("synthetic-loop"));
    assert_eq!(b.raw_model, None);
}

#[test]
fn no_pairing_by_adjacency_and_a_rejected_batch_is_retryable_from_its_original_cursor() {
    use agent_usage_monitor::sync::{Failure, Outcome};
    let run = Run::new();
    run.append(WIRE);
    let alias_at = (line(1).len() + line(2).len()) as u64;
    let attempt = |proof: fn() -> Option<Evidence>| {
        sync_once(
            &run.open(),
            &mut [SelectedFile::kimi_nested(
                run.input("proof"),
                profile(),
                |at| {
                    if at == alias_at {
                        proof()
                    } else {
                        Some(Evidence::Independent(step()))
                    }
                },
            )],
        )
    };
    for report in [
        attempt(|| None),
        attempt(|| Some(Evidence::Independent(step()))),
    ] {
        assert_eq!(
            report.kimi.files[0].outcome,
            Outcome::Failed(Failure::RecordRejected { offset: alias_at })
        );
        assert_eq!(report.kimi.confirmed_bytes(), 0);
        assert_eq!(report.kimi.effects(), Effects::default());
        assert!(
            run.open()
                .events_between(i64::MIN, i64::MAX)
                .unwrap()
                .is_empty()
        );
    }
    let good = attempt(|| Some(Evidence::ModelFor(step())));
    assert_eq!(
        good.kimi.effects(),
        Effects {
            inserted: 1,
            ..Default::default()
        }
    );
    assert_eq!(good.kimi.confirmed_lines(), 3);
    let empty = attempt(|| panic!("do not request proof for old lines"));
    assert_eq!(empty.kimi.confirmed_lines(), 0);
    let row = run
        .open()
        .get("kimi", &step().key(SESSION))
        .unwrap()
        .unwrap();
    assert_eq!(row.raw_model.as_deref(), Some("synthetic-loop"));
    assert_eq!(row.tokens.output, Some(18));
}

#[test]
fn malformed_tokens_and_unproven_identity_stop_at_the_last_committed_prefix() {
    use agent_usage_monitor::sync::{Failure, Outcome};
    for bad in [
        line(2).replace("message-demo", "wrong-message"),
        line(2).replace("turn-demo", "wrong-turn"),
        line(2).replace("end-demo", "wrong-uuid"),
        line(2).replace("demo-worker", "wrong-agent"),
        line(2).replace("\"output\":18", "\"output\":-1"),
        line(2).replace("\"output\":18", "\"output\":18,\"output\":22"),
        line(2).replace("\"output\":18", "\"output\":18446744073709551615"),
        line(2).replace("step.end", "another.meter"),
        line(2).replace(
            "\"inputOther\":36,\"inputCacheRead\":12,\"output\":18",
            "\"unverified\":5",
        ),
    ] {
        let run = Run::new();
        run.append(line(1));
        let mut input = [SelectedFile::kimi_nested(
            run.input("checked"),
            profile(),
            |_| Some(Evidence::Independent(step())),
        )];
        let prefix = sync_once(&run.open(), &mut input);
        assert_eq!(prefix.kimi.confirmed_lines(), 1);
        run.append(&bad);
        let failed = sync_once(&run.open(), &mut input);
        assert_eq!(
            failed.kimi.files[0].outcome,
            Outcome::Failed(Failure::RecordRejected {
                offset: line(1).len() as u64
            })
        );
        assert_eq!(failed.kimi.last_success_ms, prefix.kimi.last_success_ms);
        assert_eq!(
            run.open().cursor("kimi", "checked").unwrap(),
            line(1).len() as u64
        );
        assert!(
            run.open()
                .events_between(i64::MIN, i64::MAX)
                .unwrap()
                .is_empty()
        );
    }
}

#[test]
fn inline_terminal_model_requires_explicit_evidence_and_no_indirect_pairing() {
    for attested in [false, true] {
        let run = Run::new();
        run.append(&line(2).replace("\"usage\":", "\"model\":\"synthetic-direct\",\"usage\":"));
        let db = run.open();
        let profile = Profile {
            input_other_is_new: false,
            stream_is_generation: false,
            ..profile()
        };
        let selection = SelectedFile::kimi_nested(run.input("one"), profile, move |_| {
            Some(if attested {
                Evidence::IndependentWithModel(step())
            } else {
                Evidence::Independent(step())
            })
        });
        let report = sync_once(&db, &mut [selection]);
        assert_eq!(report.kimi.effects().inserted, 1);
        let booked = db.get("kimi", &step().key(SESSION)).unwrap().unwrap();
        assert_eq!(
            booked.raw_model.as_deref(),
            attested.then_some("synthetic-direct")
        );
        assert_eq!(booked.tokens.new_input, None);
        assert_eq!(booked.tokens.cache_write, None);
    }
}
