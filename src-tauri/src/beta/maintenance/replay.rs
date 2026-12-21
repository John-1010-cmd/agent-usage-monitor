//! Only the fixed disposable Codex input shipped with the isolated demo.
use super::*;
use crate::{
    codex,
    discovery::{Area, Candidate, Discovery, Evidence, Roots, discover_bounded, open_home},
    kimi::wire_file::unix::{generation_key, open_discovered},
    ledger::rebuild::{self, Difference},
};
use std::{io::Read, ops::ControlFlow, os::unix::fs::MetadataExt};

const ROLLOUT: &str = include_str!("../../../tests/fixtures/ac1-01/rollout.jsonl");
const RELATIVE: &str = "sessions/2025/01/01/rollout-demo.jsonl";

#[derive(PartialEq, Eq)]
struct Fixture {
    home: PathBuf,
    stream: String,
    ctime: (i64, i64),
    bytes: u64,
    response: u64,
}

fn read(home: &Path, expected_stream: &str) -> Result<Fixture> {
    let path = home.join(RELATIVE);
    let folder = open_home(path.parent().ok_or(Error::Denied)?).map_err(|_| Error::Denied)?;
    let mut file = open_discovered(&folder, path.file_name().ok_or(Error::Denied)?)
        .map_err(|_| Error::Denied)?;
    let meta = file.metadata().map_err(|_| Error::Denied)?;
    let mut lines = ROLLOUT.split_inclusive('\n');
    let header = lines.next().ok_or(Error::Denied)?;
    let response = lines.nth(1).ok_or(Error::Denied)?;
    let expected = header.to_owned() + response;
    // SAFETY: geteuid has no arguments or preconditions.
    if meta.mode() & 0o7777 != 0o600
        || meta.uid() != unsafe { libc::geteuid() }
        || meta.len() != expected.len() as u64
        || generation_key(&meta) != expected_stream
    {
        return Err(Error::Denied);
    }
    let mut bytes = vec![0; expected.len()];
    file.read_exact(&mut bytes).map_err(|_| Error::Changed)?;
    let now = file.metadata().map_err(|_| Error::Changed)?;
    if bytes != expected.as_bytes()
        || (meta.len(), meta.ctime(), meta.ctime_nsec())
            != (now.len(), now.ctime(), now.ctime_nsec())
    {
        return Err(Error::Changed);
    }
    Ok(Fixture {
        home: home.to_owned(),
        stream: generation_key(&meta),
        ctime: (meta.ctime(), meta.ctime_nsec()),
        bytes: meta.len(),
        response: header.len() as u64,
    })
}

impl Fixture {
    fn select(
        root: &Path,
        authorized: impl FnOnce(&Candidate) -> bool,
    ) -> Result<(Self, Discovery)> {
        if !root.ends_with("data/beta") || !allowed(root) {
            return Err(Error::Denied);
        }
        let work = root.ancestors().nth(2).ok_or(Error::Denied)?;
        snapshots::files::Dir::existing(work)?;
        let home = work.join("codex");
        let found = discover_bounded(
            Roots {
                kimi: None,
                codex: Some(&home),
            },
            16,
        );
        let [input] = found.files() else {
            return Err(Error::Denied);
        };
        if input.area() != Area::Sessions || !authorized(input) {
            return Err(Error::Denied);
        }
        let fixture = read(&home, input.stream())?;
        if fixture.evidence(input).is_none() {
            return Err(Error::Changed);
        }
        Ok((fixture, found))
    }

    fn evidence(&self, file: &Candidate) -> Option<Evidence<'_>> {
        if file.area() != Area::Sessions
            || file.stream() != self.stream
            || file.horizon() != self.bytes
        {
            return None;
        }
        Some(Evidence::Codex(Box::new(move |offset| {
            (offset == self.response && read(&self.home, &self.stream).ok().as_ref() == Some(self))
                .then_some(codex::Binding::Response)
        })))
    }
}

fn progress(cancel: &AtomicBool) -> ControlFlow<()> {
    if cancel.load(Ordering::Acquire) {
        ControlFlow::Break(())
    } else {
        ControlFlow::Continue(())
    }
}

pub(super) struct Review {
    fixture: Fixture,
    diff: Difference,
}

impl Review {
    pub(super) fn new(session: &Session, cancel: &AtomicBool) -> Result<Self> {
        // A rebuild must never act as a first import. Check the sealed
        // historical source and its committed physical cursor before reading.
        let db = session.ready_store()?.ledger()?;
        if db
            .get("codex", "synthetic-response-c")
            .map_err(|_| Error::Changed)?
            .is_none()
        {
            return Err(Error::Denied);
        }
        let (fixture, selection) = Fixture::select(&session.root, |input| {
            db.cursor("codex", input.stream())
                .is_ok_and(|position| position == input.horizon())
                && db
                    .codex_checkpoint(input.stream())
                    .is_ok_and(|checkpoint| checkpoint.is_some())
        })?;
        let diff = rebuild::rehearse_current(
            session.ready_store()?,
            &selection,
            |file| fixture.evidence(file),
            |_, _| progress(cancel),
        )?;
        Ok(Self { fixture, diff })
    }

    pub(super) fn summary(&self) -> String {
        format!(
            "重建编程工具的演示账本，匹配 {} 条，修正 {} 条，新增 {} 条。保留其他来源及旧账本。",
            self.diff.matched, self.diff.corrected, self.diff.added
        )
    }

    pub(super) fn recheck(&self, root: &Path) -> Result<()> {
        if Fixture::select(root, |f| f.stream() == self.fixture.stream)?.0 != self.fixture {
            return Err(Error::Changed);
        }
        Ok(())
    }

    pub(super) fn build(
        &self,
        session: &Session,
        cancel: &AtomicBool,
    ) -> Result<(PathBuf, snapshots::Report)> {
        let (fixture, selection) =
            Fixture::select(&session.root, |f| f.stream() == self.fixture.stream)?;
        if fixture != self.fixture {
            return Err(Error::Changed);
        }
        let backup = session.root.join(format!("backup-rebuild-{}", token()));
        let candidate = session.root.join(format!("candidate-rebuild-{}", token()));
        let plan = rebuild::prepare_current(
            session.ready_store()?,
            &backup,
            &session.base,
            &selection,
            |file| fixture.evidence(file),
            |_, _| progress(cancel),
        )?;
        if plan.difference() != &self.diff {
            return Err(Error::Changed);
        }
        check_cancel(cancel)?;
        let report = plan.build_into(&candidate)?;
        self.recheck(&session.root)?;
        Ok((candidate, report))
    }
}
