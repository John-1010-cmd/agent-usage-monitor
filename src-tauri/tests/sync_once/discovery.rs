#![cfg(any(target_os = "macos", target_os = "linux"))]

#[path = "rounds.rs"]
mod rounds;

use super::*;
use agent_usage_monitor::{
    discovery::{Area, Directory, Roots, discover},
    sync::Source,
};

const MAIN: &str = "kimi/sessions/wm_private/session_demo/agents/main/wire.jsonl";
const WORKER: &str = "kimi/sessions/wm_private/session_demo/agents/worker/wire.jsonl";

#[test]
fn kimi_only_enumerates_agent_wires_under_the_explicit_home() {
    let run = Run::new();
    let home = run.0.join("kimi");
    run.put(WORKER, "not decoded at discovery\n");
    run.put(MAIN, row(WIRE, 2));
    for other in [
        "kimi/credentials/wm_private/session_demo/agents/main/wire.jsonl",
        "kimi/sessions/credentials/session_demo/agents/main/wire.jsonl",
        "kimi/sessions/wm_private/session_demo/agents/main/context.jsonl",
        "kimi/sessions/wm_private/session_demo/agents/main/nested/wire.jsonl",
        "kimi/sessions/wm_private/session_demo/agents/.hidden/wire.jsonl",
        "kimi/sessions/wm_private/session_demo/wire.jsonl",
        "kimi/sessions/wm_private/session_demo/agents/main/wire.jsonl.bak",
        "other/sessions/wm_private/session_demo/agents/main/wire.jsonl",
    ] {
        run.put(other, row(WIRE, 2));
    }
    let found = discover(Roots {
        kimi: Some(&home),
        codex: None,
    });
    assert_eq!(
        found.kimi,
        Directory::Read {
            candidates: 2,
            issues: vec![]
        }
    );
    assert_eq!(found.sessions, Directory::NotSelected);
    assert_eq!(found.archived_sessions, Directory::NotSelected);
    assert_eq!(found.status(Source::Kimi), Status::ReadThrough);
    assert_eq!(found.status(Source::Codex), Status::NotSelected);
    assert_eq!(found.files().len(), 2);
    assert_eq!(found.files()[0].area(), Area::Kimi);
    assert_eq!(found.files()[0].horizon(), row(WIRE, 2).len() as u64);
    assert_ne!(found.files()[0].stream(), found.files()[1].stream());
    for private in [
        "wm_private",
        "session_demo",
        "wire.jsonl",
        "worker",
        found.files()[0].stream(),
    ] {
        assert!(!format!("{found:?}").contains(private));
    }
    assert!(!run.0.join("usage.sqlite3").exists());
}

const LIVE: &str = "codex/sessions/2000/01/02/rollout-live.jsonl";
const ARCHIVE: &str = "codex/archived_sessions/rollout-live.jsonl";

#[test]
fn codex_separates_missing_optional_archive_from_a_missing_primary_and_filters_by_layout() {
    let run = Run::new();
    let home = run.0.join("codex");
    let list = || {
        discover(Roots {
            kimi: None,
            codex: Some(&home),
        })
    };
    let absent = list();
    assert_eq!(absent.sessions, Directory::Unavailable(Failure::NotFound));
    assert_eq!(absent.status(Source::Codex), Status::Failed);
    assert!(!home.exists());
    run.put(LIVE, &codex_pair());
    for other in [
        "codex/sessions/rollout-flat.jsonl",
        "codex/sessions/2000/02/31/rollout-not-a-date.jsonl",
        "codex/sessions/2000/1/02/rollout-wrong-depth.jsonl",
        "codex/sessions/2000/01/02/rollout-.jsonl",
        "codex/sessions/2000/01/02/rollout-private.jsonl.bak",
        "codex/sessions/2000/01/02/other.jsonl",
        "codex/auth/2000/01/02/rollout-private.jsonl",
    ] {
        run.put(other, &codex_pair());
    }
    let active = list();
    assert_eq!(
        active.sessions,
        Directory::Read {
            candidates: 1,
            issues: vec![]
        }
    );
    assert_eq!(
        active.archived_sessions,
        Directory::Unavailable(Failure::NotFound)
    );
    assert_eq!(active.status(Source::Codex), Status::ReadThrough);
    assert_eq!(active.files()[0].area(), Area::Sessions);
    run.put(ARCHIVE, &codex_pair());
    run.put(
        "codex/archived_sessions/nested/rollout-ignored.jsonl",
        &codex_pair(),
    );
    let both = list();
    assert_eq!(
        both.archived_sessions,
        Directory::Read {
            candidates: 1,
            issues: vec![]
        }
    );
    assert_eq!(both.files().len(), 2);
    assert_eq!(both.files()[1].area(), Area::Archive);
    assert_eq!(both.files()[0].stream(), active.files()[0].stream());
    assert_ne!(both.files()[0].stream(), both.files()[1].stream());
    fs::rename(home.join("sessions"), home.join("offline")).unwrap();
    let archived = list();
    assert_eq!(archived.status(Source::Codex), Status::Incomplete);
    assert_eq!(archived.files()[0].area(), Area::Archive);
}

use agent_usage_monitor::discovery::{Candidate, Evidence};
use std::ops::ControlFlow::Continue;

fn proof(file: &Candidate) -> Option<Evidence<'static>> {
    Some(match file.area() {
        Area::Kimi => Evidence::Kimi(Box::new(|at, kind| {
            assert_eq!((at, kind), (0, kimi::Kind::StepEnd));
            Some(kimi::Binding::Independent(kimi::Identity {
                key: "step-a".into(),
                session: "synthetic".into(),
                agent: None,
                parent_agent: None,
            }))
        })),
        Area::Sessions | Area::Archive => {
            Evidence::Codex(Box::new(|_| Some(codex::Binding::Response)))
        }
    })
}

#[test]
fn discovered_archives_share_a_preview_and_only_confirmed_offsets_survive_reopen() {
    let run = Run::new();
    let kimi = run.0.join("kimi");
    let codex = run.0.join("codex");
    let list = || {
        discover(Roots {
            kimi: Some(&kimi),
            codex: Some(&codex),
        })
    };
    run.put(MAIN, row(WIRE, 2));
    run.put(LIVE, &codex_pair());
    let initial = list();
    let db = run.ledger();
    let before = initial.preview(&db, proof, |_, _| Continue(())).unwrap();
    assert_eq!(before.status(Source::Codex), Status::ReadThrough);
    assert_eq!(before.scan.codex.added.known_tokens, Some(90));
    assert_eq!(before.scan.kimi.added.known_tokens, Some(120));
    let key = initial.files()[1].stream();
    assert_eq!(db.cursor("codex", key).unwrap(), 0);
    assert_eq!(db.last_sync_success_ms(Source::Codex).unwrap(), None);
    let seed = sync_once(&db, &mut [run.codex(LIVE, key)]);
    assert_eq!(seed.codex.effects(), before.scan.codex.effects());
    drop(db);
    let second = row(ROLLOUT, 3).replace("synthetic-response-c", "distinct-response");
    let both = format!("{}{second}", codex_pair());
    run.put(LIVE, &both);
    run.put(ARCHIVE, &both);
    let found = list();
    assert_eq!(found.files()[1].stream(), key);
    let db = Ledger::open_dashboard_readonly(&run.0.join("usage.sqlite3"))
        .unwrap()
        .unwrap();
    let mut steps = vec![];
    let result = found
        .preview(&db, proof, |index, p| {
            steps.push((index, p.complete_lines));
            Continue(())
        })
        .unwrap();
    assert_eq!(steps, [(0, 1), (1, 1), (2, 3)]);
    assert_eq!(
        result.scan.codex.files[0].progress.unwrap().start,
        codex_pair().len() as u64
    );
    assert_eq!(result.scan.codex.files[1].effects.inserted, 0);
    assert_eq!(result.scan.codex.added.records, 1);
    assert_eq!(result.scan.codex.added.known_tokens, Some(90));
    assert_eq!(result.scan.kimi.added.known_tokens, Some(120));
    assert_eq!(db.cursor("codex", key).unwrap(), codex_pair().len() as u64);
    assert_eq!(
        db.last_sync_success_ms(Source::Codex).unwrap(),
        seed.codex.last_success_ms
    );
    assert!(db.get("codex", "distinct-response").unwrap().is_none());
    assert!(db.get("kimi", "step-a").unwrap().is_none());
}

#[test]
fn a_nested_profile_is_explicit_and_missing_or_wrong_evidence_never_guesses_a_binding() {
    use kimi::nested::{Evidence as StepEvidence, Profile, Step, TimeUnit};
    let run = Run::new();
    let nested = include_str!("../fixtures/preview/wire.jsonl");
    run.put(MAIN, row(nested, 2));
    run.put(WORKER, row(nested, 1));
    run.put(LIVE, &codex_pair());
    let found = discover(Roots {
        kimi: Some(&run.0.join("kimi")),
        codex: Some(&run.0.join("codex")),
    });
    let (terminal, hint) = (found.files()[0].stream(), found.files()[1].stream());
    let profile = Profile {
        session: "demo",
        time: TimeUnit::Unknown,
        input_other_is_new: false,
        stream_is_generation: false,
    };
    let step = || Step {
        agent: "worker".into(),
        turn_id: "turn".into(),
        message_id: "msg".into(),
        uuid: "step-a".into(),
    };
    let db = run.ledger();
    let result = found
        .preview(
            &db,
            |file| {
                if file.stream() == terminal {
                    Some(Evidence::KimiNested(
                        profile,
                        Box::new(|_| Some(StepEvidence::Independent(step()))),
                    ))
                } else if file.stream() == hint {
                    Some(Evidence::KimiNested(
                        profile,
                        Box::new(|_| Some(StepEvidence::ModelFor(step()))),
                    ))
                } else {
                    None
                }
            },
            |_, _| Continue(()),
        )
        .unwrap();
    assert_eq!(result.scan.kimi.added.records, 1);
    assert_eq!(result.scan.kimi.added.known_tokens, Some(27));
    assert_eq!(result.scan.kimi.added.with_model, 1);
    assert_eq!(result.scan.kimi.corrected.records, 0);
    assert_eq!(
        result.scan.codex.files[0].outcome,
        Outcome::Failed(Failure::Unsupported)
    );
    assert_eq!(result.status(Source::Codex), Status::Failed);
    let wrong = found
        .preview(
            &db,
            |_| {
                Some(Evidence::Codex(Box::new(|_| {
                    Some(codex::Binding::Response)
                })))
            },
            |_, _| Continue(()),
        )
        .unwrap();
    assert_eq!(wrong.scan.kimi.coverage().excluded_files, 2);
    assert_eq!(wrong.scan.kimi.added.known_tokens, None);
    assert_eq!(wrong.scan.codex.added.known_tokens, Some(90));
    assert_eq!(db.source_revision("kimi").unwrap(), 0);
}

#[test]
fn discovery_freezes_each_end_and_never_binds_old_evidence_to_a_replacement() {
    use std::io::Write;
    let run = Run::new();
    run.put(MAIN, row(WIRE, 2));
    run.put(LIVE, &codex_pair());
    let list = || {
        discover(Roots {
            kimi: Some(&run.0.join("kimi")),
            codex: Some(&run.0.join("codex")),
        })
    };
    let prior = list();
    let suffix = row(ROLLOUT, 3).replace("synthetic-response-c", "next-response");
    fs::OpenOptions::new()
        .append(true)
        .open(run.0.join(LIVE))
        .unwrap()
        .write_all(suffix.as_bytes())
        .unwrap();
    fs::rename(run.0.join(MAIN), run.0.join("old-wire")).unwrap();
    run.put(MAIN, row(WIRE, 2));
    let db = run.ledger();
    let stale = prior.preview(&db, proof, |_, _| Continue(())).unwrap();
    assert_eq!(
        stale.scan.kimi.files[0].outcome,
        Outcome::Failed(Failure::FileChanged)
    );
    assert_eq!(stale.scan.kimi.added.known_tokens, None);
    assert_eq!(stale.scan.codex.files[0].outcome, Outcome::Appended);
    assert_eq!(stale.scan.codex.added.known_tokens, Some(90));
    assert_eq!(stale.status(Source::Codex), Status::Incomplete);
    let next = list();
    assert_ne!(next.files()[0].stream(), prior.files()[0].stream());
    assert_eq!(next.files()[1].stream(), prior.files()[1].stream());
    let fresh = next.preview(&db, proof, |_, _| Continue(())).unwrap();
    assert_eq!(fresh.scan.kimi.added.known_tokens, Some(120));
    assert_eq!(fresh.scan.codex.added.known_tokens, Some(180));
    assert_eq!(fresh.status(Source::Codex), Status::ReadThrough);
    assert_eq!(db.cursor("codex", next.files()[1].stream()).unwrap(), 0);
}

#[test]
fn links_and_special_files_never_join_the_preview_or_block_a_regular_sibling() {
    use std::{
        ffi::CString,
        os::unix::{ffi::OsStrExt, fs::symlink},
    };
    let run = Run::new();
    run.put(LIVE, &codex_pair());
    run.put(
        "outside/rollout-private.jsonl",
        &codex_pair().replace("synthetic-response-c", "outside"),
    );
    run.put(MAIN, row(WIRE, 2));
    let outside = run.0.join("outside/rollout-private.jsonl");
    let archive = run.0.join("codex/archived_sessions");
    fs::create_dir(&archive).unwrap();
    symlink(&outside, archive.join("rollout-link.jsonl")).unwrap();
    fs::hard_link(&outside, archive.join("rollout-hardlink.jsonl")).unwrap();
    fs::create_dir(archive.join("rollout-directory.jsonl")).unwrap();
    let pipe = CString::new(archive.join("rollout-pipe.jsonl").as_os_str().as_bytes()).unwrap();
    // NUL-terminated private fixture path remains alive through mkfifo.
    assert_eq!(unsafe { libc::mkfifo(pipe.as_ptr(), 0o600) }, 0);
    symlink(
        run.0.join("outside"),
        run.0.join("codex/sessions/2000/01/03"),
    )
    .unwrap();
    symlink(
        run.0.join("kimi/sessions/wm_private"),
        run.0.join("kimi/sessions/wm_link"),
    )
    .unwrap();
    run.put(
        "kimi/sessions/wm_private/session_demo/agents/credentials/wire.jsonl",
        row(WIRE, 2),
    );
    let found = discover(Roots {
        kimi: Some(&run.0.join("kimi")),
        codex: Some(&run.0.join("codex")),
    });
    assert_eq!(
        found.archived_sessions,
        Directory::Read {
            candidates: 0,
            issues: vec![Failure::InvalidSelection; 4]
        }
    );
    assert_eq!(
        found.sessions,
        Directory::Read {
            candidates: 1,
            issues: vec![Failure::InvalidSelection]
        }
    );
    assert_eq!(
        found.kimi,
        Directory::Read {
            candidates: 1,
            issues: vec![Failure::InvalidSelection]
        }
    );
    assert_eq!(found.files().len(), 2);
    let result = found
        .preview(&run.ledger(), proof, |_, _| Continue(()))
        .unwrap();
    assert_eq!(result.status(Source::Kimi), Status::Incomplete);
    assert_eq!(result.status(Source::Codex), Status::Incomplete);
    assert_eq!(result.scan.codex.added.known_tokens, Some(90));
    assert_eq!(result.scan.kimi.added.known_tokens, Some(120));
}

#[test]
fn unreadable_archive_requires_review_but_absent_archive_and_empty_sessions_are_distinct() {
    use std::os::unix::fs::PermissionsExt;
    let run = Run::new();
    let home = run.0.join("codex");
    let list = || {
        discover(Roots {
            kimi: Some(&run.0.join("absent")),
            codex: Some(&home),
        })
    };
    let db = run.ledger();
    fs::create_dir_all(home.join("sessions")).unwrap();
    let empty = list();
    let result = empty.preview(&db, proof, |_, _| Continue(())).unwrap();
    assert_eq!(result.status(Source::Codex), Status::ReadThrough);
    assert_eq!(result.scan.codex.added.known_tokens, None);
    assert_eq!(result.status(Source::Kimi), Status::Failed);
    assert!(result.needs_review(Source::Kimi));
    assert!(!result.needs_review(Source::Codex));
    run.put(LIVE, &codex_pair());
    run.put(ARCHIVE, &codex_pair());
    let archive = home.join("archived_sessions");
    let original = fs::metadata(&archive).unwrap().permissions();
    fs::set_permissions(&archive, fs::Permissions::from_mode(0o000)).unwrap();
    let mut blocked = list();
    fs::set_permissions(&archive, original).unwrap();
    let expected = if matches!(blocked.archived_sessions, Directory::Read { .. }) {
        // Privileged test users may bypass permissions; still exercise an unavailable archive.
        fs::rename(&archive, home.join("shelved")).unwrap();
        fs::write(&archive, b"not a directory").unwrap();
        blocked = list();
        Failure::InvalidSelection
    } else {
        Failure::PermissionDenied
    };
    assert_eq!(blocked.archived_sessions, Directory::Unavailable(expected));
    let result = blocked.preview(&db, proof, |_, _| Continue(())).unwrap();
    assert_eq!(result.status(Source::Codex), Status::Incomplete);
    assert!(result.needs_review(Source::Codex));
    assert_eq!(result.scan.codex.added.known_tokens, Some(90));
    assert_eq!(result.scan.codex.status(), Status::ReadThrough);
    assert_eq!(db.last_sync_success_ms(Source::Codex).unwrap(), None);
}

#[test]
fn a_directory_budget_never_publishes_an_arbitrary_subset_or_starves_other_branches() {
    let run = Run::new();
    run.put(LIVE, &codex_pair());
    for n in 0..6 {
        run.put(
            &format!("codex/archived_sessions/rollout-copy-{n}.jsonl"),
            &codex_pair(),
        );
    }
    run.put(MAIN, row(WIRE, 2));
    let found = agent_usage_monitor::discovery::discover_bounded(
        Roots {
            kimi: Some(&run.0.join("kimi")),
            codex: Some(&run.0.join("codex")),
        },
        5,
    );
    assert_eq!(
        found.archived_sessions,
        Directory::Unavailable(Failure::PreviewLimit)
    );
    assert_eq!(found.files().len(), 2);
    let result = found
        .preview(&run.ledger(), proof, |_, _| Continue(()))
        .unwrap();
    assert_eq!(result.status(Source::Kimi), Status::ReadThrough);
    assert_eq!(result.status(Source::Codex), Status::Incomplete);
    assert_eq!(result.scan.codex.files.len(), 1);
    assert_eq!(result.scan.codex.added.known_tokens, Some(90));
}

#[test]
fn a_replaced_home_ancestor_cannot_be_followed_even_to_the_original_file() {
    use std::os::unix::fs::symlink;
    let run = Run::new();
    run.put(&format!("approved/{LIVE}"), &codex_pair());
    let home = run.0.join("approved/codex");
    let list = || {
        discover(Roots {
            kimi: None,
            codex: Some(&home),
        })
    };
    let initial = list();
    assert_eq!(initial.files().len(), 1);
    fs::rename(run.0.join("approved"), run.0.join("moved")).unwrap();
    symlink(run.0.join("moved"), run.0.join("approved")).unwrap();
    let report = initial
        .preview(
            &run.ledger(),
            |_| {
                Some(Evidence::Codex(Box::new(|_| {
                    panic!("linked file was decoded")
                })))
            },
            |_, _| Continue(()),
        )
        .unwrap();
    assert_eq!(
        report.scan.codex.files[0].outcome,
        Outcome::Failed(Failure::InvalidSelection)
    );
    let now = list();
    assert_eq!(now.status(Source::Codex), Status::Failed);
    assert!(now.files().is_empty());
    assert_eq!(
        now.sessions,
        Directory::Unavailable(Failure::InvalidSelection)
    );
}
