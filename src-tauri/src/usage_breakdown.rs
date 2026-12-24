//! In-memory, post-deduplication buckets. Only controlled public model names
//! reach the dashboard. An unknown day/model keeps its share of the totals.
use crate::{recent::generation_sample, usage_snapshot::Counter};
use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Serialize, Debug, PartialEq, Eq, Clone, Deserialize)]
pub struct Measure {
    pub n: u32,
    pub sum: Option<String>,
}

impl From<&Counter> for Measure {
    fn from(c: &Counter) -> Self {
        Self {
            n: c.n,
            sum: c.sum.map(|value| value.to_string()),
        }
    }
}

#[derive(Serialize, Debug, PartialEq, Eq, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Bucket {
    pub date: Option<String>,
    pub model: Option<String>,
    pub records: u32,
    pub fields: [Measure; 5],
    pub timed: u32,
    pub timed_output: Option<String>,
    pub generation_ms: Option<String>,
    pub peak_tenths: Option<String>,
    pub first_ms: Option<String>,
    pub first_count: u32,
    pub skipped_timing: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content: Option<ContentTiming>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub estimate: Option<EstimateTiming>,
    pub parts: Vec<Part>,
}

// Codex times visible message text independently. Do not include reasoning
// or silently mix this rate with a complete response.
#[derive(Serialize, Debug, PartialEq, Eq, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContentTiming {
    pub timed: u32,
    pub aggregate_only: u32,
    pub tokens: String,
    pub ms: String,
    pub peak_tenths: String,
}

#[derive(Clone, Serialize, Debug, PartialEq, Eq, Deserialize)]
pub struct ContentSample {
    pub tokens: String,
    pub ms: String,
}

#[derive(Serialize, Debug, PartialEq, Eq, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EstimateTiming {
    pub timed: u32,
    pub tokens: String,
    pub ms: String,
    pub peak_tenths: Option<String>,
}

#[derive(Clone, Serialize, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EstimateSample {
    pub ms: String,
    pub speed_tenths: String,
}

#[derive(Clone, Default, Debug, PartialEq, Eq)]
struct EstimateTotals {
    timed: u32,
    tokens: u128,
    ms: u128,
    peak_tenths: Option<u128>,
}

fn rate_tenths(tokens: u64, ms: u64) -> u128 {
    (u128::from(tokens) * 10_000 + u128::from(ms) / 2) / u128::from(ms)
}

// The Codex request window includes time to first output. Keep these sums
// independent of measured generation times and visible-message durations.
const MIN_ESTIMATE_MS: u64 = 100;
const MIN_PEAK_MS: u64 = 1_000;
const MIN_PEAK_OUTPUT: u64 = 100;

impl EstimateTotals {
    fn add(&mut self, output: u64, ms: u64) -> EstimateSample {
        self.timed += 1;
        self.tokens += u128::from(output);
        self.ms += u128::from(ms);
        let rate = rate_tenths(output, ms);
        if ms >= MIN_PEAK_MS && output >= MIN_PEAK_OUTPUT {
            self.peak_tenths = Some(rate.max(self.peak_tenths.unwrap_or(0)));
        }
        EstimateSample {
            ms: ms.to_string(),
            speed_tenths: rate.to_string(),
        }
    }

    fn finish(self) -> EstimateTiming {
        EstimateTiming {
            timed: self.timed,
            tokens: self.tokens.to_string(),
            ms: self.ms.to_string(),
            peak_tenths: self.peak_tenths.map(|n| n.to_string()),
        }
    }
}

// Each part keeps the per-request price tier and field availability.
// The 4096-entry window used by the event table must not truncate a chart
// or make a day's combined inputs look like one long-context request.
#[derive(Serialize, Debug, PartialEq, Eq, Clone, Deserialize)]
pub struct Part {
    pub hour: Option<u8>,
    pub long: bool,
    pub records: u32,
    pub values: [Option<String>; 5],
}

#[derive(Clone, Default, Debug, PartialEq, Eq)]
struct PartSum {
    records: u32,
    sums: [Option<u128>; 5],
}

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Debug)]
struct PartKey {
    hour: Option<u8>,
    long: bool,
    present: [bool; 5],
}

#[derive(Clone, Copy)]
enum Meter {
    Standard,
    Codex {
        content: Option<(u64, u64)>,
        single_response: Option<bool>,
        estimate_ms: Option<u64>,
    },
    NativeStream,
    Kimi,
    Native,
}

struct Timing {
    generation_ms: Option<u64>,
    at_ms: Option<i64>,
    first_ms: Option<u64>,
    meter: Meter,
}

/// A display projection of a deduplicated metering event. Never include
/// paths, identifiers, messages, or deployment names.
#[derive(Clone, Serialize, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestEvent {
    pub at_ms: i64,
    pub model: Option<String>,
    pub values: [Option<String>; 5],
    pub generation_ms: Option<String>,
    pub first_ms: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content: Option<ContentSample>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub estimate: Option<EstimateSample>,
    // Only a scope hint. No thread, turn or timing is assigned to a row.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub multi_response_turn: bool,
}

#[derive(Clone, Default, Debug, PartialEq, Eq)]
struct Totals {
    records: u32,
    fields: [Counter; 5],
    timed_output: Counter,
    generation_ms: Counter,
    first_ms: Counter,
    peak_tenths: Option<u128>,
    skipped_timing: u32,
    content_tokens: Counter,
    content_ms: Counter,
    aggregate_only: u32,
    content_peak: Option<u128>,
    estimate: Option<EstimateTotals>,
    parts: BTreeMap<PartKey, PartSum>,
}

type Dimension = (Option<NaiveDate>, Option<String>);

#[derive(Clone, Default, Debug, PartialEq, Eq)]
pub struct Breakdown {
    totals: BTreeMap<Dimension, Totals>,
    events: BTreeMap<(i64, u64), RequestEvent>,
    sequence: u64,
}

const RECENT_EVENTS: usize = 4096;

impl Breakdown {
    /// Add one accepted record, retaining the source's five field meanings.
    /// Always pair duration and output from the same generation. The UI can
    /// then divide sums over any date range instead of averaging rates.
    pub fn add(
        &mut self,
        date: Option<NaiveDate>,
        model: Option<&str>,
        values: [Option<u64>; 5],
        generation_ms: Option<u64>,
    ) {
        self.add_at(date, model, values, generation_ms, None, None);
    }

    pub fn add_at(
        &mut self,
        date: Option<NaiveDate>,
        model: Option<&str>,
        values: [Option<u64>; 5],
        generation_ms: Option<u64>,
        at_ms: Option<i64>,
        first_ms: Option<u64>,
    ) {
        self.record(
            date,
            model.and_then(model_label),
            values,
            Timing {
                generation_ms,
                at_ms,
                first_ms,
                meter: Meter::Standard,
            },
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn add_codex_at(
        &mut self,
        date: Option<NaiveDate>,
        model: Option<&str>,
        values: [Option<u64>; 5],
        generation_ms: Option<u64>,
        at_ms: Option<i64>,
        first_ms: Option<u64>,
        content: Option<(u64, u64)>,
        single_response: Option<bool>,
        estimate_ms: Option<u64>,
    ) {
        self.record(
            date,
            model.and_then(model_label),
            values,
            Timing {
                generation_ms,
                at_ms,
                first_ms,
                meter: Meter::Codex {
                    content,
                    single_response,
                    estimate_ms,
                },
            },
        );
    }

    pub(crate) fn add_native_stream_at(
        &mut self,
        date: Option<NaiveDate>,
        model: Option<&str>,
        values: [Option<u64>; 5],
        generation_ms: Option<u64>,
        at_ms: Option<i64>,
        first_ms: Option<u64>,
    ) {
        self.record(
            date,
            model.and_then(app_model_label),
            values,
            Timing {
                generation_ms,
                at_ms,
                first_ms,
                meter: Meter::NativeStream,
            },
        );
    }

    pub(crate) fn add_native_at(
        &mut self,
        date: Option<NaiveDate>,
        model: Option<&str>,
        values: [Option<u64>; 5],
        generation_ms: Option<u64>,
        at_ms: Option<i64>,
        first_ms: Option<u64>,
    ) {
        self.record(
            date,
            model.and_then(app_model_label),
            values,
            Timing {
                generation_ms,
                at_ms,
                first_ms,
                meter: Meter::Native,
            },
        );
    }

    pub fn add_kimi_at(
        &mut self,
        date: Option<NaiveDate>,
        model: Option<&str>,
        values: [Option<u64>; 5],
        generation_ms: Option<u64>,
        at_ms: Option<i64>,
        first_ms: Option<u64>,
    ) {
        let label = model.and_then(|name| match name.strip_prefix("requested-") {
            Some(raw) => model_label(raw).map(|m| format!("requested-{m}")),
            None => model_label(name),
        });
        self.record(
            date,
            label,
            values,
            Timing {
                generation_ms,
                at_ms,
                first_ms,
                meter: Meter::Kimi,
            },
        );
    }

    fn record(
        &mut self,
        date: Option<NaiveDate>,
        model: Option<String>,
        values: [Option<u64>; 5],
        timing: Timing,
    ) {
        let Timing {
            generation_ms,
            at_ms,
            first_ms,
            meter,
        } = timing;
        let kimi = matches!(meter, Meter::Kimi);
        let row = self.totals.entry((date, model.clone())).or_default();
        row.records = row.records.saturating_add(1);
        for (counter, value) in row.fields.iter_mut().zip(values) {
            if let Some(value) = value {
                counter.add(value);
            }
        }
        let hour = at_ms
            .filter(|_| date.is_some())
            .map(|ms| ((ms.div_euclid(3_600_000) + 8).rem_euclid(24)) as u8);
        let mut prompt = u128::from(values[0].unwrap_or(0));
        // Independent Kimi and native Antigravity meters report cache
        // separately. Standard meters always carry the inclusive total.
        if matches!(meter, Meter::Kimi | Meter::Native | Meter::NativeStream) {
            prompt += u128::from(values[1].unwrap_or(0));
        }
        if kimi {
            prompt += u128::from(values[3].or(values[4]).unwrap_or(0));
        }
        let key = PartKey {
            hour,
            long: prompt > 272_000,
            present: values.map(|n| n.is_some()),
        };
        let part = row.parts.entry(key).or_default();
        part.records = part.records.saturating_add(1);
        for (total, n) in part.sums.iter_mut().zip(values) {
            if let Some(n) = n {
                *total.get_or_insert(0) += u128::from(n);
            }
        }
        // A proxy can flush hundreds of previously generated tokens in a
        // fraction of a second. The Kimi stream duration alone only times
        // that delivery. Restrict estimates to sustained streams. Never
        // divide by whole task time, trim token totals or cap a measured rate.
        let skipped = generation_ms.is_some_and(|ms| match meter {
            Meter::Kimi => ms < 1000 || first_ms.is_some_and(|first| ms < first),
            Meter::NativeStream => ms < 3000,
            _ => false,
        });
        if skipped && values[2].is_some_and(|output| output > 0) {
            row.skipped_timing = row.skipped_timing.saturating_add(1);
        }
        let sample = generation_sample(values[2], generation_ms.filter(|_| !skipped));
        if let Some(first) = first_ms {
            row.first_ms.add(first);
        }
        if let Some((output, ms)) = sample {
            let rate = rate_tenths(output, ms);
            row.peak_tenths = Some(rate.max(row.peak_tenths.unwrap_or_default()));
            row.timed_output.add(output);
            row.generation_ms.add(ms);
        }
        // Codex output already includes reasoning. Never count it a second
        // time, and never let a rejected timing sample affect token totals.
        let estimate = match (meter, values[2]) {
            (
                Meter::Codex {
                    estimate_ms: Some(ms),
                    ..
                },
                Some(output),
            ) if output > 0 && ms >= MIN_ESTIMATE_MS && date.is_some() && at_ms.is_some() => {
                Some(row.estimate.get_or_insert_default().add(output, ms))
            }
            _ => None,
        };
        let content = match meter {
            Meter::Codex {
                content: Some((tokens, ms)),
                single_response: Some(single_response),
                ..
            } if tokens > 0
                && ms >= 1000
                && values[2].zip(values[3]).is_some_and(|(total, reasoning)| {
                    total.saturating_sub(reasoning) >= tokens
                }) =>
            {
                let rate = rate_tenths(tokens, ms);
                row.content_peak = Some(row.content_peak.unwrap_or(0).max(rate));
                row.content_tokens.add(tokens);
                row.content_ms.add(ms);
                row.aggregate_only += u32::from(!single_response);
                single_response.then(|| ContentSample {
                    tokens: tokens.to_string(),
                    ms: ms.to_string(),
                })
            }
            _ => None,
        };
        // Bound event-list memory separately from the unrestricted aggregates.
        if let (Some(_), Some(at_ms)) = (date, at_ms) {
            self.sequence += 1;
            self.events.insert(
                (at_ms, self.sequence),
                RequestEvent {
                    at_ms,
                    model,
                    values: values.map(|v| v.map(|n| n.to_string())),
                    generation_ms: sample.map(|(_, ms)| ms.to_string()),
                    content,
                    estimate,
                    multi_response_turn: sample.is_none()
                        && matches!(
                            meter,
                            Meter::Codex {
                                single_response: Some(false),
                                ..
                            }
                        ),
                    first_ms: first_ms.map(|ms| ms.to_string()),
                },
            );
            if self.events.len() > RECENT_EVENTS {
                self.events.pop_first();
            }
        }
    }

    pub fn into_parts(mut self) -> (Vec<Bucket>, Vec<RequestEvent>) {
        let events = std::mem::take(&mut self.events)
            .into_values()
            .rev()
            .collect();
        (self.rows(), events)
    }

    pub fn rows(self) -> Vec<Bucket> {
        self.totals
            .into_iter()
            .map(|((date, model), row)| Bucket {
                date: date.map(|d| d.to_string()),
                model,
                records: row.records,
                fields: row.fields.each_ref().map(Measure::from),
                timed: row.timed_output.n,
                skipped_timing: row.skipped_timing,
                estimate: row.estimate.map(EstimateTotals::finish),
                content: row.content_peak.map(|peak| ContentTiming {
                    timed: row.content_tokens.n,
                    aggregate_only: row.aggregate_only,
                    tokens: row.content_tokens.sum.unwrap_or_default().to_string(),
                    ms: row.content_ms.sum.unwrap_or_default().to_string(),
                    peak_tenths: peak.to_string(),
                }),
                parts: row
                    .parts
                    .into_iter()
                    .map(|(key, sum)| Part {
                        hour: key.hour,
                        long: key.long,
                        records: sum.records,
                        values: sum.sums.map(|n| n.map(|v| v.to_string())),
                    })
                    .collect(),
                peak_tenths: row.peak_tenths.map(|n| n.to_string()),
                first_count: row.first_ms.n,
                first_ms: row.first_ms.sum.map(|n| n.to_string()),
                timed_output: row.timed_output.sum.map(|n| n.to_string()),
                generation_ms: row.generation_ms.sum.map(|n| n.to_string()),
            })
            .collect()
    }
}

// Only App planner records and the explicit price editor use the additional
// labels. Both effort levels occur verbatim in the generation metadata.
// Never accept provider aliases, other levels or arbitrary Claude versions.
pub(crate) fn app_model_label(raw: &str) -> Option<String> {
    match raw {
        "claude-opus-5-5-high" | "claude-opus-5-5-medium" => Some(raw.to_owned()),
        _ => model_label(raw),
    }
}

// This is a display vocabulary, not a price mapping. A provider prefix, local
// deployment alias or unrecognized suffix must never become a model label.
pub fn model_label(raw: &str) -> Option<String> {
    if raw.len() > 129 || !raw.is_ascii() {
        return None;
    }
    let name = match raw.split_once('/') {
        None => raw,
        Some((provider, name))
            if provider.len() <= 64
                && provider
                    .as_bytes()
                    .first()
                    .is_some_and(u8::is_ascii_alphanumeric)
                && provider
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')) =>
        {
            name
        }
        _ => return None,
    };
    if name.len() > 64 || !crate::monitor::displayable_model(name) {
        return None;
    }
    let mut label = name.to_ascii_lowercase();
    if let Some(alias) = label.strip_prefix("model_") {
        label = alias.replace('_', "-");
    }
    let short_word =
        |part: &str| (1..=16).contains(&part.len()) && part.bytes().all(|b| b.is_ascii_lowercase());
    let known = match label.as_str() {
        "kimi-for-coding"
        | "kimi-code"
        | "kimi-k2"
        | "kimi-k2-0711-preview"
        | "kimi-k2-0905-preview"
        | "kimi-k2-thinking"
        | "kimi-k2-thinking-turbo"
        | "kimi-k2-turbo-preview"
        | "kimi-k2.5"
        | "kimi-k2.6"
        | "kimi-k2.7"
        | "o1"
        | "o1-mini"
        | "o3"
        | "o3-mini"
        | "o3-pro"
        | "o4-mini"
        | "gpt-4o"
        | "gpt-4o-mini"
        | "gpt-oss-120b"
        | "gpt-oss-20b"
        | "gpt-6.1-terra"
        | "gpt-6-luna"
        | "gpt-6.1-sol"
        | "gpt-6.2-sol"
        | "gpt-6.2-astra"
        | "gpt-6.3-astra"
        | "codex-auto-review"
        | "codex-family"
        | "gpt-family" => true,
        _ => {
            let (family, rest) = label.split_once('-')?;
            let (version, suffix) = rest.split_once('-').unwrap_or((rest, ""));
            if suffix.is_empty() && rest != version {
                return None;
            }
            match family {
                "gpt" => {
                    let recognized = matches!(
                        version,
                        "4.1"
                            | "5"
                            | "5.1"
                            | "5.2"
                            | "5.3"
                            | "5.4"
                            | "5.5"
                            | "5.6"
                            | "6"
                            | "6.1"
                            | "6.2"
                            | "6.3"
                    );
                    if recognized
                        && matches!(
                            suffix,
                            "" | "mini"
                                | "nano"
                                | "pro"
                                | "codex"
                                | "codex-mini"
                                | "codex-max"
                                | "codex-spark"
                                | "family"
                        )
                    {
                        true
                    } else if short_word(suffix)
                        && matches!(version.as_bytes(), [b'4'..=b'9', b'.', b'0'..=b'9'])
                    {
                        return Some(if recognized {
                            format!("gpt-{version}-family")
                        } else {
                            "gpt-family".to_owned()
                        });
                    } else {
                        false
                    }
                }
                "codex" if short_word(version) && short_word(suffix) => {
                    return Some("codex-family".to_owned());
                }
                "gemini" if version == "4" => {
                    let (name, level) = suffix.split_once('-').unwrap_or((suffix, ""));
                    matches!(name, "carbon" | "neon" | "hydrogen" | "helium")
                        && (name == suffix || matches!(level, "low" | "medium" | "high" | "xhigh"))
                }
                "gemini" => {
                    matches!(
                        version,
                        "1.5" | "2.0" | "2.5" | "3" | "3.0" | "3.1" | "3.5" | "3.8"
                    ) && matches!(
                        suffix,
                        "pro"
                            | "pro-high"
                            | "pro-xhigh"
                            | "pro-low"
                            | "pro-preview"
                            | "flash"
                            | "flash-lite"
                            | "flash-preview"
                            | "flash-lite-preview"
                            | "flash-high"
                            | "flash-xhigh"
                            | "flash-low"
                    )
                }
                "claude" => {
                    matches!(version, "opus" | "sonnet" | "haiku")
                        && matches!(
                            suffix.strip_suffix("-thinking").unwrap_or(suffix),
                            "4" | "4-1" | "4-5" | "4-6" | "4-7" | "4.1" | "4.5" | "4.6" | "4.7"
                        )
                }
                _ => false,
            }
        }
    };
    known.then_some(label)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn codex_request_estimate_uses_only_paired_output_and_separates_peak_eligibility() {
        let mut history = Breakdown::default();
        let date = NaiveDate::from_ymd_opt(2026, 1, 1);
        for (index, (output, elapsed)) in [
            (200, None),
            (500, Some(99)),
            (0, Some(5_000)),
            (200, Some(100)),
            (99, Some(1_000)),
            (300, Some(999)),
            (100, Some(1_000)),
            (200, Some(3_000)),
        ]
        .into_iter()
        .enumerate()
        {
            history.add_codex_at(
                date,
                Some("gpt-6.3-astra"),
                [
                    Some(1),
                    Some(0),
                    Some(output),
                    Some(output / 2),
                    Some(output + 1),
                ],
                None,
                Some(1_767_225_600_000 + index as i64),
                None,
                None,
                Some(false),
                elapsed,
            );
        }
        let (rows, events) = history.into_parts();
        assert_eq!(rows[0].records, 8);
        assert_eq!(rows[0].fields[2].sum.as_deref(), Some("1599"));
        assert_eq!(rows[0].timed, 0);
        assert_eq!(rows[0].first_count, 0);
        assert_eq!(
            serde_json::to_value(&rows[0].estimate).unwrap(),
            json!({"timed":5, "tokens":"899", "ms":"6099", "peakTenths":"1000"})
        );
        assert_eq!(
            serde_json::to_value(&events[0].estimate).unwrap(),
            json!({"ms":"3000", "speedTenths":"667"})
        );
        assert!(events[0].multi_response_turn);
        assert!(events[5..].iter().all(|event| event.estimate.is_none()));
    }

    #[test]
    fn codex_short_estimate_never_borrows_an_independent_peak_or_first_token() {
        let mut history = Breakdown::default();
        history.add_codex_at(
            NaiveDate::from_ymd_opt(2026, 1, 1),
            Some("gpt-6.3-astra"),
            [Some(100), Some(10), Some(99), Some(30), Some(199)],
            Some(1_500),
            Some(1_767_225_600_000),
            None,
            Some((60, 1_000)),
            Some(true),
            Some(2_000),
        );
        let (rows, events) = history.into_parts();
        assert_eq!(rows[0].peak_tenths.as_deref(), Some("660"));
        assert_eq!(rows[0].content.as_ref().unwrap().peak_tenths, "600");
        assert_eq!(
            serde_json::to_value(&rows[0].estimate).unwrap(),
            json!({"timed":1, "tokens":"99", "ms":"2000", "peakTenths":null})
        );
        assert_eq!(events[0].estimate.as_ref().unwrap().speed_tenths, "495");
        assert!(events[0].first_ms.is_none());
    }
}
