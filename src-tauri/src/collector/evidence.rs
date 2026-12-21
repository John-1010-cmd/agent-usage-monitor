use crate::{
    codex,
    json_object::Object,
    kimi::{self, SyncError, valid_identifier},
    monitor::{ResponseKey, Signal, SignalKind, Tool},
};
use chrono::DateTime;
use serde::Deserialize;
use std::io;

#[derive(Deserialize)]
struct Proof {
    session: String,
    agent: String,
    response: String,
}
#[derive(Deserialize)]
struct Fields {
    id: Option<String>,
    model: Option<String>,
}
#[derive(Deserialize)]
struct Record {
    alpha: Object<Proof>,
    #[serde(rename = "type")]
    kind: String,
    timestamp: Option<String>,
    count: Option<u64>,
    model: Option<String>,
    payload: Option<Object<Fields>>,
    response: Option<Object<Fields>>,
}
impl Record {
    fn parse(bytes: &[u8]) -> Option<Self> {
        let Object(record) = serde_json::from_slice::<Object<Self>>(bytes).ok()?;
        let key = &record.alpha.0;
        (valid_identifier(&key.session)
            && valid_identifier(&key.agent)
            && valid_identifier(&key.response))
        .then_some(record)
    }
    fn signal(&self, source: Tool, observed_ms: i64) -> Option<Signal> {
        let (kind, model) = match (source, self.kind.as_str()) {
            (_, "alpha.count") => (SignalKind::Count(self.count?), self.model.as_ref()),
            (_, "alpha.active") => (SignalKind::Active, self.model.as_ref()),
            (_, "alpha.noCounter") => (SignalKind::NoCounter, self.model.as_ref()),
            (_, "alpha.cancel") => (SignalKind::Cancel, self.model.as_ref()),
            (Tool::Kimi, "step.end") => (SignalKind::End, self.payload.as_ref()?.0.model.as_ref()),
            (Tool::Codex, "response.completed") => {
                (SignalKind::End, self.response.as_ref()?.0.model.as_ref())
            }
            _ => return None,
        };
        let proof = &self.alpha.0;
        Some(Signal {
            key: ResponseKey {
                source,
                session: proof.session.clone(),
                agent: proof.agent.clone(),
                response: proof.response.clone(),
            },
            kind,
            model: model
                .filter(|m| crate::monitor::displayable_model(m))
                .cloned(),
            source_ms: DateTime::parse_from_rfc3339(self.timestamp.as_deref()?)
                .ok()?
                .timestamp_millis(),
            observed_ms,
        })
    }
}

pub(crate) struct Evidence {
    pub(super) observed: Option<i64>,
    pub(super) cancellations_only: bool,
    pub(super) signals: Vec<Signal>,
}
impl Evidence {
    fn stage(&mut self, record: &Record, source: Tool) {
        if let Some(now) = self.observed
            && (!self.cancellations_only || record.kind == "alpha.cancel")
            && let Some(signal) = record.signal(source, now)
        {
            self.signals.push(signal);
        }
    }
    pub(crate) fn kimi(&mut self, bytes: &[u8]) -> Option<kimi::Binding> {
        let record = Record::parse(bytes)?;
        self.stage(&record, Tool::Kimi);
        let proof = record.alpha.0;
        Some(kimi::Binding::Independent(kimi::Identity {
            key: proof.response,
            session: proof.session,
            agent: Some(proof.agent),
            parent_agent: None,
        }))
    }
    pub(crate) fn codex(
        &mut self,
        text: &str,
        thread: Option<&str>,
    ) -> Result<Option<codex::Binding>, SyncError> {
        let invalid = || SyncError::Input(io::ErrorKind::InvalidData.into());
        let record = Record::parse(text.as_bytes()).ok_or_else(invalid)?;
        let proof = &record.alpha.0;
        let session = if record.kind == "session_meta" {
            record.payload.as_ref().and_then(|p| p.0.id.as_deref())
        } else {
            thread
        };
        if session != Some(&proof.session) {
            return Err(invalid());
        }
        let terminal = record.kind == "response.completed";
        if terminal
            && record.response.as_ref().and_then(|p| p.0.id.as_deref()) != Some(&proof.response)
        {
            return Err(invalid());
        }
        self.stage(&record, Tool::Codex);
        Ok(terminal.then_some(codex::Binding::Response))
    }
}
