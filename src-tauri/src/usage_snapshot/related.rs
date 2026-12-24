//! Scopes for a foreground full-history scan only. The diagnostic sampler
//! still accepts independent sessions only. Never compare counts to infer kinship.
use super::{
    Key, Lineage, Object, Tool, app_source, identity_digest, main_session_for_scope,
    valid_identifier,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum Role {
    #[default]
    Main,
    Agent,
    Fork,
}
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Owner {
    pub role: Role,
    pub thread: Key,
    pub session: Key,
    pub parent: Option<Key>,
}
#[derive(Deserialize)]
struct Meta<T> {
    #[serde(rename = "type")]
    kind: String,
    payload: Object<T>,
}
#[derive(Deserialize)]
struct Thread {
    id: String,
    #[serde(alias = "sessionId")]
    session_id: String,
    #[serde(alias = "threadId")]
    thread_id: Option<String>,
    #[serde(alias = "parentThreadId")]
    parent_thread_id: Option<String>,
    #[serde(alias = "forkedFromId")]
    forked_from_id: Option<String>,
    source: Origin,
}
#[derive(Deserialize)]
#[serde(untagged)]
enum Origin {
    App(String),
    Child(Object<Source>),
}
#[derive(Deserialize)]
struct Source {
    subagent: Object<Worker>,
}
#[derive(Deserialize)]
struct Worker {
    thread_spawn: Option<Object<Spawn>>,
    other: Option<String>,
}
#[derive(Deserialize)]
struct Spawn {
    parent_thread_id: String,
}

fn key(id: &str) -> Key {
    identity_digest(Tool::Codex, &[id])
}

pub(super) fn owner(line: &[u8]) -> Option<Owner> {
    if let Some(thread) = main_session_for_scope(line, true) {
        return Some(Owner {
            role: Role::Main,
            thread,
            session: thread,
            parent: None,
        });
    }
    let Object(top) = serde_json::from_slice::<Object<Lineage>>(line).ok()?;
    let Object(meta) = serde_json::from_slice::<Object<Meta<Thread>>>(line).ok()?;
    let Object(t) = meta.payload;
    if meta.kind != "session_meta"
        || !top.independent(Tool::Codex)
        || !valid_identifier(&t.id)
        || !valid_identifier(&t.session_id)
        || t.thread_id.as_ref().is_some_and(|id| id != &t.id)
    {
        return None;
    }
    let Object(ancestry) = serde_json::from_slice::<Object<Meta<Lineage>>>(line).ok()?;
    let Object(mut path) = ancestry.payload;
    // Only these native declarations justify a departure from the main-session rules.
    path.forked_from_id = None;
    let (role, parent) = match t.source {
        Origin::App(source)
            if app_source(&source, true)
                && t.session_id == t.id
                && t.parent_thread_id.is_none() =>
        {
            (Role::Fork, t.forked_from_id?)
        }
        Origin::Child(Object(source)) => {
            let parent = t.parent_thread_id?;
            let Object(child) = source.subagent;
            match (child.thread_spawn, child.other) {
                (Some(Object(spawn)), None) if spawn.parent_thread_id == parent => {}
                (None, Some(s)) if !s.trim().is_empty() => {}
                _ => return None,
            }
            if t.forked_from_id.is_some_and(|fork| fork != parent) {
                return None;
            }
            path.parent_thread_id = None;
            path.agent_nickname = None;
            path.agent_role = None;
            (Role::Agent, parent)
        }
        _ => return None,
    };
    if !path.independent(Tool::Codex) || !valid_identifier(&parent) || t.id == parent {
        return None;
    }
    Some(Owner {
        role,
        thread: key(&t.id),
        session: key(&t.session_id),
        parent: Some(key(&parent)),
    })
}

impl Owner {
    pub fn copied_header(self, line: &[u8]) -> bool {
        self.parent.is_some() && owner(line).is_some_and(|old| Some(old.thread) == self.parent)
    }
    pub fn scope(self, thread: Option<&str>, session: Option<&str>) -> Scope {
        let Some(t) = thread.filter(|id| valid_identifier(id)).map(key) else {
            return Scope::Unproven;
        };
        if Some(t) == self.parent {
            return Scope::Inherited;
        }
        if t == self.thread
            && session.filter(|id| valid_identifier(id)).map(key) == Some(self.session)
        {
            Scope::Independent
        } else {
            Scope::Unproven
        }
    }
}
pub(super) enum Scope {
    Independent,
    Inherited,
    Unproven,
}

/// (workspace + session, agent id). A missing or ambiguous spawn cannot be
/// resolved by another session that happens to use the same agent name.
#[derive(Clone, Copy, Ord, PartialOrd, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Node(Key, Key);
impl Node {
    pub fn new(workspace: &str, session: &str, agent: &str) -> Self {
        Self(
            identity_digest(Tool::Kimi, &[workspace, session]),
            identity_digest(Tool::Kimi, &[agent]),
        )
    }
    pub fn agent(self) -> Key {
        self.1
    }
    pub fn root(self) -> Self {
        self.child("main")
    }
    pub fn child(self, id: &str) -> Self {
        Self(self.0, identity_digest(Tool::Kimi, &[id]))
    }
}
#[derive(Default)]
pub(super) struct Family {
    parents: BTreeMap<Node, Option<Node>>,
    sessions: BTreeMap<Node, Option<Key>>,
}
impl Family {
    pub fn register(&mut self, parent: Node, session: Option<Key>, children: Vec<Node>) {
        self.sessions.insert(parent, session);
        for child in children {
            self.parents
                .entry(child)
                .and_modify(|old| {
                    if *old != Some(parent) {
                        *old = None
                    }
                })
                .or_insert(Some(parent));
        }
    }
    pub fn connected(&self, node: Node) -> bool {
        let mut at = node;
        let mut seen = BTreeSet::new();
        let mut session = None;
        loop {
            let Some(id) = self.sessions.get(&at) else {
                return false;
            };
            if !super::agree(&mut session, *id) {
                return false;
            }
            if at == node.root() {
                return true;
            }
            if !seen.insert(at) {
                return false;
            }
            let Some(Some(parent)) = self.parents.get(&at) else {
                return false;
            };
            at = *parent;
        }
    }
}

#[derive(Default)]
pub(super) struct Threads(BTreeMap<Key, Option<Owner>>);
impl Threads {
    pub fn register(&mut self, owner: Owner) {
        self.0
            .entry(owner.thread)
            .and_modify(|old| {
                if *old != Some(owner) {
                    *old = None
                }
            })
            .or_insert(Some(owner));
    }
    pub fn trusted(&self, mut owner: Owner) -> bool {
        let mut seen = BTreeSet::new();
        loop {
            if !seen.insert(owner.thread) || self.0.get(&owner.thread) != Some(&Some(owner)) {
                return false;
            }
            let Some(parent) = owner.parent else {
                return true;
            };
            // An independent response with its own explicit thread identity
            // needs no cumulative parent baseline. Missing ancestry cannot
            // authorize an inherited counter, but a contradictory one vetoes it.
            let Some(candidate) = self.0.get(&parent) else {
                return true;
            };
            let Some(known) = candidate else {
                return false;
            };
            if owner.role == Role::Agent && owner.session != known.session {
                return false;
            }
            owner = *known;
        }
    }
}
