//! Codex Desktop response throughput, including the wait for first output.
//! A file-local clock records the last request boundary before generation.
//! Only a subsequent, matching single-response counter confirms the sample.
//! Timing cannot create a meter, change its identity or repair missing usage.
use super::{
    Group, Key, Object, Projection, Stamp, Tool, Usage, agree, event_time, identity_digest,
    valid_identifier,
};
use serde::{Deserialize, Deserializer, Serialize, de::Visitor};
use std::fmt;

#[derive(Clone, Default, Serialize, Deserialize)]
pub(super) struct Clock {
    turn: Option<Key>,
    boundary: Option<i64>,
    last: Option<i64>,
    locked: bool,
    output: bool,
    response: Option<Key>,
    // Even an untimed response can have an outstanding token_count.
    pending: Option<(Key, Option<u64>)>,
    // Once confirmations overlap, equal counters cannot establish identity.
    // Require explicit response IDs for the remainder of this turn.
    require_id: bool,
}

#[derive(Deserialize)]
struct Row {
    timestamp: Stamp,
    payload: Object<Marker>,
}

#[derive(Deserialize)]
struct Marker {
    thread_id: Option<String>,
    session_id: Option<String>,
    turn_id: Option<String>,
    response_id: Option<String>,
    role: Option<String>,
    status: Option<String>,
    started_at_ms: Option<i64>,
    item: Option<Object<Item>>,
    info: Option<Object<Counter>>,
}

#[derive(Deserialize)]
struct Item {
    #[serde(rename = "type")]
    kind: String,
}

#[derive(Deserialize)]
struct Counter {
    last_token_usage: Object<Usage>,
}

// No message text is retained. Only inspect assistant output, and avoid
// allocating a second copy of its body to distinguish an empty completion.
#[derive(Deserialize)]
struct Message {
    payload: Object<Body>,
}
#[derive(Deserialize)]
struct Body {
    content: Vec<Object<Part>>,
}
#[derive(Deserialize)]
struct Part {
    #[serde(rename = "type")]
    kind: String,
    text: Option<Nonempty>,
}
struct Nonempty(bool);
impl<'de> Deserialize<'de> for Nonempty {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct Length;
        impl Visitor<'_> for Length {
            type Value = Nonempty;
            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a text fragment")
            }
            fn visit_str<E>(self, text: &str) -> Result<Self::Value, E> {
                Ok(Nonempty(!text.is_empty()))
            }
        }
        d.deserialize_str(Length)
    }
}

fn key(text: &str) -> Option<Key> {
    valid_identifier(text).then(|| identity_digest(Tool::Codex, &[text]))
}

impl Projection {
    pub(super) fn observe_codex_frame(&mut self, tag: &str, kind: Option<&str>, line: &[u8]) {
        let kind = kind.unwrap_or("");
        match tag {
            "turn_context" => {}
            "event_msg"
                if matches!(
                    kind,
                    "task_started"
                        | "user_message"
                        | "token_count"
                        | "item_started"
                        | "item_completed"
                ) => {}
            "response_item"
                if matches!(kind, "reasoning" | "message")
                    || kind.ends_with("_call")
                    || kind.ends_with("_output") => {}
            "token_usage_record" | "compacted" | "session_meta" | "response.completed" => {
                self.codex_clock = Clock::default();
                return;
            }
            "event_msg"
                if matches!(
                    kind,
                    "" | "task_complete" | "turn_aborted" | "error" | "context_compacted"
                ) =>
            {
                self.codex_clock = Clock::default();
                return;
            }
            _ => return,
        }
        if self.observe_boundary(tag, kind, line).is_none() {
            self.codex_clock = Clock::default();
        }
    }

    fn observe_boundary(&mut self, tag: &str, kind: &str, line: &[u8]) -> Option<()> {
        let thread = self.session?;
        let session = self.owner.map_or(thread, |o| o.session);
        let Object(row) = serde_json::from_slice::<Object<Row>>(line).ok()?;
        let at = event_time(Tool::Codex, Some(row.timestamp))?;
        let Object(m) = row.payload;
        if m.thread_id
            .as_deref()
            .is_some_and(|id| key(id) != Some(thread))
            || m.session_id
                .as_deref()
                .is_some_and(|id| key(id) != Some(session))
        {
            return None;
        }
        let c = &mut self.codex_clock;
        let turn = match m.turn_id.as_deref() {
            Some(id) => Some(key(id)?),
            None => None,
        };
        if c.last.is_some_and(|t| t > at) {
            return None;
        }
        if tag == "turn_context" || kind == "task_started" {
            let same_turn = turn.is_none() || c.turn == turn;
            if same_turn && c.locked {
                // A second start after output has begun cannot safely
                // delimit this response. Never time just its trailing item.
                c.boundary = None;
                c.last = Some(at);
                return Some(());
            }
            let active = c
                .turn
                .filter(|_| tag == "turn_context" && !c.locked && c.pending.is_none());
            *c = Clock {
                turn: turn.or(active),
                boundary: Some(at),
                last: Some(at),
                require_id: same_turn && (c.require_id || c.pending.is_some()),
                ..Clock::default()
            };
            return Some(());
        }
        if c.turn.is_none() || (turn.is_some() && turn != c.turn) {
            return None;
        }
        c.last = Some(at);
        if kind == "token_count" {
            if let Some((id, ms)) = c.pending {
                if c.require_id && m.response_id.as_deref().and_then(key) != Some(id) {
                    return Some(());
                }
                c.pending = None;
                let group = self.groups.get_mut(&id)?;
                let confirmed = m.info?.0.last_token_usage.0.checked()?;
                if m.response_id.as_deref().is_some_and(|r| key(r) != Some(id))
                    || Some(confirmed) != group.values
                {
                    group.estimate_conflict = true;
                    return None;
                }
                group.estimate_conflict |= !agree(&mut group.estimate_ms, ms);
            }
            // A counter can be delayed by tool execution or be a repeated
            // quota update. It never supplies either edge of an estimate.
            return Some(());
        }
        if kind == "user_message"
            || kind.ends_with("_output")
            || (kind == "message" && m.role.as_deref() != Some("assistant"))
        {
            if !c.locked {
                c.boundary = Some(at);
            }
            return Some(());
        }
        if tag == "event_msg" {
            let item = m.item?.0;
            if !matches!(item.kind.as_str(), "Reasoning" | "Plan" | "AgentMessage") {
                return Some(());
            }
            if let Some(start) = m.started_at_ms
                && (start < c.boundary? || start > at)
            {
                return None;
            }
        } else if kind == "message" {
            if m.status.as_deref().is_some_and(|s| s != "completed") {
                return None;
            }
            let Object(msg) = serde_json::from_slice::<Object<Message>>(line).ok()?;
            c.output |= msg.payload.0.content.iter().any(|Object(part)| {
                part.kind == "output_text" && part.text.as_ref().is_some_and(|text| text.0)
            });
        } else {
            c.output = true; // reasoning or generated tool arguments
        }
        if let Some(id) = m.response_id.as_deref()
            && !agree(&mut c.response, Some(key(id)?))
        {
            return None;
        }
        // A parallel tool result arriving after this point cannot move the
        // start forward and artificially increase the observed rate.
        c.locked = true;
        Some(())
    }
}

impl Clock {
    pub(super) fn end_response(self, id: Key, turn: Key, at: i64, group: &Group) -> Self {
        if group.conflict || group.primary != 1 || self.last.is_some_and(|t| t > at) {
            return Self::default();
        }
        let eligible =
            self.output && self.turn == Some(turn) && self.response.is_none_or(|r| r == id);
        let ms = self
            .boundary
            .filter(|&start| eligible && at > start)
            .map(|start| (at - start) as u64);
        Self {
            turn: Some(turn),
            boundary: Some(at),
            last: Some(at),
            pending: Some((id, ms)),
            require_id: self.require_id || self.pending.is_some(),
            ..Self::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{History, Report, Source};
    use serde_json::{Value, json};

    fn row(second: u8, tag: &str, payload: Value) -> Value {
        json!({"timestamp":format!("2026-02-01T00:00:{second:02}Z"), "type":tag,"payload":payload})
    }

    fn usage() -> Value {
        json!({"input_tokens":400,"cached_input_tokens":100,"output_tokens":200,
            "reasoning_output_tokens":40,"total_tokens":600})
    }

    fn record(at: u8, id: &str) -> Value {
        row(
            at,
            "token_usage_record",
            json!({"response_id":id,"thread_id":"private-thread",
            "session_id":"private-thread","turn_id":"private-turn","model":"gpt-6.3-astra",
            "usage":usage()}),
        )
    }

    fn confirm(at: u8) -> Value {
        row(
            at,
            "event_msg",
            json!({"type":"token_count","info":{"last_token_usage":usage()}}),
        )
    }

    fn sequence() -> Vec<Value> {
        vec![
            row(
                0,
                "session_meta",
                json!({"id":"private-thread","source":"desktop"}),
            ),
            row(1, "turn_context", json!({"turn_id":"private-turn"})),
            row(
                3,
                "response_item",
                json!({"type":"function_call","call_id":"private-a"}),
            ),
            row(
                4,
                "response_item",
                json!({"type":"function_call_output","call_id":"private-a"}),
            ),
            record(6, "private-response"),
            row(
                15,
                "response_item",
                json!({"type":"function_call_output","call_id":"private-b"}),
            ),
            confirm(15),
            row(
                17,
                "response_item",
                json!({"type":"message","role":"assistant",
                "content":[{"type":"output_text","text":"private-body"}]}),
            ),
            record(19, "private-next"),
            confirm(19),
        ]
    }

    fn history(files: &[&[Value]]) -> Report {
        let mut history = History::new(Source::Codex).unwrap();
        for rows in files {
            let mut stage = history.full_stage(None);
            for row in *rows {
                stage.push(row.to_string().as_bytes());
            }
            history.commit(stage);
        }
        history.finish()
    }

    #[test]
    fn pairs_each_response_and_freezes_start_during_parallel_tools() {
        let rows = sequence();
        let report = history(&[&rows, &rows]);
        assert_eq!(report.eligible_keys, 2);
        assert_eq!(report.fields[2].sum, Some(400));
        let (buckets, events) = report.breakdown.into_parts();
        let timing = buckets[0].estimate.as_ref().unwrap();
        assert_eq!(timing.timed, 2);
        assert_eq!(timing.tokens, "400");
        assert_eq!(timing.ms, "9000");
        assert_eq!(timing.peak_tenths.as_deref(), Some("500"));
        assert!(
            events
                .iter()
                .all(|e| e.generation_ms.is_none() && e.first_ms.is_none())
        );
        assert!(
            events
                .iter()
                .all(|e| e.estimate.is_some() && e.multi_response_turn)
        );
        assert!(
            !serde_json::to_string(&(buckets, events))
                .unwrap()
                .contains("private-")
        );
    }

    #[test]
    fn counter_mismatch_or_missing_confirmation_keeps_tokens_only() {
        let rows = sequence();
        for (index, key, value) in [
            (2, "response_id", json!("other")),
            (2, "thread_id", json!("other")),
            (2, "turn_id", json!("other")),
            (4, "warmup", json!(true)),
            (4, "resample_count", json!(1)),
            (4, "status", json!("cancelled")),
            (4, "turn_id", json!("other")),
            (6, "info", json!(null)),
            (6, "response_id", json!("other")),
            (6, "turn_id", json!("other")),
        ] {
            let mut input = rows[..7].to_vec();
            input[index]["payload"][key] = value;
            let r = history(&[&input]);
            assert_eq!(r.fields[2].sum, Some(200));
            assert!(r.breakdown.rows()[0].estimate.is_none(), "{index} {key}");
        }
        let mut changed = rows[..7].to_vec();
        changed[6]["payload"]["info"]["last_token_usage"]["reasoning_output_tokens"] = json!(39);
        for input in [&rows[..6], &changed[..]] {
            let r = history(&[input]);
            assert_eq!(r.fields[2].sum, Some(200));
            assert!(r.breakdown.rows()[0].estimate.is_none());
        }
    }

    #[test]
    fn cancellation_malformed_lines_and_replay_disagreement_invalidate_clocks() {
        let rows = sequence();
        for gap in [
            json!(null),
            row(4, "event_msg", json!({"type":"turn_aborted"})),
            row(3, "response_item", json!({"type":"reasoning"})),
        ] {
            let mut input = rows[..7].to_vec();
            input.insert(4, gap);
            let r = history(&[&input]);
            assert_eq!(r.fields[2].sum, Some(200));
            assert!(r.breakdown.rows()[0].estimate.is_none());
        }
        let mut copy = rows[..7].to_vec();
        copy[1] = row(
            2,
            "event_msg",
            json!({"type":"task_started","turn_id":"private-turn"}),
        );
        let r = history(&[&rows[..7], &copy]);
        assert_eq!(r.fields[2].sum, Some(200));
        assert!(r.breakdown.rows()[0].estimate.is_none());
    }

    #[test]
    fn overlapping_identical_counters_require_explicit_response_identity() {
        let mut rows = sequence();
        rows.remove(6); // The first receipt is still outstanding when B completes.
        rows.push(confirm(20));
        let r = history(&[&rows]);
        assert_eq!(r.fields[2].sum, Some(400));
        assert!(r.breakdown.rows()[0].estimate.is_none());
        rows[9]["payload"]["response_id"] = json!("private-next");
        let r = history(&[&rows]);
        let (_, events) = r.breakdown.into_parts();
        assert_eq!(events.iter().filter(|e| e.estimate.is_some()).count(), 1);
        assert!(
            events
                .iter()
                .any(|e| e.estimate.as_ref().is_some_and(|s| s.ms == "4000"))
        );
        // Even when A has no timing of its own it can emit that late counter.
        rows.remove(9);
        rows.remove(2);
        assert!(history(&[&rows]).breakdown.rows()[0].estimate.is_none());
        // A fresh identified turn can start collecting unkeyed counters again.
        let mut next = record(25, "private-third");
        next["payload"]["turn_id"] = json!("new-turn");
        rows.extend([
            row(21, "turn_context", json!({"turn_id":"new-turn"})),
            row(22, "response_item", json!({"type":"reasoning"})),
            next,
            confirm(26),
        ]);
        let b = history(&[&rows]).breakdown.rows();
        assert_eq!(b[0].estimate.as_ref().unwrap().timed, 1);
    }

    #[test]
    fn terminal_events_with_meters_and_missing_payload_invalidate_pending_estimates() {
        for gap in [
            row(
                9,
                "event_msg",
                json!({"type":"turn_aborted","token_usage":usage()}),
            ),
            row(
                9,
                "event_msg",
                json!({"type":"task_complete","token_usage":usage()}),
            ),
            row(9, "event_msg", json!({"type":"error","usage":usage()})),
            row(9, "event_msg", json!({})),
            json!({"type":"event_msg"}),
            json!({"type":"turn_context"}),
            json!({"type":"compacted"}),
        ] {
            let mut rows = sequence()[..7].to_vec();
            rows.insert(5, gap);
            let r = history(&[&rows]);
            assert_eq!(r.fields[2].sum, Some(200));
            assert!(r.breakdown.rows()[0].estimate.is_none());
        }
    }

    #[test]
    fn repeated_starts_and_reversed_contexts_cannot_shorten_a_locked_response() {
        for restart in [
            row(5, "turn_context", json!({"turn_id":"private-turn"})),
            row(
                5,
                "event_msg",
                json!({"type":"task_started","turn_id":"private-turn"}),
            ),
            row(2, "turn_context", json!({"turn_id":"private-turn"})),
        ] {
            let mut rows = sequence()[..7].to_vec();
            rows.insert(4, restart);
            rows.insert(5, row(5, "response_item", json!({"type":"reasoning"})));
            let r = history(&[&rows]);
            assert_eq!(r.fields[2].sum, Some(200));
            assert!(r.breakdown.rows()[0].estimate.is_none());
        }
        let mut rows = sequence()[..7].to_vec();
        rows.extend_from_within(1..);
        rows[7] = row(2, "turn_context", json!({"turn_id":"private-turn"}));
        let r = history(&[&rows]);
        assert_eq!(r.fields[2].sum, Some(200));
        assert!(r.breakdown.rows()[0].estimate.is_none());
    }

    #[test]
    fn unsuccessful_responses_reject_all_clocks_without_removing_usage() {
        let mut rows = sequence()[..7].to_vec();
        rows[4]["payload"]["generation_duration_ms"] = json!(2500);
        rows[4]["payload"]["time_to_first_token_ms"] = json!(400);
        let old = history(&[&rows]).breakdown.rows();
        assert_eq!(old[0].timed, 1);
        assert_eq!(old[0].first_count, 1);
        assert!(old[0].estimate.is_some());
        for (field, value) in [
            ("status", json!("failed")),
            ("status", json!("cancelled")),
            ("failed", json!(true)),
            ("type", json!("response.incomplete")),
            ("warmup", json!(true)),
            ("resampled", json!(true)),
            ("num_resamples", json!(1)),
        ] {
            let mut invalid = rows.clone();
            invalid[4]["payload"][field] = value;
            for files in [
                vec![&invalid[..]],
                vec![&invalid[..], &rows[..]],
                vec![&rows[..], &invalid[..]],
            ] {
                let r = history(&files);
                assert_eq!(r.fields[2].sum, Some(200));
                let (b, e) = r.breakdown.into_parts();
                assert_eq!((b[0].timed, b[0].first_count), (0, 0));
                assert!(b[0].estimate.is_none());
                assert!(
                    e[0].estimate.is_none()
                        && e[0].generation_ms.is_none()
                        && e[0].first_ms.is_none()
                );
            }
        }
    }
}
