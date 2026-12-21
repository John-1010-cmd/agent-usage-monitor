#![cfg(any(target_os = "linux", target_os = "macos"))]

use agent_usage_monitor::{
    antigravity::Binding,
    discovery::{
        AntigravityRoots, Area, Candidate, Directory, Discovery, Evidence, FileChange, HistoryRead,
        discover_antigravity, discover_antigravity_bounded,
    },
    ledger::Ledger,
    sync::{Failure, Outcome, Source, Status},
};
use std::{
    fs::{self, DirBuilder},
    io::ErrorKind,
    ops::ControlFlow::Continue,
    os::unix::fs::{DirBuilderExt, symlink},
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
};

const APP: Source = Source::AntigravityApp;
const IDE: Source = Source::AntigravityIde;
const LOG: &str = "brain/session-a/.system_generated/logs/transcript.jsonl";

struct Run(PathBuf);

impl Run {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        loop {
            let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
                "ag-discovery-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match DirBuilder::new().mode(0o700).create(&path) {
                Ok(()) => return Self(path),
                Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("create isolated discovery fixture: {e}"),
            }
        }
    }

    fn put(&self, root: &str, path: &str, text: &str) -> PathBuf {
        let file = self.0.join(root).join(path);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, text).unwrap();
        file
    }

    fn both(&self) -> Discovery {
        discover_antigravity(AntigravityRoots {
            app: Some(&self.0.join("app")),
            ide: Some(&self.0.join("ide")),
        })
    }
}

impl Drop for Run {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn row(source: &str, response: &str) -> String {
    let value = serde_json::json!({
        "type":"aum.antigravity.response.v1",
        "source":source, "conversationId":"session-a", "responseId":response,
        "timestamp":"2026-12-18T12:00:00Z", "modelName":"gemini-example",
        "usage":{"newInput":12,"cacheRead":3,"cacheWrite":0,"totalInput":15,"output":7}
    });
    format!("{value}\n")
}

fn proof(_: &Candidate) -> Option<Evidence<'static>> {
    Some(Evidence::Antigravity(Box::new(|offset| {
        Some(Binding {
            conversation_id: "session-a".into(),
            response_id: if offset == 0 {
                "response-a"
            } else {
                "response-b"
            }
            .into(),
        })
    })))
}

#[test]
fn enumeration_is_metadata_only_and_scoped_to_one_exact_transcript_layout() {
    let run = Run::new();
    run.put("app", LOG, "unparsed");
    run.put("ide", LOG, "unparsed-ide");
    for other in [
        "brain/.hidden/.system_generated/logs/transcript.jsonl",
        "brain/credentials/.system_generated/logs/transcript.jsonl",
        "brain/id/.system_generated/logs/transcript.jsonl.bak",
        "brain/id/.system_generated/logs/extra/transcript.jsonl",
        "brain/id/.system_generated/transcript.jsonl",
        "brain/id/.system_generated/logs/messages.jsonl",
        "brain/id/system_generated/logs/transcript.jsonl",
        "brain/id/transcript.jsonl",
        "credentials/session-a/.system_generated/logs/transcript.jsonl",
    ] {
        run.put("app", other, "ignored");
    }
    let app = run.0.join("app");
    let found = discover_antigravity(AntigravityRoots {
        app: Some(&app),
        ide: None,
    });
    assert_eq!(found.status(IDE), Status::NotSelected);
    assert_eq!(found.status(APP), Status::ReadThrough);
    assert_eq!(found.status(Source::Codex), Status::NotSelected);
    assert_eq!(found.files().len(), 1);
    assert_eq!(found.files()[0].horizon(), 8);
    assert_eq!(found.files()[0].area(), Area::AntigravityApp);
    let both = run.both();
    assert_eq!(both.files().len(), 2);
    assert_eq!(both.files()[1].area(), Area::AntigravityIde);
    assert_ne!(both.files()[0].stream(), both.files()[1].stream());
    for secret in [
        "session-a",
        "transcript.jsonl",
        "ag-discovery-",
        both.files()[0].stream(),
    ] {
        assert!(!format!("{both:?}").contains(secret));
    }
    assert!(!run.0.join("usage.sqlite3").exists());
}

#[test]
fn reject_ambiguous_client_roots_links_and_directory_escape_without_guessing_other_homes() {
    let run = Run::new();
    let path = run.put("app", LOG, "synthetic");
    let app = run.0.join("app");
    let alias = discover_antigravity(AntigravityRoots {
        app: Some(&app),
        ide: Some(&app),
    });
    assert!(alias.files().is_empty());
    assert_eq!(alias.import_groups(1).err(), Some(Failure::DuplicateStream));
    symlink(&app, run.0.join("linked")).unwrap();
    for invalid in [
        run.0.join("linked"),
        run.0.join("app/../app"),
        PathBuf::from("relative"),
        run.0.join("antigravity-cli"),
        run.0.join("antigravity-ide"),
    ] {
        let found = discover_antigravity(AntigravityRoots {
            app: Some(&invalid),
            ide: None,
        });
        assert_eq!(
            found.antigravity_app,
            Directory::Unavailable(Failure::InvalidSelection)
        );
        assert!(found.files().is_empty());
    }
    fs::hard_link(&path, run.0.join("second")).unwrap();
    let hidden = run.both();
    assert_eq!(hidden.status(APP), Status::Incomplete);
    assert_eq!(hidden.status(IDE), Status::Failed);
    assert!(hidden.files().is_empty());
    fs::create_dir_all(run.0.join("ide/brain/session-a")).unwrap();
    symlink(
        app.join("brain/session-a/.system_generated"),
        run.0.join("ide/brain/session-a/.system_generated"),
    )
    .unwrap();
    let linked = run.both();
    assert_eq!(linked.status(IDE), Status::Incomplete);
    assert!(linked.files().is_empty());
    assert!(linked.import_groups(1).is_err());
}

#[test]
fn direct_selection_rejects_cli_and_opposite_roots_before_decoding() {
    use agent_usage_monitor::{
        antigravity::{Input, sync_file},
        sync::{SelectedFile, sync_once},
    };

    let run = Run::new();
    let db = Ledger::open(":memory:").unwrap();
    for (source, label, home) in [
        (APP, "antigravity_app", "antigravity-cli"),
        (IDE, "antigravity_ide", "Antigravity-CLI"),
        (APP, "antigravity_app", "antigravity-ide"),
        (IDE, "antigravity_ide", "antigravity"),
    ] {
        let path = run.put(home, LOG, &row(label, "response-a"));
        let root = run.0.join(home);
        let input = Input {
            source,
            root: &root,
            relative_jsonl: Path::new(LOG),
            stream: "wrong-client",
        };
        assert!(sync_file(&db, input, |_| panic!("wrong client decoded")).is_err());
        let file = SelectedFile::antigravity(
            Input {
                root: &run.0,
                relative_jsonl: path.strip_prefix(&run.0).unwrap(),
                ..input
            },
            |_| panic!("wrong client decoded"),
        );
        let result = sync_once(&db, &mut [file]);
        let report = if source == APP {
            result.antigravity_app
        } else {
            result.antigravity_ide
        };
        assert_eq!(
            report.files[0].outcome,
            Outcome::Failed(Failure::InvalidSelection)
        );
        assert_eq!(db.cursor(label, "wrong-client").unwrap(), 0);
        assert_eq!(db.source_revision(label).unwrap(), 0);
        assert_eq!(db.last_sync_success_ms(source).unwrap(), None);
    }
}

#[test]
fn entry_budget_discards_only_the_overflowing_client_and_partial_results_cannot_commit() {
    let run = Run::new();
    let raw = row("antigravity_ide", "response-a");
    run.put("ide", LOG, &raw);
    run.put("app", LOG, "ignored");
    run.put("app", "brain/.ignored", "");
    let found = discover_antigravity_bounded(
        AntigravityRoots {
            app: Some(&run.0.join("app")),
            ide: Some(&run.0.join("ide")),
        },
        4,
    );
    assert_eq!(
        found.antigravity_app,
        Directory::Unavailable(Failure::PreviewLimit)
    );
    assert_eq!(found.status(IDE), Status::ReadThrough);
    assert_eq!(found.files().len(), 1);
    assert_eq!(found.import_groups(1).err(), Some(Failure::PreviewLimit));
    let db = Ledger::open(":memory:").unwrap();
    let result = found.preview(&db, proof, |_, _| Continue(())).unwrap();
    assert_eq!(result.scan.antigravity_ide.added.known_tokens, Some(22));
    assert!(result.needs_review(APP));
    assert_eq!(db.source_revision("antigravity_ide").unwrap(), 0);
}

#[test]
fn discovered_transcripts_bind_to_their_client_and_conversation_before_booking() {
    let run = Run::new();
    let ide = row("antigravity_ide", "response-a");
    run.put("app", LOG, &ide);
    run.put("ide", &LOG.replace("session-a", "session-wrong"), &ide);
    let db = Ledger::open(":memory:").unwrap();
    let found = run.both();
    let absent = found.preview(&db, |_| None, |_, _| Continue(())).unwrap();
    for source in [&absent.scan.antigravity_app, &absent.scan.antigravity_ide] {
        assert_eq!(
            source.files[0].outcome,
            Outcome::Failed(Failure::Unsupported)
        );
    }
    let blocked = found.preview(&db, proof, |_, _| Continue(())).unwrap();
    assert!(blocked.needs_review(APP));
    assert!(blocked.needs_review(IDE));
    assert_eq!(blocked.scan.antigravity_app.added.records, 0);
    assert_eq!(blocked.scan.antigravity_ide.added.records, 0);
    assert!(
        found.import_groups(2).unwrap()[0]
            .plan(&db, proof, |_, _| Continue(()))
            .is_err()
    );
}

#[test]
fn groups_freeze_each_horizon_and_reconcile_only_the_client_that_changed() {
    let run = Run::new();
    let first = row("antigravity_app", "response-a");
    run.put("app", LOG, &first);
    run.put("ide", LOG, &row("antigravity_ide", "response-a"));
    let db = Ledger::open(":memory:").unwrap();
    let initial = run.both();
    let groups = initial.import_groups(1).unwrap();
    assert_eq!(groups.len(), 2);
    run.put(
        "app",
        LOG,
        &format!("{first}{}", row("antigravity_app", "response-b")),
    );
    for group in groups {
        let plan = group.plan(&db, proof, |_, _| Continue(())).unwrap();
        assert_eq!(plan.changes().len(), 1);
        plan.confirm().unwrap();
    }
    let later = run.both();
    let report = later.preview(&db, proof, |_, _| Continue(())).unwrap();
    assert_eq!(report.scan.antigravity_app.added.known_tokens, Some(22));
    assert_eq!(report.scan.antigravity_ide.added.records, 0);
    let app = report.reconcile(APP, Some(&initial));
    assert_eq!(app.files[0].change, FileChange::Same { previous: 0 });
    assert_eq!(
        app.files[0].read,
        HistoryRead::Resumed {
            from: first.len() as u64
        }
    );
    let ide = report.reconcile(IDE, Some(&initial));
    assert_eq!(ide.files[0].change, FileChange::Same { previous: 1 });
    assert!(matches!(ide.files[0].read, HistoryRead::CaughtUp { .. }));
    assert_eq!(ide.missing, Some(vec![]));
}
