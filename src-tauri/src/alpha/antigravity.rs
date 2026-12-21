//! Optional, isolated macOS debug fixtures. Never resolves an OS user home,
//! enumerates a client tree or uses transcript values as identity evidence.

use crate::{
    antigravity::{Binding, Input},
    collector::status::problem,
    kimi::{
        SyncError,
        wire_file::{self, Selection, unix},
    },
    ledger::Ledger,
    monitor::{Phase, Problem, SourceProgress, Tool},
    sync::{
        Control, Failure, Outcome, SelectedFile, Source, SourceReport, Status, reason,
        sync_once_with_clock,
    },
};
use std::{
    cell::RefCell,
    io::{self, BufRead, BufReader, Read},
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, UNIX_EPOCH},
};

const APP: &str = "antigravity/brain/demo-session/.system_generated/logs/transcript.jsonl";
const IDE: &str = "antigravity-ide/brain/demo-session/.system_generated/logs/transcript.jsonl";

struct Fixture {
    stream: String,
    length: u64,
    second_offset: u64,
}

// Freeze the selected generation and at most two line boundaries. A third
// record must never acquire a proof, even after a restart. Payloads and IDs
// are decoded only by the adapter and verified against the fixed bindings.
fn freeze(root: &Path, relative: &Path) -> Result<Fixture, Failure> {
    let failed = |e: io::Error| reason(SyncError::Input(e));
    let file = unix::open_file(root, relative, Selection::Jsonl).map_err(failed)?;
    let meta = file.metadata().map_err(failed)?;
    let length = meta.len();
    if length > 2 * (wire_file::MAX_LINE_BYTES as u64 + 2) {
        return Err(Failure::PreviewLimit);
    }
    let mut reader = BufReader::new(file.take(length));
    let second_offset = reader.skip_until(b'\n').map_err(failed)? as u64;
    let end = second_offset + reader.skip_until(b'\n').map_err(failed)? as u64;
    if end != length {
        return Err(Failure::InvalidData);
    }
    Ok(Fixture {
        stream: unix::generation_key(&meta),
        length,
        second_offset,
    })
}

fn summarize(
    mut state: SourceProgress,
    result: SourceReport,
    cancel: &AtomicBool,
) -> (SourceProgress, bool) {
    let effects = result.effects();
    let changed = effects.inserted + effects.corrected + effects.removed > 0;
    state.files = 1;
    state.last_success_ms = result.last_success_ms;
    state.lines = result.confirmed_lines().to_string();
    state.problem = match result.files[0].outcome {
        Outcome::Failed(Failure::Cancelled) => None,
        Outcome::Failed(failure) => Some(problem(failure)),
        Outcome::AwaitingLine => Some(Problem::PartialLine),
        Outcome::Appended => Some(Problem::Changed),
        Outcome::ReadThrough => {
            state.finished = 1;
            None
        }
    };
    if let Some(err) = result.completion_failure {
        state.problem = Some(problem(err));
    }
    state.phase = if cancel.load(Ordering::Acquire) {
        Phase::Cancelled
    } else if result.status() == Status::Failed {
        Phase::Failed
    } else if state.problem.is_some() {
        Phase::Partial
    } else {
        Phase::Following
    };
    (state, changed)
}

pub(super) fn poll(
    root: &Path,
    db: &Ledger,
    now_ms: i64,
    cancel: &AtomicBool,
) -> (Vec<SourceProgress>, bool) {
    let mut states = Vec::with_capacity(2);
    let mut changed = false;
    for (source, tool, name) in [
        (Source::AntigravityApp, Tool::AntigravityApp, APP),
        (Source::AntigravityIde, Tool::AntigravityIde, IDE),
    ] {
        let mut state = SourceProgress::idle(tool);
        let relative = Path::new(name);
        let frozen = if cancel.load(Ordering::Acquire) {
            Err(Failure::Cancelled)
        } else if now_ms < 0 {
            Err(Failure::InvalidClock)
        } else {
            freeze(root, relative)
        };
        let f = match frozen {
            Ok(fixture) => fixture,
            Err(error) => {
                if error == Failure::Cancelled {
                    state.phase = Phase::Cancelled;
                } else {
                    state.phase = Phase::Failed;
                    state.problem = Some(problem(error));
                }
                match db.last_sync_success_ms(source) {
                    Ok(time) => state.last_success_ms = time,
                    Err(_) => state.problem = Some(Problem::Storage),
                }
                states.push(state);
                continue;
            }
        };
        let progress = RefCell::new(|_: Source, _: u64, _: u64, _: bool| {});
        let input = Input {
            source,
            root,
            relative_jsonl: relative,
            stream: &f.stream,
        };
        let mut selected = SelectedFile::antigravity(input, |offset| {
            let id = if offset == 0 {
                "demo-first"
            } else if offset == f.second_offset {
                "demo-second"
            } else {
                return None;
            };
            Some(Binding {
                conversation_id: "demo-session".into(),
                response_id: id.into(),
            })
        })
        .discovered(f.length);
        selected.control = Some(Control {
            allow_success: true,
            cancel,
            progress: &progress,
        });
        let result = sync_once_with_clock(db, &mut [selected], || {
            UNIX_EPOCH + Duration::from_millis(now_ms as u64)
        });
        let report = if source == Source::AntigravityApp {
            result.antigravity_app
        } else {
            result.antigravity_ide
        };
        let (complete, material) = summarize(state, report, cancel);
        changed |= material;
        states.push(complete);
    }
    (states, changed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs::{self, DirBuilder},
        os::unix::fs::DirBuilderExt,
        time::SystemTime,
    };

    fn line(source: &str, response: &str) -> String {
        serde_json::json!({
            "source":source, "type":"aum.antigravity.response.v1", "responseId":response,
            "conversationId":"demo-session", "usage":{"output":20}
        })
        .to_string()
            + "\n"
    }

    #[test]
    fn fixed_synthetic_polls_isolate_failures_resume_and_publish_only_material_changes() {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .join(".work")
            .join(format!("alpha-ag-{}-{nonce}", std::process::id()));
        DirBuilder::new().mode(0o700).create(&root).unwrap();
        let app = root.join(APP);
        let ide = root.join(IDE);
        fs::create_dir_all(app.parent().unwrap()).unwrap();
        fs::create_dir_all(ide.parent().unwrap()).unwrap();
        let first = line("antigravity_app", "demo-first");
        fs::write(&app, &first).unwrap();
        fs::write(&ide, line("antigravity_ide", "unexpected")).unwrap();
        let db = Ledger::open(":memory:").unwrap();
        let stop = AtomicBool::new(true);
        let (cancelled, changed) = poll(&root, &db, 1, &stop);
        assert!(!changed);
        assert!(
            cancelled
                .iter()
                .all(|p| p.phase == Phase::Cancelled && p.last_success_ms.is_none())
        );
        stop.store(false, Ordering::Release);
        let (initial, changed) = poll(&root, &db, 2, &stop);
        assert!(changed);
        assert_eq!(initial[0].last_success_ms, Some(2));
        assert_eq!(initial[1].last_success_ms, None);
        assert_eq!(initial[1].problem, Some(Problem::Unsupported));
        assert!(!poll(&root, &db, 3, &stop).1);
        let second = line("antigravity_app", "demo-second");
        fs::write(&app, format!("{first}{second}")).unwrap();
        fs::write(&ide, line("antigravity_ide", "demo-first")).unwrap();
        let (updated, changed) = poll(&root, &db, 4, &stop);
        assert!(changed);
        assert!(
            updated
                .iter()
                .all(|p| p.last_success_ms == Some(4) && p.lines == "1")
        );
        fs::write(&app, format!("{first}{second}{second}")).unwrap();
        let (blocked, changed) = poll(&root, &db, 5, &stop);
        assert!(!changed);
        assert_eq!(blocked[0].last_success_ms, Some(4));
        assert_eq!(blocked[0].problem, Some(Problem::Unsupported));
        assert_eq!(blocked[1].last_success_ms, Some(5));
        fs::remove_dir_all(root).unwrap();
    }
}
