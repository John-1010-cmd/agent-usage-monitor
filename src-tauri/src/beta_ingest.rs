//! Trusted Rust orchestration for one checked-out local store. No IPC, path
//! defaults, guessed event IDs, or implicit transition from review to following.
//! Dropping a review discards only the staged group. On restart build a fresh
//! workflow, reviewing against the durable ledger cursors under fresh consent.

use crate::{
    client_capabilities::{self, Client, Denied, HistoryProvider},
    discovery::{AntigravityRoots, Candidate, Discovery, Evidence, ImportGroup, Roots},
    ledger::Ledger,
    local_store::Store,
    preview::{FilesPreview, ImportTotals, ScanProgress},
    sync::{Deadline, Failure, FileReport, Source},
};
use std::{
    ops::{ControlFlow, Range},
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

mod follow;
mod reviewed;
#[cfg(test)]
mod reviewed_tests;
mod selection;
use selection::Homes;

/// The trusted caller must have received consent for this specific client,
/// root and operation. A synthetic workflow never acquires this permission.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Consent {
    Denied,
    Granted(Source),
}

/// Dedicated native action after presenting a diff, or after requesting a
/// fresh follow grant. A read consent can never be reused as a write action.
#[derive(Debug, Eq, PartialEq)]
pub enum WriteConsent {
    Denied,
    ImportGroup { source: Source, index: usize },
    Follow(Source),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    Unauthorized,
    Denied(Denied),
    StoreChanged,
    WrongPhase,
    Import(Failure),
}

impl From<Failure> for Error {
    fn from(failure: Failure) -> Self {
        Self::Import(failure)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Phase {
    Reviewing,
    Ready,
    Following,
    Paused,
}

/// Historical scope is immutable once the first group has been accepted.
/// Polls report their own contemporary per-client progress.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Status {
    pub groups: usize,
    pub confirmed: usize,
    pub files: usize,
    pub bytes: u64,
    pub phase: Phase,
}

pub struct Workflow {
    store_id: u64,
    homes: Homes,
    found: Discovery,
    ranges: Vec<Range<usize>>,
    max_files: usize,
    restricted: bool,
    adapter: Option<(Source, HistoryProvider)>,
    follow_deadline: Option<Deadline>,
    status: Status,
}

pub struct Review<'workflow, 'store> {
    workflow: &'workflow mut Workflow,
    store: &'store Store,
    plan: FilesPreview<'store>,
}

#[cfg(all(debug_assertions, target_os = "macos"))]
pub(crate) type Confirmation = Box<
    dyn FnOnce(
            &mut Workflow,
            &Store,
            &AtomicBool,
            &dyn Fn(&Workflow) -> Result<(), Failure>,
        ) -> Result<(), Error>
        + Send,
>;

fn check_cancel(cancel: &AtomicBool) -> Result<(), Error> {
    if cancel.load(Ordering::Acquire) {
        Err(Failure::Cancelled.into())
    } else {
        Ok(())
    }
}

impl Workflow {
    /// Real-client preflight must run before even checking the root or store.
    /// A registry release alone cannot activate a synthetic adapter on
    /// personal logs. The reviewed provider is bound for the entire workflow.
    pub fn client(
        store: &Store,
        client: Client<'_>,
        root: &Path,
        consent: Consent,
        max_files: usize,
    ) -> Result<Self, Error> {
        if consent != Consent::Granted(client.source) {
            return Err(Error::Unauthorized);
        }
        let provider = client_capabilities::history_provider(client).map_err(Error::Denied)?;
        if max_files == 0 {
            return Err(Failure::InvalidSelection.into());
        }
        store.ledger().map_err(|_| Error::StoreChanged)?;
        let homes = Homes::client(client.source, root)?;
        Self::selected(store, homes, max_files, Some((client.source, provider)))
    }

    /// Only isolated project fixtures. Supplying a root selects that client,
    /// including both current and archived sessions for Codex.
    pub fn synthetic(
        store: &Store,
        roots: Roots<'_>,
        desktop: AntigravityRoots<'_>,
        max_files: usize,
    ) -> Result<Self, Error> {
        if max_files == 0 {
            return Err(Failure::InvalidSelection.into());
        }
        store.ledger().map_err(|_| Error::StoreChanged)?;
        let homes = Homes::new(roots, desktop)?;
        Self::selected(store, homes, max_files, None)
    }

    fn selected(
        store: &Store,
        homes: Homes,
        max_files: usize,
        adapter: Option<(Source, HistoryProvider)>,
    ) -> Result<Self, Error> {
        let found = homes.discover()?;
        let (ranges, status) = scope(&found, max_files)?;
        Ok(Self {
            store_id: store.instance_id(),
            homes,
            found,
            ranges,
            max_files,
            restricted: false,
            adapter,
            follow_deadline: None,
            status,
        })
    }

    fn ledger<'s>(&self, store: &'s Store) -> Result<&'s Ledger, Error> {
        if self.store_id != store.instance_id() {
            return Err(Error::StoreChanged);
        }
        store.ledger().map_err(|_| Error::StoreChanged)
    }

    pub fn status(&self) -> Status {
        self.status
    }

    /// Only area, opaque generation and frozen size are exposed.
    pub fn files(&self) -> &[Candidate] {
        self.found.files()
    }

    fn selection<'f, 'e: 'f>(
        &self,
        file: &'f Candidate,
        fixture: &mut impl FnMut(&Candidate) -> Option<Evidence<'e>>,
        require_proof: bool,
    ) -> Result<crate::sync::SelectedFile<'f>, Failure> {
        match self.adapter {
            Some((source, bind)) if source == file.area().source() => {
                reviewed::select(file, bind(file).ok_or(Failure::FileChanged)?)
            }
            Some(_) => Err(Failure::InvalidSelection),
            None => {
                let proof = fixture(file);
                if require_proof && proof.is_none() {
                    return Err(Failure::FileChanged);
                }
                Ok(file.select(proof))
            }
        }
    }

    /// Optionally narrow the initial history review to sorted unique indices.
    /// A subset grants no permission to follow other files in the directory.
    /// Subsequent progress indices refer to the narrowed files() list.
    pub fn select_files(&mut self, indices: &[usize]) -> Result<(), Error> {
        if self.status.phase != Phase::Reviewing || self.status.confirmed != 0 || self.restricted {
            return Err(Error::WrongPhase);
        }
        self.found.retain_indices(indices)?;
        self.restricted = indices.len() != self.status.files;
        (self.ranges, self.status) = scope(&self.found, self.max_files)?;
        Ok(())
    }

    /// The callback reports tentative scan progress. Only a successful
    /// one-shot confirmation advances the group counter. Retry the same group
    /// after cancellation, or create a new workflow if a generation changed.
    pub fn preview<'w, 's, 'e>(
        &'w mut self,
        store: &'s Store,
        cancel: &AtomicBool,
        mut evidence: impl FnMut(&Candidate) -> Option<Evidence<'e>>,
        mut progress: impl FnMut(usize, ScanProgress),
    ) -> Result<Option<Review<'w, 's>>, Error> {
        check_cancel(cancel)?;
        let ledger = self.ledger(store)?;
        match self.status.phase {
            Phase::Ready => return Ok(None),
            Phase::Reviewing => (),
            _ => return Err(Error::WrongPhase),
        }
        self.homes.check()?;
        let range = self.ranges[self.status.confirmed].clone();
        let group = ImportGroup::frozen(range.start, &self.found.files()[range]);
        let selections = group
            .files()
            .iter()
            .map(|file| self.selection(file, &mut evidence, false))
            .collect::<Result<Vec<_>, _>>()?;
        let plan = crate::preview::plan_import(ledger, selections, |index, state| {
            progress(group.first_index() + index, state);
            if cancel.load(Ordering::Acquire) {
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            }
        })?;
        check_cancel(cancel)?;
        self.ledger(store)?;
        self.homes.check()?;
        Ok(Some(Review {
            workflow: self,
            store,
            plan,
        }))
    }

    fn advance(&mut self) {
        self.status.confirmed += 1;
        if self.status.confirmed == self.status.groups {
            self.status.phase = Phase::Ready;
        }
    }
}

fn scope(found: &Discovery, limit: usize) -> Result<(Vec<Range<usize>>, Status), Error> {
    let groups = found.import_groups(limit)?;
    let ranges = groups
        .iter()
        .map(|g| g.first_index()..g.first_index() + g.files().len())
        .collect();
    let status = Status {
        confirmed: 0,
        groups: groups.len(),
        files: found.files().len(),
        bytes: groups.iter().map(ImportGroup::frozen_bytes).sum(),
        phase: if groups.is_empty() {
            Phase::Ready
        } else {
            Phase::Reviewing
        },
    };
    Ok((ranges, status))
}

impl Review<'_, '_> {
    /// Keep the single-use proof on the native side, never in an IPC payload.
    #[cfg(all(debug_assertions, target_os = "macos"))]
    pub(crate) fn into_confirmation(self) -> Confirmation {
        let owner = self.workflow.store_id;
        let fixture = self.workflow.adapter.is_none();
        let expected = self.workflow.status;
        let apply = self.plan.into_commit();
        Box::new(move |workflow, store, cancel, check| {
            if !fixture || workflow.adapter.is_some() {
                return Err(Error::Unauthorized);
            }
            if owner != store.instance_id() || owner != workflow.store_id {
                return Err(Error::StoreChanged);
            }
            if workflow.status != expected {
                return Err(Error::WrongPhase);
            }
            let ledger = store.ledger().map_err(|_| Error::StoreChanged)?;
            apply(ledger, cancel, &|| {
                workflow.homes.check()?;
                check(workflow)
            })?;
            workflow.advance();
            Ok(())
        })
    }

    pub fn totals(&self, source: Source) -> Option<&ImportTotals> {
        self.plan.totals(source)
    }
    pub fn reports(&self) -> impl Iterator<Item = (Source, &FileReport)> {
        self.plan.reports()
    }

    /// The underlying preview caps lifetime at five minutes, checks the ledger
    /// epoch, and rechecks every file seal before committing the group.
    pub fn confirm(self, cancel: &AtomicBool) -> Result<(), Error> {
        if self.workflow.adapter.is_some() {
            return Err(Error::Unauthorized);
        }
        check_cancel(cancel)?;
        self.commit(|plan| plan.confirm_cancellable(cancel))
    }

    /// The one-based group must be the exact displayed, still-pending group.
    pub fn confirm_client(self, cancel: &AtomicBool, action: WriteConsent) -> Result<(), Error> {
        let Some((source, _)) = self.workflow.adapter else {
            return Err(Error::Unauthorized);
        };
        let expected = WriteConsent::ImportGroup {
            source,
            index: self.workflow.status.confirmed + 1,
        };
        if action != expected {
            return Err(Error::Unauthorized);
        }
        check_cancel(cancel)?;
        self.commit(|plan| plan.confirm_cancellable(cancel))
    }

    /// A trusted caller may shorten, never extend, the review lifetime.
    pub fn confirm_within(self, lifetime: Duration) -> Result<(), Error> {
        if self.workflow.adapter.is_some() {
            return Err(Error::Unauthorized);
        }
        self.commit(|plan| plan.confirm_within(lifetime))
    }

    fn commit(
        self,
        apply: impl FnOnce(FilesPreview<'_>) -> Result<Vec<(Source, FileReport)>, Failure>,
    ) -> Result<(), Error> {
        self.workflow.ledger(self.store)?;
        self.workflow.homes.check()?;
        apply(self.plan)?;
        self.workflow.advance();
        Ok(())
    }
}

#[cfg(test)]
#[test]
fn reviewed_adapter_never_uses_fixture_bindings_or_inherits_write_consent() {
    use std::{
        fs::{self, DirBuilder},
        os::unix::fs::DirBuilderExt,
    };
    let work = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .join(".work");
    fs::create_dir_all(&work).unwrap();
    assert!(work.symlink_metadata().unwrap().is_dir());
    let root = work.join(format!("review-{}", crate::beta::token()));
    DirBuilder::new().mode(0o700).create(&root).unwrap();
    let store = crate::local_store::initialize(&root).unwrap();
    let home = root.join("codex");
    let log = home.join("sessions/2025/01/01/rollout-test.jsonl");
    fs::create_dir_all(log.parent().unwrap()).unwrap();
    let mut rows = include_str!("../tests/fixtures/ac1-01/rollout.jsonl").split_inclusive('\n');
    let header = rows
        .next()
        .unwrap()
        .replace("\"id\":", "\"source\":\"vscode\",\"id\":");
    fs::write(log, header + rows.nth(1).unwrap()).unwrap();
    let homes = Homes::new(
        Roots {
            kimi: None,
            codex: Some(&home),
        },
        Default::default(),
    )
    .unwrap();
    // This test-only provider lives below the release gate and only sees the
    // disposable, synthetic home. No test registration enters the binary.
    let source = Source::Codex;
    let mut flow = Workflow::selected(
        &store,
        homes,
        1,
        Some((source, |_| {
            Some(client_capabilities::HistoryProfile {
                source: Source::Codex,
                session: "synthetic-crash-thread".into(),
                independent: |session, key| {
                    session == "synthetic-crash-thread" && key == "synthetic-response-c"
                },
                input_verified: true,
                event_time_verified: true,
                terminal_model_verified: true,
                auxiliary_only: false,
            })
        })),
    )
    .unwrap();
    let cancel = AtomicBool::new(false);
    let no_fixture =
        |_: &Candidate| -> Option<Evidence<'static>> { panic!("external evidence used") };
    let review = flow
        .preview(&store, &cancel, no_fixture, |_, _| {})
        .unwrap()
        .unwrap();
    assert_eq!(review.totals(source).unwrap().added.records, 1);
    assert_eq!(review.confirm(&cancel), Err(Error::Unauthorized));
    for action in [
        WriteConsent::Denied,
        WriteConsent::Follow(source),
        WriteConsent::ImportGroup { source, index: 2 },
        WriteConsent::ImportGroup {
            source: Source::Kimi,
            index: 1,
        },
    ] {
        let review = flow
            .preview(&store, &cancel, no_fixture, |_, _| {})
            .unwrap()
            .unwrap();
        assert_eq!(
            review.confirm_client(&cancel, action),
            Err(Error::Unauthorized)
        );
        assert_eq!(flow.status().confirmed, 0);
    }
    let review = flow
        .preview(&store, &cancel, no_fixture, |_, _| {})
        .unwrap()
        .unwrap();
    review
        .confirm_client(&cancel, WriteConsent::ImportGroup { source, index: 1 })
        .unwrap();
    assert_eq!(flow.start_following(), Err(Error::Unauthorized));
    assert_eq!(
        flow.start_client_following(&store, WriteConsent::Follow(Source::Kimi)),
        Err(Error::Unauthorized)
    );
    flow.start_client_following(&store, WriteConsent::Follow(source))
        .unwrap();
    assert_eq!(
        flow.poll(&store, &cancel, no_fixture).unwrap()[0].lines,
        "0"
    );
    drop(flow);
    drop(store);
    fs::remove_dir_all(root).unwrap();
}
