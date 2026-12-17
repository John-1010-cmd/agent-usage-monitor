use std::{
    env,
    fs::{self, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    process::ExitCode,
};

use agent_usage_monitor::{
    codex::{Binding, Input, Last},
    kimi,
    ledger::{Batch, Candidate, Ledger},
    pricing::Tokens,
    sync::{Failure, Outcome, SelectedFile, Status, sync_once_with_clock},
};
use serde_json::Value;

const PAIR_FILE: &str = "cases/paired-response.jsonl";
const PAIR_JSONL: &str = include_str!("../tests/fixtures/codex/cases/paired-response.jsonl");
const CODEX_SCENARIO: &str = include_str!("../tests/fixtures/codex/scenario.json");

fn seed() -> Option<()> {
    let scenario = env::var("AUM_SMOKE_SCENARIO");
    let scenario = match scenario.as_deref() {
        Ok(name @ ("rollout" | "nested" | "stored" | "meters")) => name,
        Err(env::VarError::NotPresent) => "stored",
        _ => return None,
    };
    let home = PathBuf::from(env::var_os("HOME")?);
    let temporary = home.parent()?;
    let work = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()?
        .join(".work");
    if home.file_name()? != "home"
        || temporary.parent()? != work.as_path()
        || !temporary.file_name()?.to_str()?.starts_with("smoke-")
    {
        return None;
    }
    for dir in [&work, temporary, home.as_path()] {
        if !fs::symlink_metadata(dir).ok()?.is_dir() {
            return None;
        }
    }

    let rollout_root = temporary.join("codex");
    let nested_root = temporary.join("kimi");
    let mut directory = home;
    for component in [
        "Library",
        "Application Support",
        "io.github.john1010cmd.agentusagemonitor",
    ] {
        directory.push(component);
        fs::create_dir(&directory).ok()?;
    }
    let path = directory.join("usage.sqlite3");
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
        .ok()?;
    match scenario {
        "nested" => seed_nested(&path, &nested_root),
        "rollout" => seed_rollout(&path, &rollout_root),
        "meters" => seed_meters(&path, &rollout_root),
        _ => seed_stored(&Ledger::open(path).ok()?),
    }
}

fn seed_meters(path: &Path, root: &Path) -> Option<()> {
    use agent_usage_monitor::codex::{PayloadEvidence, PayloadField, Total};
    use std::time::{Duration, UNIX_EPOCH};

    if !fs::symlink_metadata(root).ok()?.is_dir() {
        return None;
    }
    let text = include_str!("../tests/fixtures/codex-meters/rollout.jsonl");
    let split = text.split_inclusive('\n').take(3).map(str::len).sum();
    let (early, late) = text.split_at(split);
    let input = Input {
        root,
        relative_jsonl: Path::new("rollout.jsonl"),
        stream: "meters-smoke",
    };
    let mut out = OpenOptions::new()
        .append(true)
        .create_new(true)
        .open(root.join(input.relative_jsonl))
        .ok()?;
    let mut files = [SelectedFile::codex(input, |offset| {
        let number = text[..offset as usize].lines().count() + 1;
        if number == 2 {
            return Some(Binding::Count {
                last: Some(Last::Paired {
                    key: "paired-a".into(),
                    response: "demo-a".into(),
                }),
                total: Some(Total::Checkpoint {
                    key: "checkpoint-a".into(),
                }),
            });
        }
        let (field, response) = match number {
            3 => (PayloadField::TokenUsage, "demo-a"),
            4 => (PayloadField::Usage, "demo-a"),
            5 => (PayloadField::Usage, "demo-b"),
            _ => return None,
        };
        Some(Binding::Payload(PayloadEvidence {
            field,
            thread: "demo-thread".into(),
            response: response.into(),
            turn: Some("demo-turn".into()),
            input_is_total: true,
            timestamp_is_completion: field == PayloadField::Usage,
        }))
    })];
    out.write_all(early.as_bytes()).ok()?;
    let first = sync_once_with_clock(&Ledger::open(path).ok()?, &mut files, || {
        UNIX_EPOCH + Duration::from_millis(1_735_689_610_000)
    })
    .codex;
    if first.status() != Status::ReadThrough || first.effects().inserted != 1 {
        return None;
    }
    out.write_all(late.as_bytes()).ok()?;
    drop(out);
    let db = Ledger::open(path).ok()?;
    let second = sync_once_with_clock(&db, &mut files, || {
        UNIX_EPOCH + Duration::from_millis(1_735_776_723_456)
    })
    .codex;
    let rows = db.events_between(i64::MIN, i64::MAX).ok()?;
    (second.status() == Status::ReadThrough
        && second.effects().inserted == 1
        && second.effects().corrected == 1
        && rows.len() == 2
        && rows.iter().all(|r| {
            r.tokens.total_input == Some(40)
                && r.tokens.cache_read == Some(16)
                && r.tokens.output == Some(10)
        }))
    .then_some(())
}

fn seed_nested(path: &Path, root: &Path) -> Option<()> {
    use kimi::nested::{Evidence, Profile, Step, TimeUnit};
    use std::time::{Duration, UNIX_EPOCH};

    if !fs::symlink_metadata(root).ok()?.is_dir() {
        return None;
    }
    let wire = include_str!("../tests/fixtures/kimi-nested/wire.jsonl");
    let mut lines = wire.split_inclusive('\n');
    let begin = lines.next()?;
    let end = lines.next()?;
    let model = lines.next()?;
    let input = kimi::WireInput {
        sessions_root: root,
        relative_wire: Path::new("wire.jsonl"),
        stream: "nested-smoke",
    };
    let profile = Profile {
        session: "demo-session",
        time: TimeUnit::UnixMilliseconds,
        input_other_is_new: true,
        stream_is_generation: true,
    };
    let step = Step {
        agent: "demo-worker".into(),
        turn_id: "turn-demo".into(),
        message_id: "message-demo".into(),
        uuid: "end-demo".into(),
    };
    let mut file = OpenOptions::new()
        .append(true)
        .create_new(true)
        .open(root.join(input.relative_wire))
        .ok()?;
    let mut selected = [SelectedFile::kimi_nested(input, profile, |at| {
        if at == begin.len() as u64 {
            Some(Evidence::Independent(step.clone()))
        } else if at == (begin.len() + end.len()) as u64 {
            Some(Evidence::ModelFor(step.clone()))
        } else {
            None
        }
    })];
    file.write_all(begin.as_bytes()).ok()?;
    file.write_all(end.as_bytes()).ok()?;
    let first = sync_once_with_clock(&Ledger::open(path).ok()?, &mut selected, || {
        UNIX_EPOCH + Duration::from_millis(1_735_689_610_000)
    });
    if first.kimi.status() != Status::ReadThrough || first.kimi.effects().inserted != 1 {
        return None;
    }
    file.write_all(model.as_bytes()).ok()?;
    drop(file);
    let db = Ledger::open(path).ok()?;
    let second = sync_once_with_clock(&db, &mut selected, || {
        UNIX_EPOCH + Duration::from_millis(1_735_776_723_456)
    });
    let detail = db.kimi_detail(&step.key(profile.session)).ok()??;
    (second.kimi.status() == Status::ReadThrough
        && second.kimi.effects().corrected == 1
        && second.kimi.effects().inserted == 0
        && detail.generation_ms == Some(1500))
    .then_some(())
}

fn seed_stored(ledger: &Ledger) -> Option<()> {
    ledger
        .commit(Batch {
            source: "codex",
            stream: "synthetic-stored-fixture",
            from: 0,
            through: 1,
            events: &[Candidate {
                key: "synthetic-stored-codex-1".to_owned(),
                revision: 1,
                occurred_at_ms: Some(1_735_689_900_000),
                session: Some("synthetic-smoke-stored-session".to_owned()),
                raw_model: Some("stored-codex".to_owned()),
                tokens: Tokens {
                    total_input: Some(31),
                    output: Some(12),
                    ..Tokens::default()
                },
                ..Candidate::default()
            }],
            states: &[],
        })
        .ok()
}

fn fixture_line(at: &Value) -> Option<(usize, &'static str)> {
    if at["file"].as_str()? != PAIR_FILE {
        return None;
    }
    let index = usize::try_from(at["line"].as_u64()?).ok()?.checked_sub(1)?;
    let mut lines = PAIR_JSONL.split_inclusive('\n');
    let offset = lines.by_ref().take(index).map(str::len).sum();
    Some((offset, lines.next()?))
}

fn response_id(line: &str) -> Option<String> {
    let record: Value = serde_json::from_str(line).ok()?;
    Some(record["response"]["id"].as_str()?.to_owned())
}

fn sync_slice(
    db: &Ledger,
    input: Input<'_>,
    bind: impl FnMut(u64) -> Option<Binding>,
    start: usize,
    end: usize,
) -> Option<()> {
    let missing = SelectedFile::kimi(
        kimi::WireInput {
            sessions_root: input.root,
            relative_wire: Path::new("absent/wire.jsonl"),
            stream: "missing-smoke",
        },
        |_, _| None,
    );
    let clock_ms = if start == 0 {
        1_735_689_600_000
    } else {
        1_735_776_723_456
    };
    let report = sync_once_with_clock(db, &mut [missing, SelectedFile::codex(input, bind)], || {
        std::time::UNIX_EPOCH + std::time::Duration::from_millis(clock_ms)
    });
    let file = report.codex.files.first()?;
    (report.kimi.files.first()?.outcome == Outcome::Failed(Failure::NotFound)
        && report.kimi.last_success_ms.is_none()
        && report.codex.status() == Status::ReadThrough
        && report.codex.effects()
            == agent_usage_monitor::ledger::Effects {
                inserted: 1,
                ..Default::default()
            }
        && report.codex.last_success_ms == Some(clock_ms as i64)
        && db
            .last_sync_success_ms(agent_usage_monitor::sync::Source::Codex)
            .ok()?
            == report.codex.last_success_ms
        && file.through == Some(end as u64)
        && file.confirmed_lines == 2
        && file.confirmed_bytes == (end - start) as u64)
        .then_some(())
}

fn seed_rollout(path: &Path, root: &Path) -> Option<()> {
    let scenario: Value = serde_json::from_str(CODEX_SCENARIO).ok()?;
    let case = &scenario["cases"]["pairedResponse"];
    let same = &case["sameCall"];
    let (a_at, a_line) = fixture_line(&same["response"])?;
    let (paired_at, _) = fixture_line(&same["tokenCount"])?;
    let (b_at, b_line) = fixture_line(&case["independentResponse"])?;
    let pair_key = same["tokenCount"]["key"].as_str()?;
    if a_at >= paired_at || paired_at >= b_at || !fs::symlink_metadata(root).ok()?.is_dir() {
        return None;
    }
    let relative_jsonl = Path::new(PAIR_FILE);
    fs::create_dir(root.join(relative_jsonl.parent()?)).ok()?;
    let mut file = OpenOptions::new()
        .append(true)
        .create_new(true)
        .open(root.join(relative_jsonl))
        .ok()?;
    let input = || Input {
        root,
        relative_jsonl,
        stream: "synthetic-rollout-fixture",
    };

    let (prefix, suffix) = PAIR_JSONL.split_at(paired_at);
    file.write_all(prefix.as_bytes()).ok()?;
    let ledger = Ledger::open(path).ok()?;
    sync_slice(
        &ledger,
        input(),
        |offset| (offset == a_at as u64).then_some(Binding::Response),
        0,
        paired_at,
    )?;
    let a_id = response_id(a_line)?;
    let rows = ledger.events_between(i64::MIN, i64::MAX).ok()?;
    if rows.len() != 1 || rows[0].response.as_deref() != Some(a_id.as_str()) {
        return None;
    }
    drop(ledger);

    file.write_all(suffix.as_bytes()).ok()?;
    drop(file);
    let ledger = Ledger::open(path).ok()?;
    sync_slice(
        &ledger,
        input(),
        |offset| {
            if offset == paired_at as u64 {
                Some(Binding::Count {
                    last: Some(Last::Paired {
                        key: pair_key.to_owned(),
                        response: a_id.clone(),
                    }),
                    total: None,
                })
            } else {
                (offset == b_at as u64).then_some(Binding::Response)
            }
        },
        paired_at,
        PAIR_JSONL.len(),
    )?;

    let b_id = response_id(b_line)?;
    let rows = ledger.events_between(i64::MIN, i64::MAX).ok()?;
    // Total input is not displayed separately in the dashboard's four buckets.
    (rows.len() == 2
        && a_id != b_id
        && [a_id.as_str(), b_id.as_str()].into_iter().all(|id| {
            rows.iter().any(|row| {
                row.source == "codex"
                    && row.response.as_deref() == Some(id)
                    && row.tokens.total_input == Some(34)
            })
        }))
    .then_some(())
}

fn main() -> ExitCode {
    if seed().is_some() {
        ExitCode::SUCCESS
    } else {
        eprintln!("Unable to create a fresh isolated dashboard smoke ledger.");
        ExitCode::FAILURE
    }
}
