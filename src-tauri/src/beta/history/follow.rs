use super::{
    Error, IngestError, Result, Service, Session, Source, SourceProgress, beta_input, prices,
};
use crate::{
    collector::status,
    monitor::{Phase, Tool},
    sync::Failure,
};
use std::sync::atomic::{AtomicBool, Ordering};

impl Service {
    /// Check the grant's deadline even when the owner has skipped polling.
    /// A stale preview cannot keep price refreshes and follow writes paused.
    pub fn pending(&self) -> bool {
        self.pending.as_ref().is_some_and(|plan| {
            self.reads
                .get(&plan.source)
                .is_some_and(|read| read.id == plan.grant && read.deadline.valid())
        })
    }

    pub fn following(&self) -> bool {
        self.follows.values().any(|f| f.deadline.valid())
    }

    pub fn following_sources(&self) -> Vec<Source> {
        self.follows
            .iter()
            .filter_map(|(&s, f)| f.deadline.valid().then_some(s))
            .collect()
    }

    pub fn stop_following(&mut self, source: Source) {
        self.follows.remove(&source);
    }

    /// Follow only previously imported, explicitly re-authorized generations.
    /// A new file needs its own historical review. Even a success timestamp
    /// would invalidate a pending ledger epoch, so pause writes during review.
    pub fn poll(&mut self, session: &Session, cancel: &AtomicBool) -> Result<Vec<SourceProgress>> {
        self.check(session)?;
        self.expire();
        let mut states = Vec::new();
        if self.pending.is_some() || !self.following() || cancel.load(Ordering::Acquire) {
            return Ok(states);
        }
        prices(session)?;
        let store = session.ready_store()?;
        let mut revoked = Vec::new();
        for (&source, grant) in &mut self.follows {
            if cancel.load(Ordering::Acquire) {
                break;
            }
            if !grant.deadline.valid() {
                continue;
            }
            let result = grant.workflow.poll(store, cancel, |file| {
                if !grant.deadline.valid() {
                    return None;
                }
                beta_input::evidence(&self.root, file)
            });
            match result {
                Ok(progress) => states.extend(progress),
                Err(_) if cancel.load(Ordering::Acquire) => break,
                Err(IngestError::Unauthorized) if !grant.deadline.valid() => continue,
                // A missing or replaced client root invalidates only that
                // source. Keep its previous success time and poll the rest.
                Err(IngestError::Import(failure)) => {
                    if matches!(
                        failure,
                        Failure::FileChanged | Failure::NotFound | Failure::DuplicateStream
                    ) {
                        revoked.push(source);
                    }
                    let tool = match source {
                        Source::Kimi => Tool::Kimi,
                        Source::Codex => Tool::Codex,
                        Source::AntigravityApp => Tool::AntigravityApp,
                        Source::AntigravityIde => Tool::AntigravityIde,
                        Source::Claude => return Err(Error::Denied),
                    };
                    let last_success_ms = store
                        .ledger()?
                        .last_sync_success_ms(source)
                        .map_err(|_| Error::Changed)?;
                    states.push(SourceProgress {
                        phase: Phase::Failed,
                        problem: Some(status::problem(failure)),
                        last_success_ms,
                        ..SourceProgress::idle(tool)
                    });
                }
                // Owner or workflow mismatches are not local read failures.
                Err(_) => return Err(Error::Changed),
            }
        }
        for source in revoked {
            self.stop_following(source);
        }
        self.expire();
        Ok(states)
    }
}
