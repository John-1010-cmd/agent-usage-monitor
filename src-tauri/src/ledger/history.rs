use std::collections::{BTreeMap, BTreeSet};

use super::Ledger;
use crate::{
    dashboard::{PAGE_SIZE, ReadError},
    monitor::{Bucket, Group, History, HistoryRequest, Model, Snapshot, Tab, Tool},
};

mod calendar;
mod event;
mod metrics;
mod snapshot;

pub use calendar::bounds;
use metrics::{Totals, Usage};

fn unavailable<T>(_: T) -> ReadError {
    ReadError::LedgerUnavailable
}

impl Ledger {
    pub fn history(
        &self,
        request: &HistoryRequest,
        now_ms: i64,
        generation: &str,
    ) -> Result<History, ReadError> {
        let tx = self.db.unchecked_transaction().map_err(unavailable)?;
        let (mut snapshot, watermark) = snapshot::open(&tx, request, now_ms, generation)?;
        let mut digest = snapshot::fingerprint(&snapshot)?;
        let Snapshot {
            start_ms, end_ms, ..
        } = snapshot;
        let offset = u64::from(request.page - 1) * u64::from(PAGE_SIZE);
        let page = offset..offset + u64::from(PAGE_SIZE);
        let zone = calendar::Zone::parse(&request.scope.zone)?;
        let hourly = end_ms - start_ms <= calendar::DAY;
        let mut trend = Vec::<(i64, Totals)>::new();
        let mut groups = BTreeMap::<Model, Totals>::new();
        let mut sources = BTreeSet::new();
        let mut models = BTreeSet::new();
        let mut summary = Totals::default();
        let mut details = Vec::new();
        let scope = &request.scope;
        let mut recent = (scope.ends_now()
            && scope.source.is_none_or(|s| s == Tool::Kimi)
            && scope.model.as_ref().is_none_or(|m| m.source == Tool::Kimi))
        .then(metrics::Hits::default);
        {
            let mut decoder = event::Decoder::default();
            let mut stmt = tx.prepare(event::EVENTS).map_err(unavailable)?;
            let mut rows = stmt
                .query([start_ms, end_ms, watermark])
                .map_err(unavailable)?;
            while let Some(row) = rows.next().map_err(unavailable)? {
                digest.include(row)?;
                let model = event::model(row)?;
                let source = model.source;
                sources.insert(source);
                if scope.source.is_some_and(|s| s != source) {
                    continue;
                }
                models.insert(model.clone());
                if !scope.matches(source, model.name.as_deref()) {
                    continue;
                }
                let event = decoder.read(row)?;
                let usage = &event.usage;
                summary.add(usage)?;
                if source == Tool::Kimi
                    && event.time >= end_ms - 300_000
                    && let Some(hits) = &mut recent
                {
                    hits.add(usage.hit);
                }
                if request.tab == Tab::Usage {
                    if page.contains(&u64::from(summary.records - 1)) {
                        details.push(event.detail(row, &model)?);
                    }
                } else {
                    let key = if request.tab == Tab::Models {
                        model
                    } else {
                        Model { source, name: None }
                    };
                    groups.entry(key).or_default().add(usage)?;
                }
                // Rows descend in UTC. Only crossing the current start needs calendar conversion.
                if let Some((start, totals)) = trend.last_mut()
                    && event.time >= *start
                {
                    totals.add(usage)?;
                } else {
                    let mut totals = Totals::default();
                    totals.add(usage)?;
                    trend.push((zone.bucket(event.time, hourly)?, totals));
                }
            }
        }
        snapshot::finish(&mut snapshot, digest, request.snapshot.is_some())?;
        tx.commit().map_err(unavailable)?;
        let count = if request.tab == Tab::Usage {
            summary.records
        } else {
            groups.len() as u32
        };
        let page_count = count.div_ceil(PAGE_SIZE).max(1);
        if request.page > page_count {
            return Err(ReadError::InvalidRequest);
        }
        let groups = groups
            .into_iter()
            .skip(offset as usize)
            .take(PAGE_SIZE as usize);
        Ok(History {
            snapshot,
            tab: request.tab,
            page: request.page,
            page_count,
            summary: summary.metrics(),
            kimi_five_minutes: recent.map(metrics::Hits::rate),
            hourly,
            trend: trend
                .into_iter()
                .rev()
                .map(|(start_ms, t)| Bucket {
                    start_ms,
                    metrics: t.metrics(),
                })
                .collect(),
            sources: sources.into_iter().collect(),
            models: models.into_iter().collect(),
            rows: details,
            groups: groups
                .into_iter()
                .map(|(key, t)| Group {
                    source: key.source,
                    raw_model: key.name,
                    metrics: t.metrics(),
                })
                .collect(),
        })
    }
}
