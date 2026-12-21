use super::{
    CodexRecord, Meter, Object, Report, ResponseKeys, Witness,
    follow::{Kind, Mark},
    present,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[derive(Deserialize)]
pub(super) struct Info {
    last_token_usage: Option<Object<Meter>>,
    total_token_usage: Option<Object<Meter>>,
}

#[derive(Default, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Codex {
    pub headers: u32,
    pub forked_headers: u32,
    pub turn_models: u32,
    pub tasks: u32,
    pub tasks_with_timing: u32,
    pub count_ids: u32,
    pub last: Coverage,
    pub total: Coverage,
    pub usage: Coverage,
    pub token_usage: Coverage,
    pub usage_ids: u32,
    pub token_usage_ids: u32,
    pub delta_checks: u32,
    pub matching_deltas: u32,
}
#[derive(Default, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Coverage {
    pub records: u32,
    pub complete: u32,
    pub consistent: u32,
    pub timed: u32,
    pub positive_cache: u32,
    pub positive_reasoning: u32,
    pub modeled: u32,
    pub identified: u32,
    pub with_turn: u32,
    pub matching_context: u32,
}

impl Meter {
    fn values(&self) -> Option<[u64; 5]> {
        Some([
            self.input_tokens?,
            self.cached_input_tokens?,
            self.output_tokens?,
            self.reasoning_output_tokens?,
            self.total_tokens?,
        ])
    }
}
impl Coverage {
    fn record(&mut self, meter: &Option<Object<Meter>>, timed: bool) -> Option<[u64; 5]> {
        let Object(m) = meter.as_ref()?;
        self.records += 1;
        self.timed += u32::from(timed);
        self.positive_cache += u32::from(m.cached_input_tokens.is_some_and(|v| v > 0));
        self.positive_reasoning += u32::from(m.reasoning_output_tokens.is_some_and(|v| v > 0));
        let values = m.values()?;
        self.complete += 1;
        self.consistent += u32::from(m.consistent());
        Some(values)
    }
}
#[derive(Default)]
pub(super) struct Segment {
    header: Option<[u8; 32]>,
    previous: Option<[u64; 5]>,
}
fn key(value: &Option<String>) -> Option<[u8; 32]> {
    value
        .as_ref()
        .filter(|s| !s.trim().is_empty())
        .map(|s| Sha256::digest(s.as_bytes()).into())
}
impl Codex {
    fn count(
        &mut self,
        info: Option<Object<Info>>,
        timed: bool,
        segment: &mut Segment,
    ) -> Option<u64> {
        let previous = segment.previous.take();
        let Object(info) = info?;
        let last = self.last.record(&info.last_token_usage, timed);
        segment.previous = self.total.record(&info.total_token_usage, timed);
        if let (Some(a), Some(b), Some(delta)) = (previous, segment.previous, last) {
            self.delta_checks += 1;
            self.matching_deltas +=
                u32::from((0..5).all(|i| b[i].checked_sub(a[i]) == Some(delta[i])));
        }
        info.total_token_usage.and_then(|Object(m)| m.output_tokens)
    }
}

impl Report {
    pub(super) fn codex(
        &mut self,
        line: &[u8],
        keys: &mut ResponseKeys,
    ) -> Result<Vec<Mark>, serde_json::Error> {
        let Object(record) = serde_json::from_slice::<Object<CodexRecord>>(line)?;
        let source_ms = record
            .timestamp
            .as_deref()
            .and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok())
            .map(|t| t.timestamp_millis());
        let timed = source_ms.is_some();
        let id = record
            .payload
            .as_ref()
            .and_then(|Object(p)| key(&p.response_id));
        let mut marks = Vec::new();
        let mut emit = |kind, output| {
            marks.push(Mark {
                kind,
                id,
                source_ms,
                output,
            })
        };
        if record.kind == "session_meta" {
            keys.segment = Segment::default();
            emit(Kind::SessionMeta, None);
        }
        let Some(Object(p)) = record.payload else {
            return Ok(marks);
        };
        let c = self.codex.get_or_insert_default();
        match (record.kind.as_str(), p.kind.as_deref()) {
            ("session_meta", _) => {
                keys.segment.header = key(&p.id);
                if let (Some(node), Some(witnesses)) = (keys.segment.header, &mut keys.witnesses) {
                    witnesses.push(Witness::Context {
                        node,
                        parent: key(&p.forked_from_id),
                    });
                }
                c.headers += 1;
                c.forked_headers += u32::from(present(&p.forked_from_id));
            }
            ("turn_context", _) => c.turn_models += u32::from(present(&p.model)),
            ("event_msg", Some("task_started")) => emit(Kind::TaskStarted, None),
            ("event_msg", Some("task_complete")) => {
                c.tasks += 1;
                c.tasks_with_timing +=
                    u32::from(p.duration_ms.is_some() && p.time_to_first_token_ms.is_some());
                emit(Kind::TaskComplete, None);
            }
            ("event_msg", Some("token_count")) => {
                self.count_records += 1;
                c.count_ids += u32::from(id.is_some());
                emit(Kind::TokenCount, c.count(p.info, timed, &mut keys.segment));
            }
            _ => {}
        }
        if p.usage.is_some() || p.token_usage.is_some() {
            self.with_model += u32::from(present(&p.model));
            self.with_identity += u32::from(id.is_some());
        }
        for (kind, meter, coverage, records, ids) in [
            (
                Kind::Usage,
                &p.usage,
                &mut c.usage,
                &mut self.usage_records,
                &mut keys.usage,
            ),
            (
                Kind::TokenUsage,
                &p.token_usage,
                &mut c.token_usage,
                &mut self.token_usage_records,
                &mut keys.token_usage,
            ),
        ] {
            let Some(Object(m)) = meter else {
                continue;
            };
            emit(kind, m.output_tokens);
            *records += 1;
            self.consistent_totals += u32::from(m.consistent());
            if let Some(id) = id {
                ids.insert(id);
            }
            coverage.record(meter, timed);
            coverage.modeled += u32::from(present(&p.model));
            coverage.identified += u32::from(id.is_some());
            coverage.with_turn += u32::from(present(&p.turn_id));
            let context = keys
                .segment
                .header
                .filter(|header| Some(*header) == key(&p.thread_id) && p.thread_id == p.session_id);
            coverage.matching_context += u32::from(context.is_some());
            if let Some(witnesses) = &mut keys.witnesses {
                witnesses.push(Witness::Receipt {
                    key: id,
                    context,
                    turn: key(&p.turn_id),
                    model: key(&p.model),
                    values: [
                        m.input_tokens,
                        m.cached_input_tokens,
                        m.output_tokens,
                        m.reasoning_output_tokens,
                        m.total_tokens,
                    ],
                    duration: None,
                });
            }
        }
        Ok(marks)
    }
}
