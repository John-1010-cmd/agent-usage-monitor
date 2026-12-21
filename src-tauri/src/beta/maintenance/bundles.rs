//! The last explicitly requested backup is distinct from automatic rollback
//! backups. Never scan the root or accept a file name from the WebView.
use super::*;
use snapshots::{Report, files::Dir};
use std::ffi::{CStr, CString};

const LATEST: &CStr = c"latest-beta-backup";

fn path(root: &Path, id: &str) -> PathBuf {
    root.join(format!("backup-manual-{id}"))
}

fn hash(report: &Report) -> Result<String> {
    Ok(snapshots::digest(
        &serde_json::to_vec(report).map_err(|_| Error::Changed)?,
    ))
}

pub(super) fn backup(session: &mut Session, cancel: &AtomicBool) -> Result<String> {
    let id = token();
    let destination = path(&session.root, &id);
    let dir = Dir::existing(&session.root)?;
    // Refuse unsafe existing pointer files even though rename would not
    // follow the leaf symlink.
    match dir.bytes(LATEST, 128) {
        Ok(_) | Err(snapshots::Error::Missing) => {}
        Err(error) => return Err(error.into()),
    }
    check_cancel(cancel)?;
    let report = session.store().backup(&destination, &session.base)?;
    if snapshots::inspect(&destination, &session.base)?.report() != &report {
        return Err(Error::Changed);
    }
    let pointer = format!("{id}:{}", hash(&report)?);
    let temp = CString::new(format!(".latest-beta-backup-{id}")).map_err(|_| Error::Denied)?;
    dir.write(&temp, pointer.as_bytes())?;
    session.store().ledger()?;
    check_cancel(cancel)?;
    dir.replace(&temp, LATEST)?;
    Ok(format!(
        "已保存并校验隔离备份，共 {} 条记录。",
        events(&report)
    ))
}

fn events(report: &Report) -> u64 {
    report.sources.values().map(|s| s.events).sum()
}

#[derive(PartialEq, Eq)]
pub(super) struct Selection {
    path: PathBuf,
    pub(super) report: Report,
}

impl Selection {
    fn read(session: &Session, path: PathBuf) -> Result<Self> {
        let report = snapshots::inspect(&path, &session.base)?.report().clone();
        Ok(Self { path, report })
    }

    pub(super) fn latest(session: &Session) -> Result<Self> {
        let bytes = Dir::existing(&session.root)?.bytes(LATEST, 128)?;
        let text = std::str::from_utf8(&bytes).map_err(|_| Error::Changed)?;
        let (id, expected) = text.split_once(':').ok_or(Error::Changed)?;
        if id.len() != 32 || !id.bytes().all(|c| c.is_ascii_hexdigit()) {
            return Err(Error::Changed);
        }
        let selection = Self::read(session, path(&session.root, id))?;
        if hash(&selection.report)? != expected {
            return Err(Error::Changed);
        }
        Ok(selection)
    }

    pub(super) fn rollback(session: &Session) -> Result<Self> {
        Self::read(
            session,
            session.store().rollback_backup().ok_or(Error::Changed)?,
        )
    }

    pub(super) fn check_rollback(&self, session: &Session) -> Result<()> {
        if self != &Self::rollback(session)? {
            return Err(Error::Changed);
        }
        Ok(())
    }

    pub(super) fn summary(&self, action: &str) -> String {
        format!(
            "{action}并切换至 {} 条记录及配套价格，当前账本将另行保留。",
            events(&self.report)
        )
    }

    pub(super) fn restore(&self, session: &mut Session) -> Result<(PathBuf, Report)> {
        if self != &Self::latest(session)? {
            return Err(Error::Changed);
        }
        let dest = session.root.join(format!("candidate-restore-{}", token()));
        let actual = session.restore(&self.path, &dest)?;
        if actual != self.report {
            return Err(Error::Changed);
        }
        Ok((dest, actual))
    }
}
