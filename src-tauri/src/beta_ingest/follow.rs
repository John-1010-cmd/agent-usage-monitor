use super::{Error, Phase, Workflow, WriteConsent, check_cancel};
use crate::{
    collector::status,
    discovery::{Candidate, Evidence},
    local_store::Store,
    monitor::SourceProgress,
    sync::{self, Control, Deadline, Permit, Source, Status},
};
use std::{
    cell::RefCell,
    sync::atomic::{AtomicBool, Ordering},
    time::SystemTime,
};

impl Workflow {
    /// A fresh, separate native grant may resume fully imported files after
    /// restart. Never use a new grant to commit unreviewed historical bytes.
    pub fn start_client_following(
        &mut self,
        store: &Store,
        consent: WriteConsent,
    ) -> Result<(), Error> {
        let Some((source, _)) = self.adapter else {
            return Err(Error::Unauthorized);
        };
        if consent != WriteConsent::Follow(source) {
            return Err(Error::Unauthorized);
        }
        self.follow_imported(store, Deadline::new()?)
    }

    pub(crate) fn follow_imported(
        &mut self,
        store: &Store,
        deadline: Deadline,
    ) -> Result<(), Error> {
        if !matches!(self.status.phase, Phase::Reviewing | Phase::Ready)
            || self.restricted
            || self.files().is_empty()
            || !deadline.valid()
        {
            return Err(Error::WrongPhase);
        }
        let ledger = self.ledger(store)?;
        self.homes.check()?;
        for file in self.files() {
            let through = ledger
                .cursor(file.area().source().name(), file.stream())
                .map_err(|_| Error::StoreChanged)?;
            if through == 0 || through != file.horizon() {
                return Err(Error::Unauthorized);
            }
        }
        self.status.confirmed = self.status.groups;
        self.follow_deadline = Some(deadline);
        self.status.phase = Phase::Following;
        Ok(())
    }

    /// This opt-in covers future generations in all previously selected
    /// client roots. A file-only review cannot broaden its own permission.
    pub fn start_following(&mut self) -> Result<(), Error> {
        if self.status.phase != Phase::Ready {
            return Err(Error::WrongPhase);
        }
        if self.restricted || self.adapter.is_some() {
            return Err(Error::Unauthorized);
        }
        self.status.phase = Phase::Following;
        Ok(())
    }

    pub fn pause(&mut self) -> Result<(), Error> {
        if self.status.phase != Phase::Following {
            return Err(Error::WrongPhase);
        }
        self.status.phase = Phase::Paused;
        Ok(())
    }

    pub fn resume(&mut self) -> Result<(), Error> {
        if self.status.phase != Phase::Paused {
            return Err(Error::WrongPhase);
        }
        if self.follow_deadline.is_some_and(|d| !d.valid()) {
            return Err(Error::Unauthorized);
        }
        self.status.phase = Phase::Following;
        Ok(())
    }

    /// One round for the host scheduler. Cancellation keeps confirmed batches
    /// and suppresses fresh success for interrupted sources. The caller owns
    /// the stop flag and must clear it before attempting another round.
    pub fn poll<'e>(
        &mut self,
        store: &Store,
        cancel: &AtomicBool,
        mut evidence: impl FnMut(&Candidate) -> Option<Evidence<'e>>,
    ) -> Result<Vec<SourceProgress>, Error> {
        if self.status.phase != Phase::Following {
            return Err(Error::WrongPhase);
        }
        check_cancel(cancel)?;
        let permit = self
            .follow_deadline
            .map(|deadline| Permit { deadline, cancel });
        if permit.is_some_and(|p| !p.valid()) {
            return Err(Error::Unauthorized);
        }
        let ledger = self.ledger(store)?;
        let found = self.homes.discover()?;
        check_cancel(cancel)?;
        if let Some(grant) = permit {
            // A bounded follow grant covers only reviewed file generations.
            // Never let an empty scope or partial enumeration count as success.
            if !grant.valid() {
                return Err(Error::Unauthorized);
            }
            if found.files().len() != self.files().len()
                || found.files().iter().zip(self.files()).any(|(now, before)| {
                    now.area() != before.area()
                        || now.stream() != before.stream()
                        || now.horizon() < before.horizon()
                        || found.status(now.area().source()) != Status::ReadThrough
                })
            {
                return Err(sync::Failure::FileChanged.into());
            }
        }
        let mut scan = status::Scan::begin(ledger, &found);
        let complete = scan.states.each_ref().map(|state| state.problem.is_none());
        let update = RefCell::new(|source: Source, lines, gaps, finished| {
            if matches!(source, Source::Kimi | Source::Codex) {
                scan.committed(source, lines, gaps, finished);
            }
        });
        let mut files = Vec::with_capacity(found.files().len());
        for candidate in found.files() {
            check_cancel(cancel)?;
            let source = candidate.area().source();
            if permit.is_some_and(|p| !p.valid()) {
                return Err(Error::Unauthorized);
            }
            let mut file = self.selection(candidate, &mut evidence, permit.is_some())?;
            let allow_success = found.status(source) == Status::ReadThrough
                && match source {
                    Source::Kimi => complete[0],
                    Source::Codex => complete[1],
                    Source::AntigravityApp | Source::AntigravityIde => true,
                    Source::Claude => false,
                };
            file.control = Some(Control {
                allow_success,
                cancel,
                progress: &update,
            });
            files.push(file);
        }
        check_cancel(cancel)?;
        self.homes.check()?;
        let report = sync::run_permitted(
            self.ledger(store)?,
            &mut files,
            SystemTime::now,
            &mut [],
            permit,
        );
        drop(files);
        let stopped = cancel.load(Ordering::Acquire) || permit.is_some_and(|p| !p.valid());
        let primary = scan.finish(&found, &report.kimi, &report.codex, stopped);
        let mut states = Vec::with_capacity(4);
        for (source, state) in [Source::Kimi, Source::Codex].into_iter().zip(primary) {
            if found.status(source) != Status::NotSelected {
                states.push(state);
            }
        }
        for (source, result) in [
            (Source::AntigravityApp, &report.antigravity_app),
            (Source::AntigravityIde, &report.antigravity_ide),
        ] {
            if found.status(source) != Status::NotSelected {
                states.push(status::desktop(&found, source, result, stopped));
            }
        }
        Ok(states)
    }
}
