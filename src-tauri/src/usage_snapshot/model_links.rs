//! File-local Kimi model joins. A step coordinate is evidence about the
//! model of an existing terminal, never a new meter or a deduplication key.
use super::{
    Group, Key, Kimi, Object, Tool, agree, identity_digest, label, model_label, valid_identifier,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Default, PartialEq, Eq, Clone, Serialize, Deserialize)]
pub(super) enum Hint {
    #[default]
    Missing,
    Requested(String),
    AmbiguousRequest,
    Reported(String),
    Ambiguous,
}

impl Hint {
    pub(super) fn merge(&mut self, incoming: Self) {
        use Hint::*;
        if *self == incoming {
            return;
        }
        match (&*self, &incoming) {
            (_, Missing) | (Reported(_), Requested(_) | AmbiguousRequest) => (),
            (Missing, _) | (Requested(_) | AmbiguousRequest, Reported(_)) => *self = incoming,
            (Requested(_) | AmbiguousRequest, Requested(_) | AmbiguousRequest) => {
                *self = AmbiguousRequest
            }
            _ => *self = Ambiguous,
        }
    }

    pub(super) fn display(self) -> Option<String> {
        match self {
            Self::Reported(model) => Some(model),
            Self::Requested(model) => Some(format!("requested-{model}")),
            Self::Missing | Self::Ambiguous | Self::AmbiguousRequest => None,
        }
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct Coordinate {
    target: Option<Key>,
    session: Option<Key>,
    hint: Hint,
    conflict: bool,
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub(super) struct Links {
    // Both directions must be unambiguous. Replaying an identical terminal
    // does not turn one step into two different steps.
    #[serde(with = "crate::usage_snapshot::keyed")]
    positions: BTreeMap<Key, Coordinate>,
    #[serde(with = "crate::usage_snapshot::keyed")]
    targets: BTreeMap<Key, Option<Key>>,
}

#[derive(Deserialize)]
struct Terminal {
    event: Object<Ordinal>,
}
#[derive(Deserialize)]
struct Ordinal {
    step: u64,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct End {
    turn_id: Turn,
    model_steps: Vec<Object<ModelStep>>,
}
#[derive(Deserialize)]
#[serde(untagged)]
enum Turn {
    Number(u64),
    Text(String),
}
#[derive(Deserialize)]
struct ModelStep {
    step: u64,
    model: Option<String>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Request {
    kind: String,
    turn_step: String,
    model: Option<String>,
}

fn position(agent: &str, turn: &str, step: u64) -> Key {
    identity_digest(Tool::Kimi, &[agent, turn, &step.to_string()])
}

impl Links {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    pub(super) fn cache_weight(&self) -> usize {
        self.positions.len() + self.targets.len()
    }

    pub(super) fn terminal(&mut self, agent: &str, turn: &str, id: Key, line: &[u8]) {
        let Ok(Object(t)) = serde_json::from_slice::<Object<Terminal>>(line) else {
            return;
        };
        let step = t.event.0.step;
        if step == 0 {
            return;
        }
        let key = position(agent, turn, step);
        let item = self.positions.entry(key).or_default();
        item.conflict |= !agree(&mut item.target, Some(id));
        self.targets
            .entry(id)
            .and_modify(|v| {
                if *v != Some(key) {
                    *v = None;
                }
            })
            .or_insert(Some(key));
    }

    pub(super) fn hint(&mut self, row: &Kimi, line: &[u8]) {
        let Some(agent) = row.agent_id.as_deref().filter(|v| valid_identifier(v)) else {
            return;
        };
        let session = row.session_id.as_deref().filter(|s| !s.is_empty());
        if row.event.is_some() || session.is_some_and(|s| !valid_identifier(s)) {
            return;
        }
        let session = label(Tool::Kimi, session);
        if row.kind == "turn.ended" {
            let Ok(Object(end)) = serde_json::from_slice::<Object<End>>(line) else {
                return;
            };
            let turn = match end.turn_id {
                Turn::Number(t) => t.to_string(),
                Turn::Text(t) if valid_identifier(&t) => t,
                _ => return,
            };
            for Object(s) in end.model_steps {
                if s.step != 0 {
                    self.mark(position(agent, &turn, s.step), session, s.model, false);
                }
            }
        } else if row.kind == "llm.request" {
            let Ok(Object(request)) = serde_json::from_slice::<Object<Request>>(line) else {
                return;
            };
            // Older loop requests carry a single "turn.step" string. A
            // profile default, usage.record or replyModel is not step-bound.
            if request.kind != "loop" {
                return;
            }
            let Some((turn, step)) = request.turn_step.split_once('.') else {
                return;
            };
            let (Ok(t), Ok(s)) = (turn.parse::<u64>(), step.parse::<u64>()) else {
                return;
            };
            if s > 0 && t.to_string() == turn && s.to_string() == step {
                self.mark(position(agent, turn, s), session, request.model, true);
            }
        }
    }

    fn mark(&mut self, key: Key, session: Option<Key>, raw: Option<String>, requested: bool) {
        let item = self.positions.entry(key).or_default();
        item.conflict |= !agree(&mut item.session, session);
        let name = raw.as_deref().and_then(model_label);
        item.hint.merge(if requested {
            name.map_or(Hint::AmbiguousRequest, Hint::Requested)
        } else {
            name.map_or(Hint::Ambiguous, Hint::Reported)
        });
    }

    pub(super) fn apply(self, session: Option<Key>, groups: &mut BTreeMap<Key, Group>) {
        for (id, pos) in self.targets {
            let Some(group) = groups.get_mut(&id) else {
                continue;
            };
            let Some(key) = pos else {
                group.fallback = Hint::Ambiguous;
                continue;
            };
            if let Some(item) = self.positions.get(&key) {
                group.fallback =
                    if item.conflict || (item.session.is_some() && item.session != session) {
                        Hint::Ambiguous
                    } else {
                        item.hint.clone()
                    };
            }
        }
    }
}
