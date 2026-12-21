use super::{
    Key, Object, Record, Report, ResponseKeys, Step, Tool, Usage, Witness,
    follow::{Kind, Mark},
    present,
};
use serde::{Deserialize, Serialize};

/// Partition rejected rows only. No error string, dynamic field, identifier or
/// partial measurement from these probes enters the report or response keys.
#[derive(Default, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Shape {
    envelope: u32,
    other_type: u32,
    event: u32,
    step_usage: u32,
    hint_usage: u32,
    other_fields: u32,
}

impl Shape {
    pub(super) fn add(&mut self, line: &[u8]) {
        #[derive(Deserialize)]
        struct Type {
            #[serde(rename = "type")]
            kind: String,
        }
        #[derive(Deserialize)]
        struct Event<T> {
            #[serde(rename = "event")]
            _event: Object<T>,
        }
        #[derive(Deserialize)]
        struct Meter {
            #[serde(rename = "usage")]
            _usage: Option<Object<Usage>>,
        }
        let Ok(Object(tag)) = serde_json::from_slice::<Object<Type>>(line) else {
            self.envelope += 1;
            return;
        };
        match tag.kind.as_str() {
            "context.append_loop_event" => {
                if serde_json::from_slice::<Object<Event<Type>>>(line).is_err() {
                    self.event += 1;
                } else if serde_json::from_slice::<Object<Event<Meter>>>(line).is_err() {
                    self.step_usage += 1;
                } else {
                    self.other_fields += 1;
                }
            }
            "usage.record" if serde_json::from_slice::<Object<Meter>>(line).is_err() => {
                self.hint_usage += 1;
            }
            "usage.record" => self.other_fields += 1,
            _ => self.other_type += 1,
        }
    }
}

#[derive(Default, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Kimi {
    pub starts: u32,
    pub terminal_times: u32,
    pub duration_fields: u32,
    pub usage_records: u32,
    pub hint_times: u32,
    pub hint_turns: u32,
    pub hint_messages: u32,
    pub hint_keys: u32,
    pub shared_step_keys: u32,
    pub terminal_meters: Buckets,
    pub hint_meters: Buckets,
}

#[derive(Default, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Buckets {
    pub records: u32,
    pub complete_core: u32,
    pub read_above_other: u32,
    pub write_fields: u32,
    pub positive_writes: u32,
    pub creation_fields: u32,
    pub positive_creations: u32,
    pub both_names: u32,
}
impl Buckets {
    pub(super) fn add(&mut self, usage: &Usage) {
        self.records += 1;
        self.complete_core += u32::from(
            usage.input_other.is_some()
                && usage.input_cache_read.is_some()
                && usage.output.is_some(),
        );
        self.read_above_other += u32::from(
            usage
                .input_cache_read
                .zip(usage.input_other)
                .is_some_and(|(read, other)| read > other),
        );
        self.write_fields += u32::from(usage.input_cache_write.is_some());
        self.positive_writes += u32::from(usage.input_cache_write.is_some_and(|n| n > 0));
        self.creation_fields += u32::from(usage.input_cache_creation.is_some());
        self.positive_creations += u32::from(usage.input_cache_creation.is_some_and(|n| n > 0));
        self.both_names +=
            u32::from(usage.input_cache_creation.is_some() && usage.input_cache_write.is_some());
    }
}

impl Report {
    pub(super) fn kimi(
        &mut self,
        line: &[u8],
        keys: &mut ResponseKeys,
    ) -> Result<Vec<Mark>, serde_json::Error> {
        let Object(record) = serde_json::from_slice::<Object<Record>>(line)?;
        let coverage = self.kimi.get_or_insert_default();
        let source_ms = record
            .time
            .filter(|time| (946684800000..4102444800000).contains(time))
            .map(|time| time as i64);
        if record.kind == "usage.record" {
            let id = step_key([
                &record.agent_id,
                &record.turn_id,
                &record.message_id,
                &record.uuid,
            ]);
            let id = scoped(id, &record.session_id);
            coverage.usage_records += 1;
            coverage.hint_times += u32::from(source_ms.is_some());
            coverage.hint_turns += u32::from(present(&record.turn_id));
            coverage.hint_messages += u32::from(present(&record.message_id));
            if let Some(Object(usage)) = &record.usage {
                coverage.hint_meters.add(usage);
            }
            if present(&record.model) {
                self.model_hints += 1;
                if let Some(key) = id {
                    coverage.hint_keys += 1;
                    keys.hints.insert(key);
                }
            }
            return Ok(vec![Mark {
                kind: Kind::UsageRecord,
                id,
                source_ms,
                output: record.usage.and_then(|Object(u)| u.output),
            }]);
        }
        let ("context.append_loop_event", Some(Object(step))) =
            (record.kind.as_str(), record.event)
        else {
            return Ok(Vec::new());
        };
        let kind = match step.kind.as_str() {
            "step.begin" => Kind::StepBegin,
            "step.end" => Kind::StepEnd,
            _ if step.usage.is_some() => Kind::LoopUsage,
            _ => return Ok(Vec::new()),
        };
        let id = step_key([
            &record.agent_id,
            &step.turn_id,
            &step.message_id,
            &step.uuid,
        ]);
        if let Some(witnesses) = &mut keys.witnesses {
            let context = agent_key(&record.session_id, &record.agent_id);
            if let Some(node) = context {
                witnesses.push(Witness::Context {
                    node,
                    parent: agent_key(&record.session_id, &record.parent_agent_id),
                });
            }
            if kind == Kind::StepEnd {
                witnesses.push(step.receipt(id, context));
            }
        }
        let id = scoped(id, &record.session_id);
        coverage.starts += u32::from(kind == Kind::StepBegin);
        if kind == Kind::StepEnd {
            self.terminals += 1;
            coverage.terminal_times += u32::from(source_ms.is_some());
            if let Some(key) = id {
                self.with_identity += 1;
                keys.steps.insert(key);
                self.distinct_step_keys = keys.steps.len() as u32;
            }
            coverage.duration_fields += u32::from(step.llm_stream_duration_ms.is_some());
            self.stream_durations +=
                u32::from(step.llm_stream_duration_ms.is_some_and(|n| n >= 100));
            self.with_model += u32::from(present(&step.model));
            if let Some(Object(u)) = &step.usage {
                coverage.terminal_meters.add(u);
                self.input_other += u32::from(u.input_other.is_some());
                self.cache_read += u32::from(u.input_cache_read.is_some());
                self.cache_write += u32::from(u.input_cache_write.is_some());
                self.cache_creation += u32::from(u.input_cache_creation.is_some());
                self.output += u32::from(u.output.is_some());
            }
        }
        Ok(vec![Mark {
            kind,
            id,
            source_ms,
            output: step.usage.and_then(|Object(u)| u.output),
        }])
    }
}

fn scoped(key: Option<Key>, session: &Option<String>) -> Option<Key> {
    use sha2::{Digest, Sha256};
    let Some(session) = session.as_deref().filter(|s| !s.trim().is_empty()) else {
        return key;
    };
    Some(
        Sha256::new()
            .chain_update(key?)
            .chain_update(session)
            .finalize()
            .into(),
    )
}

fn agent_key(session: &Option<String>, agent: &Option<String>) -> Option<Key> {
    let session = session.as_deref().filter(|s| !s.trim().is_empty())?;
    let agent = agent.as_deref().filter(|s| !s.trim().is_empty())?;
    Some(crate::monitor::identity_digest(
        Tool::Kimi,
        &[session, agent],
    ))
}

impl Step {
    fn receipt(&self, key: Option<Key>, context: Option<Key>) -> Witness {
        let field = |value: &Option<String>| {
            value
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .map(|s| crate::monitor::identity_digest(Tool::Kimi, &[s]))
        };
        let values = self.usage.as_ref().map_or([None; 5], |Object(usage)| {
            [
                usage.input_other,
                usage.input_cache_read,
                usage.output,
                usage.input_cache_write,
                usage.input_cache_creation,
            ]
        });
        Witness::Receipt {
            key,
            context,
            turn: field(&self.turn_id),
            model: field(&self.model),
            values,
            duration: self.llm_stream_duration_ms,
        }
    }
}

fn step_key(fields: [&Option<String>; 4]) -> Option<[u8; 32]> {
    let [Some(agent), Some(turn), Some(message), Some(uuid)] =
        fields.map(|s| s.as_deref().filter(|s| !s.trim().is_empty()))
    else {
        return None;
    };
    Some(crate::monitor::identity_digest(
        crate::monitor::Tool::Kimi,
        &[agent, turn, message, uuid],
    ))
}
