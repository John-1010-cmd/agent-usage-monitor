use super::{ReadError, Usage, unavailable};
use crate::{
    kimi::Measurement,
    ledger::{dashboard_read::read_cost, decode_optional, decode_text},
    monitor::{Model, Row, Tool, displayable_model, mark},
    pricing::{Decimal, Tokens},
};
use std::collections::HashMap;

pub(super) const EVENTS: &str =
    "SELECT e.tokens, e.occurred_at_ms, s.terminal, e.source, e.raw_model, e.charge,
        e.first_ingest_seq, e.session, COALESCE(s.agent,t.agent), e.event_key, t.fallback
    FROM usage_events e INDEXED BY usage_events_time
    LEFT JOIN kimi_steps s ON e.source='kimi' AND e.event_key=s.step_key AND e.response=s.step_key
        AND e.session=s.session AND e.first_ingest_seq=s.booked_seq AND s.conflicted=0
    LEFT JOIN kimi_turns t ON e.source='kimi' AND e.event_key=t.turn_key AND e.response IS NULL
        AND e.session=t.session AND e.first_ingest_seq=t.booked_seq AND t.fallback_conflict=0
    WHERE e.source IN ('kimi','codex','claude','antigravity_app','antigravity_ide') AND e.occurred_at_ms>=?1
        AND e.occurred_at_ms<?2 AND e.first_ingest_seq<=?3
    ORDER BY e.occurred_at_ms DESC, e.source, e.event_key";

pub(super) fn model(row: &rusqlite::Row<'_>) -> Result<Model, ReadError> {
    let source = match row.get::<_, String>(3).map_err(unavailable)?.as_str() {
        "kimi" => Tool::Kimi,
        "codex" => Tool::Codex,
        "claude" => Tool::Claude,
        "antigravity_app" => Tool::AntigravityApp,
        "antigravity_ide" => Tool::AntigravityIde,
        _ => return Err(ReadError::LedgerUnavailable),
    };
    let name = row
        .get::<_, Option<String>>(4)
        .map_err(unavailable)?
        .filter(|s| displayable_model(s));
    Ok(Model { source, name })
}

pub(super) struct Event {
    pub time: i64,
    pub usage: Usage,
    step: Option<Measurement>,
}
// Per query, reuse only pure decoding of byte-identical metering fields.
#[derive(Default)]
pub(super) struct Decoder {
    tokens: HashMap<String, Tokens>,
    costs: HashMap<String, Decimal>,
}
fn decoded<T: Clone>(
    cache: &mut HashMap<String, T>,
    text: &str,
    parse: impl FnOnce(&str) -> Result<T, ReadError>,
) -> Result<T, ReadError> {
    if text.len() > 256 {
        return parse(text);
    }
    if let Some(previous) = cache.get(text) {
        return Ok(previous.clone());
    }
    let value = parse(text)?;
    if cache.len() < 256 {
        cache.insert(text.to_owned(), value.clone());
    }
    Ok(value)
}
impl Decoder {
    pub fn read(&mut self, row: &rusqlite::Row<'_>) -> Result<Event, ReadError> {
        let text = row
            .get_ref(0)
            .map_err(unavailable)?
            .as_str()
            .map_err(unavailable)?;
        let tokens = decoded(&mut self.tokens, text, |s| {
            decode_text(0, s).map_err(unavailable)
        })?;
        let time: i64 = row.get(1).map_err(unavailable)?;
        let step: Option<Measurement> = decode_optional(row, 2).map_err(unavailable)?;
        let step = step.filter(|s| s.tokens == tokens && s.occurred_at_ms == Some(time));
        let generation = step.as_ref().and_then(|s| s.generation_ms);
        let cost = row
            .get_ref(5)
            .map_err(unavailable)?
            .as_str_or_null()
            .map_err(unavailable)?
            .map(|s| decoded(&mut self.costs, s, read_cost))
            .transpose()?;
        let usage = Usage::new(tokens, cost, generation)?;
        Ok(Event { time, usage, step })
    }
}
impl Event {
    pub fn detail(&self, row: &rusqlite::Row<'_>, model: &Model) -> Result<Row, ReadError> {
        let id: i64 = row.get(6).map_err(unavailable)?;
        let session: Option<String> = row.get(7).map_err(unavailable)?;
        let agent: Option<String> = row.get(8).map_err(unavailable)?;
        let fallback: Option<Measurement> = decode_optional(row, 10).map_err(unavailable)?;
        let owned = self.step.is_some()
            || fallback.is_some_and(|m| {
                m.tokens == self.usage.tokens && m.occurred_at_ms == Some(self.time)
            });
        let source = model.source;
        let tokens = &self.usage.tokens;
        let count = |n: u64| n.to_string();
        Ok(Row {
            id: id.to_string(),
            source,
            occurred_at_ms: self.time,
            session_mark: session.as_deref().map(|s| mark(source, &[s])),
            agent_mark: session
                .as_deref()
                .zip(agent.as_deref())
                .filter(|_| owned)
                .map(|(s, a)| mark(source, &[s, a])),
            raw_model: model.name.clone(),
            known_tokens: self.usage.known.map(count),
            tokens_complete: self.usage.complete,
            new_input: tokens.new_input.map(count),
            output: tokens.output.map(count),
            cache_read: tokens.cache_read.map(count),
            cache_write: tokens.cache_write.map(count),
            cost_usd: self.usage.cost.map(Decimal::render),
            generation_ms: self.usage.generation.map(count),
            ttft_ms: self.step.as_ref().and_then(|s| s.ttft_ms).map(count),
        })
    }
}
