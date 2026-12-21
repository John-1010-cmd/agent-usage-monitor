//! Process-local history and follow grants for the claimed macOS debug home.
//! No path, evidence, file selection or capability comes from the renderer.

use super::{Error, Result, Session, files, token};
use crate::{
    alpha::beta_input,
    beta_ingest::{Confirmation, Error as IngestError, Workflow},
    local_prices,
    monitor::SourceProgress,
    sync::{Deadline, Failure, Outcome, Source},
};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, VecDeque},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};

mod follow;

const CLIENTS: [Source; 4] = [
    Source::Kimi,
    Source::Codex,
    Source::AntigravityApp,
    Source::AntigravityIde,
];
const VERSION: &str = "synthetic-v1";
const RECEIPTS: usize = 256;

fn scope(source: Source) -> &'static str {
    if source == Source::Codex {
        "currentAndArchive"
    } else {
        "current"
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Authorization {
    source: String,
    version: String,
    scope: String,
    authorize: bool,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Group {
    grant: String,
    index: usize,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Commit {
    token: String,
    authorize: bool,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Lookup {
    token: String,
}

fn parse<T: DeserializeOwned>(value: Value) -> Result<T> {
    if !value.is_object() {
        return Err(Error::Denied);
    }
    serde_json::from_value(value).map_err(|_| Error::Denied)
}
fn request_token(value: Value) -> Result<String> {
    let Lookup { token } = parse(value)?;
    if token.len() != 32 || !token.bytes().all(|b| matches!(b,b'0'..=b'9'|b'a'..=b'f')) {
        return Err(Error::Denied);
    }
    Ok(token)
}

struct ReadGrant {
    id: String,
    deadline: Deadline,
    workflow: Workflow,
}

struct FollowGrant {
    deadline: Deadline,
    workflow: Workflow,
}

struct Plan {
    source: Source,
    grant: String,
    token: String,
    prices: Option<Vec<u8>>,
    apply: Confirmation,
    added: u64,
    corrected: u64,
    removed: u64,
}

pub struct Service {
    root: PathBuf,
    owner: Option<u64>,
    reads: BTreeMap<Source, ReadGrant>,
    follows: BTreeMap<Source, FollowGrant>,
    pending: Option<Plan>,
    receipts: VecDeque<Value>,
}

fn prices(session: &Session) -> Result<Option<Vec<u8>>> {
    let store = session.ready_store()?;
    let observed = files::read(&store.data_directory()?)?;
    let expected = match &observed {
        Some(raw) => local_prices::compose(&session.base, raw)?,
        None => session.base.clone(),
    };
    if store
        .ledger()?
        .active_catalog()
        .map_err(|_| Error::Changed)?
        .as_ref()
        != Some(&expected)
    {
        return Err(Error::Changed);
    }
    Ok(observed)
}

impl Service {
    pub fn new(root: &Path) -> Self {
        Self {
            root: root.to_owned(),
            owner: None,
            reads: BTreeMap::new(),
            follows: BTreeMap::new(),
            pending: None,
            receipts: VecDeque::new(),
        }
    }

    pub fn clients(&self) -> Value {
        if !beta_input::isolated(&self.root) {
            return json!([]);
        }
        Value::Array(CLIENTS.into_iter().map(|source| json!({
            "source":source.name(),"version":VERSION,"scope":scope(source),"history":true,"follow":true
        })).collect())
    }

    /// Pure checks only. Reject a different owner, unclaimed layout or a
    /// renderer-supplied variant before any path lookup.
    fn check(&self, session: &Session) -> Result<()> {
        if !beta_input::isolated(&self.root) || session.root != self.root.join("data/beta") {
            return Err(Error::Denied);
        }
        if self
            .owner
            .is_some_and(|id| id != session.store.instance_id())
        {
            return Err(Error::Changed);
        }
        Ok(())
    }

    pub fn handle(
        &mut self,
        session: &Session,
        command: &str,
        request: Value,
        cancel: &AtomicBool,
    ) -> Result<Value> {
        self.check(session)?;
        self.expire();
        match command {
            "beta_authorize_read" | "beta_authorize_follow" => {
                let req: Authorization = parse(request)?;
                let source = CLIENTS
                    .into_iter()
                    .find(|s| s.name() == req.source)
                    .ok_or(Error::Denied)?;
                if !req.authorize
                    || req.version != VERSION
                    || req.scope != scope(source)
                    || cancel.load(Ordering::Acquire)
                {
                    return Err(Error::Denied);
                }
                self.authorize(session, source, command == "beta_authorize_follow", cancel)
            }
            "beta_preview_import" => self.preview(session, parse(request)?, cancel),
            "beta_confirm_import" => {
                let req: Commit = parse(request)?;
                if !req.authorize {
                    return Err(Error::Denied);
                }
                self.confirm(session, req.token, cancel)
            }
            "beta_read_receipt" => {
                let id = request_token(request)?;
                Ok(self
                    .receipts
                    .iter()
                    .find(|r| r["token"] == id)
                    .cloned()
                    .unwrap_or(Value::Null))
            }
            "beta_cancel_import" => {
                let id = request_token(request)?;
                if self.pending.as_ref().is_none_or(|p| p.token != id) {
                    return Err(Error::Denied);
                }
                Ok(self.retire("cancelled"))
            }
            _ => Err(Error::Denied),
        }
    }

    fn authorize(
        &mut self,
        session: &Session,
        source: Source,
        following: bool,
        cancel: &AtomicBool,
    ) -> Result<Value> {
        let deadline = Deadline::new().map_err(|_| Error::Changed)?;
        let store = session.ready_store()?;
        let mut workflow =
            beta_input::single(store, &self.root, source).map_err(|_| Error::Changed)?;
        if workflow.status().groups == 0 {
            return Err(Error::Denied);
        }
        if following {
            prices(session)?;
            workflow
                .follow_imported(store, deadline)
                .map_err(|_| Error::Denied)?;
        }
        if cancel.load(Ordering::Acquire) || !deadline.valid() {
            return Err(Error::Denied);
        }
        self.owner = Some(store.instance_id());
        let mut reply = json!({"source":source.name(),"version":VERSION,"scope":scope(source),"expiresAt":deadline.expires_at});
        if following {
            self.follows
                .insert(source, FollowGrant { deadline, workflow });
            reply["kind"] = json!("following");
        } else {
            if self.pending.as_ref().is_some_and(|p| p.source == source) {
                self.retire("denied");
            }
            let id = token();
            reply["kind"] = json!("read");
            reply["groups"] = json!(workflow.status().groups);
            reply["id"] = json!(id);
            self.reads.insert(
                source,
                ReadGrant {
                    id,
                    deadline,
                    workflow,
                },
            );
        }
        Ok(reply)
    }

    fn preview(&mut self, session: &Session, group: Group, cancel: &AtomicBool) -> Result<Value> {
        if cancel.load(Ordering::Acquire) {
            return Err(Error::Denied);
        }
        let (&source, read) = self
            .reads
            .iter_mut()
            .find(|(_, r)| r.id == group.grant)
            .ok_or(Error::Denied)?;
        let status = read.workflow.status();
        if group.index != status.confirmed + 1 || group.index > status.groups {
            return Err(Error::Denied);
        }
        let raw = prices(session)?;
        let review = read
            .workflow
            .preview(
                session.ready_store()?,
                cancel,
                |f| beta_input::evidence(&self.root, f),
                |_, _| {},
            )
            .map_err(|_| Error::Changed)?
            .ok_or(Error::Changed)?;
        let mut gaps = 0;
        for (client, r) in review.reports() {
            if client != source || r.outcome != Outcome::ReadThrough {
                return Err(Error::Changed);
            }
            gaps += r.flagged_lines;
        }
        let totals = review.totals(source).ok_or(Error::Changed)?;
        let (added, corrected, removed, pending) = (
            totals.added.records,
            totals.corrected_after.records,
            totals.removed.records,
            totals.source_pending,
        );
        if !read.deadline.valid() || cancel.load(Ordering::Acquire) {
            return Err(Error::Denied);
        }
        let id = token();
        let reply = json!({"kind":"historyPreview","grant":read.id,"index":group.index,"token":id,
            "added":added,"corrected":corrected,"removed":removed,"pending":pending,"gaps":gaps,"expiresAt":read.deadline.expires_at});
        let plan = Plan {
            source,
            grant: read.id.clone(),
            token: id,
            prices: raw,
            apply: review.into_confirmation(),
            added,
            corrected,
            removed,
        };
        if self.pending.is_some() {
            self.retire("denied");
        }
        self.pending = Some(plan);
        Ok(reply)
    }

    fn confirm(&mut self, session: &Session, id: String, cancel: &AtomicBool) -> Result<Value> {
        if self.pending.as_ref().is_none_or(|p| p.token != id) {
            return Err(Error::Denied);
        }
        let plan = self.pending.take().ok_or(Error::Denied)?;
        let result = (|| -> std::result::Result<(), IngestError> {
            if cancel.load(Ordering::Acquire) {
                return Err(Failure::Cancelled.into());
            }
            let read = self
                .reads
                .get_mut(&plan.source)
                .filter(|r| r.id == plan.grant)
                .ok_or(IngestError::Unauthorized)?;
            if prices(session).map_err(|_| IngestError::StoreChanged)? != plan.prices {
                return Err(IngestError::StoreChanged);
            }
            let directory = session
                .store
                .data_directory()
                .map_err(|_| IngestError::StoreChanged)?;
            let deadline = read.deadline;
            let check = |workflow: &Workflow| {
                if !deadline.valid() {
                    return Err(Failure::PreviewExpired);
                }
                if files::read(&directory).map_err(|_| Failure::FileChanged)? != plan.prices
                    || workflow
                        .files()
                        .iter()
                        .any(|f| beta_input::evidence(&self.root, f).is_none())
                {
                    return Err(Failure::FileChanged);
                }
                Ok(())
            };
            (plan.apply)(&mut read.workflow, &session.store, cancel, &check)
        })();
        let receipt = match result {
            Ok(()) => {
                if self.reads.get(&plan.source).is_some_and(|read| {
                    let status = read.workflow.status();
                    status.confirmed == status.groups
                }) {
                    self.reads.remove(&plan.source);
                }
                json!({"token":id,"kind":"committed","added":plan.added,"corrected":plan.corrected,"removed":plan.removed})
            }
            Err(IngestError::Import(Failure::Cancelled)) => json!({"token":id,"kind":"cancelled"}),
            Err(IngestError::Import(Failure::PreviewExpired)) => {
                json!({"token":id,"kind":"expired"})
            }
            Err(_) => json!({"token":id,"kind":"denied"}),
        };
        Ok(self.record(receipt))
    }

    fn expire(&mut self) {
        self.reads.retain(|_, r| r.deadline.valid());
        self.follows.retain(|_, f| f.deadline.valid());
        if self
            .pending
            .as_ref()
            .is_some_and(|p| !self.reads.contains_key(&p.source))
        {
            self.retire("expired");
        }
    }

    fn retire(&mut self, kind: &str) -> Value {
        let plan = self.pending.take().expect("a pending import");
        self.record(json!({"token":plan.token,"kind":kind}))
    }

    fn record(&mut self, receipt: Value) -> Value {
        if self.receipts.len() >= RECEIPTS {
            self.receipts.pop_front();
        }
        self.receipts.push_back(receipt.clone());
        receipt
    }
}
