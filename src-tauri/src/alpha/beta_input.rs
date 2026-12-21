//! Debug-only inputs for scripts/alpha_macos.py. A directory selection alone
//! never attests a record. Match the exact file generation, bytes and boundary
//! of one of four fixed, disposable fixtures before supplying its binding.

use super::UNAVAILABLE;
use crate::{
    antigravity,
    beta_ingest::Workflow,
    codex,
    dashboard::ReadError,
    discovery::{AntigravityRoots, Area, Candidate, Evidence, Roots, open_home},
    kimi::{
        self,
        wire_file::unix::{generation_key, open_discovered},
    },
    local_store::Store,
};
use std::{
    io::Read,
    path::{Path, PathBuf},
};

const WIRE: &str = include_str!("../../tests/fixtures/ac1-01/wire.jsonl");
const ROLLOUT: &str = include_str!("../../tests/fixtures/ac1-01/rollout.jsonl");
const APP: &str = include_str!("../../tests/fixtures/antigravity/app.jsonl");
const IDE: &str = include_str!("../../tests/fixtures/antigravity/ide.jsonl");
const APPEND: &str = concat!(
    r#"{"type":"aum.antigravity.response.v1","source":"antigravity_ide","conversationId":"demo-session","responseId":"demo-second","#,
    r#""timestamp":"2025-01-01T00:00:00.300Z","modelName":"gemini-example","usage":{"output":5},"content":"SENTINEL","toolArguments":{"sample":"SENTINEL"}}"#,
    "\n"
);

pub(crate) fn isolated(root: &Path) -> bool {
    let Some(project) = Path::new(env!("CARGO_MANIFEST_DIR")).parent() else {
        return false;
    };
    root.parent() == Some(project.join(".work").as_path())
        && root
            .file_name()
            .and_then(|s| s.to_str())
            .and_then(|s| s.strip_prefix("alpha-"))
            .is_some_and(|id| {
                !id.is_empty()
                    && id
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
            })
}

pub(super) fn prepare(store: &Store, root: &Path) -> Result<Workflow, ReadError> {
    prepare_areas(
        store,
        root,
        &[
            Area::Kimi,
            Area::Sessions,
            Area::AntigravityApp,
            Area::AntigravityIde,
        ],
    )
}

/// A native single-source grant must not even enumerate any other client.
pub(crate) fn single(
    store: &Store,
    root: &Path,
    source: crate::sync::Source,
) -> Result<Workflow, ReadError> {
    use crate::sync::Source;
    let area = match source {
        Source::Kimi => Area::Kimi,
        Source::Codex => Area::Sessions,
        Source::AntigravityApp => Area::AntigravityApp,
        Source::AntigravityIde => Area::AntigravityIde,
        Source::Claude => return Err(UNAVAILABLE),
    };
    prepare_areas(store, root, &[area])
}

fn prepare_areas(store: &Store, root: &Path, areas: &[Area]) -> Result<Workflow, ReadError> {
    if !isolated(root) {
        return Err(UNAVAILABLE);
    }
    let kimi = root.join("kimi");
    let codex = root.join("codex");
    let app = root.join("antigravity");
    let ide = root.join("antigravity-ide");
    let workflow = Workflow::synthetic(
        store,
        Roots {
            kimi: areas.contains(&Area::Kimi).then_some(kimi.as_path()),
            codex: areas.contains(&Area::Sessions).then_some(codex.as_path()),
        },
        AntigravityRoots {
            app: areas
                .contains(&Area::AntigravityApp)
                .then_some(app.as_path()),
            ide: areas
                .contains(&Area::AntigravityIde)
                .then_some(ide.as_path()),
        },
        if areas.len() == 1 { 1 } else { 2 },
    )
    .map_err(|_| UNAVAILABLE)?;
    // The explicit single-source Codex flow may include the exact archived
    // replay fixture, in its own group. No arbitrary second file is accepted.
    let replay = areas == [Area::Sessions]
        && workflow
            .files()
            .iter()
            .map(Candidate::area)
            .eq([Area::Sessions, Area::Archive]);
    if (!replay
        && !workflow
            .files()
            .iter()
            .map(Candidate::area)
            .eq(areas.iter().copied()))
        || workflow.files().iter().any(|f| evidence(root, f).is_none())
    {
        return Err(UNAVAILABLE);
    }
    Ok(workflow)
}

struct Fixture {
    path: PathBuf,
    stream: String,
    expected: String,
}

impl Fixture {
    fn matches(&self) -> Option<()> {
        let parent = open_home(self.path.parent()?).ok()?;
        let mut file = open_discovered(&parent, self.path.file_name()?).ok()?;
        let metadata = file.metadata().ok()?;
        if metadata.len() != self.expected.len() as u64 || generation_key(&metadata) != self.stream
        {
            return None;
        }
        let mut bytes = vec![0; self.expected.len()];
        file.read_exact(&mut bytes).ok()?;
        (bytes == self.expected.as_bytes() && file.metadata().ok()?.len() == metadata.len())
            .then_some(())
    }
}

pub(crate) fn evidence(root: &Path, file: &Candidate) -> Option<Evidence<'static>> {
    if !isolated(root) {
        return None;
    }
    let header = ROLLOUT.split_inclusive('\n').next()?;
    let ide = IDE.split_inclusive('\n').next()?;
    let (name, expected) = match file.area() {
        Area::Kimi => (
            "kimi/sessions/wm_demo/session_A/agents/primary/wire.jsonl",
            WIRE.split_inclusive('\n').nth(1)?.to_owned(),
        ),
        Area::Sessions => (
            "codex/sessions/2025/01/01/rollout-demo.jsonl",
            header.to_owned() + ROLLOUT.split_inclusive('\n').nth(2)?,
        ),
        Area::AntigravityApp => (
            "antigravity/brain/demo-session/.system_generated/logs/transcript.jsonl",
            APP.split_inclusive('\n').next()?.to_owned(),
        ),
        Area::AntigravityIde => (
            "antigravity-ide/brain/demo-session/.system_generated/logs/transcript.jsonl",
            if file.horizon() == ide.len() as u64 {
                ide.to_owned()
            } else {
                ide.to_owned() + APPEND
            },
        ),
        Area::Archive => (
            "codex/archived_sessions/rollout-replay.jsonl",
            header.to_owned() + ROLLOUT.split_inclusive('\n').nth(2)?,
        ),
    };
    if file.horizon() != expected.len() as u64 {
        return None;
    }
    let fixture = Fixture {
        path: root.join(name),
        stream: file.stream().to_owned(),
        expected,
    };
    fixture.matches()?;
    Some(match file.area() {
        Area::Kimi => Evidence::Kimi(Box::new(move |offset, kind| {
            fixture.matches()?;
            (offset == 0 && kind == kimi::Kind::StepEnd).then(|| {
                kimi::Binding::Independent(kimi::Identity {
                    key: "step-one".into(),
                    session: "synthetic".into(),
                    agent: None,
                    parent_agent: None,
                })
            })
        })),
        Area::Sessions | Area::Archive => Evidence::Codex(Box::new(move |offset| {
            fixture.matches()?;
            (offset == header.len() as u64).then_some(codex::Binding::Response)
        })),
        Area::AntigravityApp | Area::AntigravityIde => {
            let second = file.area() == Area::AntigravityIde && file.horizon() > ide.len() as u64;
            Evidence::Antigravity(Box::new(move |offset| {
                fixture.matches()?;
                let id = match offset {
                    0 => "demo-first",
                    n if second && n == ide.len() as u64 => "demo-second",
                    _ => return None,
                };
                Some(antigravity::Binding {
                    conversation_id: "demo-session".into(),
                    response_id: id.into(),
                })
            }))
        }
    })
}
