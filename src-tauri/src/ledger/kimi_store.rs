use std::collections::{BTreeMap, BTreeSet};

use rusqlite::{Connection, OptionalExtension, Transaction, params};
use sha2::{Digest, Sha256};

use crate::{
    kimi::{
        Checkpoint, Detail, Fact, Identity, MAX_MEMBERS_PER_TURN, Measurement,
        valid_identifier as valid_label, valid_identity,
    },
    pricing::Tokens,
};

use super::{
    Candidate, CatalogSnapshots, Effects, Error, EventPricing, EventWrite, Ledger, PricingAudit,
    Result, StoredEvent, decode, decode_optional, encode, get_event, read_cursor,
    read_source_revision, record_revision, write_event, write_event_with_initial_pricing,
};

const SOURCE: &str = "kimi";
const INITIAL_REVISION: u64 = 1;

impl Ledger {
    pub(crate) fn kimi_checkpoint(&self, stream: &str) -> Result<Option<Checkpoint>> {
        read_checkpoint(&self.db, stream)
    }

    pub(super) fn apply_kimi(
        tx: &Transaction<'_>,
        stream: &str,
        expected_source_revision: u64,
        previous: Option<&Checkpoint>,
        next: &Checkpoint,
        facts: &[(u64, Fact)],
        recent: Option<&mut crate::recent::Observation>,
    ) -> Result<(u64, Effects)> {
        let origin = guard_batch(tx, stream, expected_source_revision, previous, next, facts)?;
        let mut batch = Apply::new(tx);
        let mut flagged = 0;
        for (offset, fact) in facts {
            flagged += u64::from(batch.accept(origin, *offset, fact)?);
        }
        let effects = batch.book(recent)?;
        tx.execute(
            "INSERT INTO kimi_checkpoints (stream, position, stamp) VALUES (?1, ?2, ?3) \
             ON CONFLICT (stream) DO UPDATE SET position = excluded.position, stamp = excluded.stamp",
            params![stream, next.offset.to_string(), next.stamp],
        )?;
        tx.execute(
            "INSERT INTO ingest_cursors (source, stream, position) VALUES (?1, ?2, ?3) \
             ON CONFLICT (source, stream) DO UPDATE SET position = excluded.position",
            params![SOURCE, stream, next.offset.to_string()],
        )?;
        record_revision(tx, SOURCE, effects.corrected != 0 || effects.removed != 0)?;
        Ok((flagged, effects))
    }

    pub(crate) fn kimi_prior_isolations(&self, stream: &str) -> Result<u64> {
        let checkpoint = self
            .kimi_checkpoint(stream)?
            .ok_or(Error::PreviewConflict)?;
        let origin = file_origin(&checkpoint.stamp).ok_or(Error::InvalidKimiBatch)?;
        Ok(self.db.query_row(
            "SELECT count(*) FROM kimi_quarantine WHERE origin = ?1",
            [origin],
            |row| row.get(0),
        )?)
    }

    pub fn kimi_deferred_count(&self) -> Result<usize> {
        Ok(self
            .db
            .query_row("SELECT COUNT(*) FROM kimi_quarantine", [], |row| row.get(0))?)
    }

    pub fn kimi_detail(&self, key: &str) -> Result<Option<Detail>> {
        Ok(self.db.query_row(
            "SELECT t.agent, t.parent_agent, t.fallback, e.occurred_at_ms, e.tokens FROM kimi_turns t \
             JOIN usage_events e ON e.source = ?1 AND e.event_key = t.turn_key \
                 AND e.first_ingest_seq = t.booked_seq AND e.session = t.session AND e.response IS NULL \
             WHERE t.turn_key = ?2 \
             UNION ALL \
             SELECT s.agent, s.parent_agent, s.terminal, e.occurred_at_ms, e.tokens FROM kimi_steps s \
             JOIN usage_events e ON e.source = ?1 AND e.event_key = s.step_key \
                 AND e.first_ingest_seq = s.booked_seq AND e.session = s.session AND e.response = s.step_key \
             WHERE s.step_key = ?2",
            params![SOURCE, key],
            |row| {
                let usage: Measurement = decode(row, 2)?;
                let occurred_at_ms: Option<i64> = row.get(3)?;
                let tokens: Tokens = decode(row, 4)?;
                if (usage.occurred_at_ms, &usage.tokens) != (occurred_at_ms, &tokens) {
                    return Ok(None);
                }
                Ok(Some(Detail {
                    agent: row.get(0)?,
                    parent_agent: row.get(1)?,
                    generation_ms: usage.generation_ms,
                    ttft_ms: usage.ttft_ms,
                }))
            },
        ).optional()?.flatten())
    }
}

pub(super) fn review_steps(tx: &Transaction<'_>, facts: &[Fact]) -> Result<()> {
    let mut batch = Apply::new(tx);
    for fact in facts {
        let Fact::Step {
            turn: None,
            step,
            usage,
        } = fact
        else {
            return Err(Error::InvalidKimiBatch);
        };
        if batch
            .observe_step(None, step, StepObservation::Terminal(usage))?
            .is_some()
        {
            return Err(Error::PreviewConflict);
        }
    }
    batch.book(None)?;
    Ok(())
}

fn read_checkpoint(db: &Connection, stream: &str) -> Result<Option<Checkpoint>> {
    Ok(db
        .query_row(
            "SELECT position, stamp FROM kimi_checkpoints WHERE stream = ?1",
            [stream],
            |row| {
                Ok(Checkpoint {
                    offset: decode(row, 0)?,
                    stamp: row.get(1)?,
                })
            },
        )
        .optional()?)
}

fn guard_batch<'a>(
    tx: &Transaction<'_>,
    stream: &str,
    expected_revision: u64,
    previous: Option<&Checkpoint>,
    next: &'a Checkpoint,
    facts: &[(u64, Fact)],
) -> Result<&'a str> {
    let actual = read_source_revision(tx, SOURCE)?;
    if actual != expected_revision {
        return Err(Error::SourceRevisionConflict {
            expected: expected_revision,
            actual,
        });
    }
    let from = previous.map_or(0, |checkpoint| checkpoint.offset);
    let actual = read_cursor(tx, SOURCE, stream)?;
    if actual != from {
        return Err(Error::CursorConflict {
            expected: from,
            actual,
        });
    }
    if read_checkpoint(tx, stream)?.as_ref() != previous {
        return Err(Error::KimiCheckpointConflict);
    }
    if next.offset < from {
        return Err(Error::CursorRewind {
            from,
            through: next.offset,
        });
    }
    let origin = file_origin(&next.stamp).ok_or(Error::InvalidKimiBatch)?;
    if previous.is_some_and(|checkpoint| file_origin(&checkpoint.stamp) != Some(origin)) {
        return Err(Error::KimiCheckpointConflict);
    }
    if facts.first().map(|(offset, _)| *offset) != Some(from)
        || facts
            .last()
            .is_none_or(|(offset, _)| *offset >= next.offset)
        || facts.windows(2).any(|records| records[0].0 >= records[1].0)
    {
        return Err(Error::InvalidKimiBatch);
    }
    Ok(origin)
}

// wire_file stamps `v1:device:inode:birth:prefix-sha256`. Only the latter changes on append.
fn file_origin(stamp: &str) -> Option<&str> {
    let (origin, hash) = stamp.rsplit_once(':')?;
    (origin.starts_with("v1:") && hash.len() == 64 && hash.bytes().all(|c| c.is_ascii_hexdigit()))
        .then_some(origin)
}

struct Apply<'tx, 'db> {
    tx: &'tx Transaction<'db>,
    catalogs: CatalogSnapshots,
    effects: Effects,
    turns: BTreeSet<String>,
    steps: BTreeMap<String, bool>,
    pending_before: BTreeMap<String, Option<StepState>>,
}

impl<'tx, 'db> Apply<'tx, 'db> {
    fn new(tx: &'tx Transaction<'db>) -> Self {
        Self {
            tx,
            catalogs: CatalogSnapshots::default(),
            effects: Effects::default(),
            turns: BTreeSet::new(),
            steps: BTreeMap::new(),
            pending_before: BTreeMap::new(),
        }
    }

    fn touch_step(&mut self, key: &str) -> Result<Option<StepState>> {
        let step = read_step(self.tx, key)?;
        // Keep the first snapshot, before any fact or closure changes this step.
        self.pending_before
            .entry(key.into())
            .or_insert_with(|| step.as_ref().filter(|step| step.is_pending()).cloned());
        Ok(step)
    }

    fn accept(&mut self, origin: &str, offset: u64, fact: &Fact) -> Result<bool> {
        let (reason, measurement) = match fact {
            Fact::Ignore => return Ok(false),
            Fact::Deferred { reason, usage } => (Some(reason.as_str()), usage.as_ref()),
            Fact::Fallback { turn, usage } => (self.fallback(turn, usage)?, Some(usage)),
            Fact::Step { turn, step, usage } => (
                self.observe_step(turn.as_ref(), step, StepObservation::Terminal(usage))?,
                Some(usage),
            ),
            Fact::Alias { turn, step, model } => (
                self.observe_step(turn.as_ref(), step, StepObservation::Alias(model))?,
                None,
            ),
            Fact::Closed { turn, steps } => (self.close_turn(turn, steps)?, None),
        };
        if let Some(reason) = reason {
            let fingerprint = Sha256::digest(encode(fact)?.as_bytes());
            let inserted = self.tx.execute(
                "INSERT INTO kimi_quarantine (origin, position, fingerprint, reason, measurement) \
                 VALUES (?1, ?2, ?3, ?4, ?5) ON CONFLICT DO NOTHING",
                params![
                    origin,
                    offset.to_string(),
                    fingerprint.as_slice(),
                    reason,
                    measurement.map(encode).transpose()?
                ],
            )?;
            self.effects.isolated_added += inserted as u128;
        }
        Ok(reason.is_some())
    }

    fn fallback(&mut self, id: &Identity, usage: &Measurement) -> Result<Rejection> {
        let Some(usage) = normalized(usage) else {
            return Ok(Some("invalid_terminal_usage"));
        };
        let Some(turn) = self.find_or_create_turn(id)? else {
            return Ok(Some("turn_identity_conflict"));
        };
        if turn
            .fallback
            .as_ref()
            .is_some_and(|existing| existing != &usage)
        {
            self.tx.execute(
                "UPDATE kimi_turns SET fallback_conflict = 1 WHERE turn_key = ?1",
                [&id.key],
            )?;
            return Ok(Some("fallback_terminal_conflict"));
        }
        if turn.fallback.is_none() {
            if turn.finalized {
                let steps = member_keys(self.tx, &id.key, true)?
                    .into_iter()
                    .map(|key| read_step(self.tx, &key)?.ok_or(Error::InvalidKimiBatch))
                    .collect::<Result<Vec<_>>>()?;
                if steps.is_empty() || !agrees_with_fallback(Some(&usage), &steps) {
                    return Ok(Some("late_fallback_disagrees"));
                }
            }
            if get_event(self.tx, SOURCE, &id.key)?.is_some() {
                return Ok(Some("unowned_fallback"));
            }
            self.tx.execute(
                "UPDATE kimi_turns SET fallback = ?2 WHERE turn_key = ?1",
                params![id.key, encode(&usage)?],
            )?;
        }
        self.turns.insert(id.key.clone());
        Ok(None)
    }

    fn find_or_create_turn(&self, id: &Identity) -> Result<Option<TurnState>> {
        if !valid_identity(id) {
            return Ok(None);
        }
        if let Some(turn) = read_turn(self.tx, &id.key)? {
            return Ok((turn.id == *id).then_some(turn));
        }
        if read_step(self.tx, &id.key)?.is_some() || get_event(self.tx, SOURCE, &id.key)?.is_some()
        {
            return Ok(None);
        }
        self.tx.execute(
            "INSERT INTO kimi_turns (turn_key, session, agent, parent_agent) VALUES (?1, ?2, ?3, ?4)",
            params![id.key, id.session, id.agent, id.parent_agent],
        )?;
        Ok(Some(TurnState {
            id: id.clone(),
            fallback: None,
            booked_seq: None,
            closed: false,
            finalized: false,
            coverage_conflict: false,
            fallback_conflict: false,
        }))
    }

    fn observe_step(
        &mut self,
        turn: Option<&Identity>,
        id: &Identity,
        observation: StepObservation<'_>,
    ) -> Result<Rejection> {
        let observation = match observation {
            StepObservation::Terminal(usage) => {
                let Some(usage) = normalized(usage) else {
                    return Ok(Some("invalid_terminal_usage"));
                };
                KnownStepObservation::Terminal(usage)
            }
            StepObservation::Alias(model) if valid_label(model) => {
                KnownStepObservation::Alias(model)
            }
            StepObservation::Alias(_) => return Ok(Some("invalid_model_alias")),
        };
        if !valid_identity(id)
            || turn.is_some_and(|turn| turn.session != id.session || turn.key == id.key)
        {
            return Ok(Some("step_identity_conflict"));
        }
        let terminal = matches!(observation, KnownStepObservation::Terminal(_));
        let prior = self.touch_step(&id.key)?;
        let turn_key = turn.map(|turn| turn.key.as_str());
        if prior
            .as_ref()
            .is_some_and(|prior| prior.turn.as_deref() != turn_key)
        {
            if terminal {
                return self.conflicting_step(&id.key, "step_identity_conflict");
            }
            return Ok(Some("step_identity_conflict"));
        }
        let turn_state = match turn {
            Some(turn) => {
                let Some(state) = self.find_or_create_turn(turn)? else {
                    return Ok(Some("turn_identity_conflict"));
                };
                Some(state)
            }
            None => None,
        };
        if prior
            .as_ref()
            .and_then(|prior| prior.id.as_ref())
            .is_some_and(|seen| seen != id)
        {
            if terminal {
                return self.conflicting_step(&id.key, "step_identity_conflict");
            }
            return Ok(Some("step_identity_conflict"));
        }
        if let Some(turn) = &turn_state
            && turn.closed
            && !prior.as_ref().is_some_and(|step| step.covered)
        {
            if terminal {
                self.block_coverage(&turn.id.key)?;
                return Ok(Some("step_outside_proven_scope"));
            }
            return Ok(None);
        }
        if prior.is_none() {
            if let Some(turn) = &turn_state
                && member_count(self.tx, &turn.id.key)? >= MAX_MEMBERS_PER_TURN
            {
                if terminal {
                    self.block_coverage(&turn.id.key)?;
                }
                return Ok(Some("too_many_step_observations"));
            }
            if read_turn(self.tx, &id.key)?.is_some()
                || get_event(self.tx, SOURCE, &id.key)?.is_some()
            {
                if let Some(turn) = &turn_state {
                    self.block_coverage(&turn.id.key)?;
                }
                return Ok(Some("step_key_unavailable"));
            }
            self.tx.execute(
                "INSERT INTO kimi_steps (step_key, turn_key, session, agent, parent_agent) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![id.key, turn_key, id.session, id.agent, id.parent_agent],
            )?;
        } else if prior.as_ref().is_some_and(|step| step.id.is_none()) {
            if get_event(self.tx, SOURCE, &id.key)?.is_some() {
                return Ok(Some("step_key_unavailable"));
            }
            self.tx.execute(
                "UPDATE kimi_steps SET session = ?2, agent = ?3, parent_agent = ?4 WHERE step_key = ?1",
                params![id.key, id.session, id.agent, id.parent_agent],
            )?;
        }
        let prior = prior.unwrap_or_default();
        let mut new_alias = false;
        match observation {
            KnownStepObservation::Terminal(usage) => match prior.terminal.as_ref() {
                Some(seen) if seen != &usage => {
                    return self.conflicting_step(&id.key, "step_terminal_conflict");
                }
                Some(_) => {}
                None => {
                    self.tx.execute(
                        "UPDATE kimi_steps SET terminal = ?2 WHERE step_key = ?1",
                        params![id.key, encode(&usage)?],
                    )?;
                }
            },
            KnownStepObservation::Alias(model) => match prior.model_alias.as_deref() {
                Some(seen) if seen != model => {
                    return self.conflicting_step(&id.key, "step_alias_conflict");
                }
                Some(_) => {}
                None => {
                    self.tx.execute(
                        "UPDATE kimi_steps SET model_alias = ?2 WHERE step_key = ?1",
                        params![id.key, model],
                    )?;
                    new_alias = true;
                }
            },
        }
        *self.steps.entry(id.key.clone()).or_default() |= new_alias;
        if let Some(turn_key) = turn_key {
            self.turns.insert(turn_key.into());
        }
        Ok(None)
    }

    fn conflicting_step(&self, key: &str, reason: &'static str) -> Result<Rejection> {
        self.tx.execute(
            "UPDATE kimi_steps SET conflicted = 1 WHERE step_key = ?1",
            [key],
        )?;
        Ok(Some(reason))
    }

    fn close_turn(&mut self, id: &Identity, keys: &[String]) -> Result<Rejection> {
        if keys.is_empty()
            || keys.len() > MAX_MEMBERS_PER_TURN
            || keys.iter().any(|key| !valid_label(key) || key == &id.key)
        {
            return Ok(Some("invalid_closure"));
        }
        let wanted = keys.iter().map(String::as_str).collect::<BTreeSet<_>>();
        if wanted.len() != keys.len() {
            return Ok(Some("invalid_closure"));
        }
        let Some(turn) = self.find_or_create_turn(id)? else {
            return Ok(Some("turn_identity_conflict"));
        };
        let required = member_keys(self.tx, &id.key, turn.closed)?;
        if required.iter().any(|key| !wanted.contains(key.as_str()))
            || (turn.closed && required.len() != wanted.len())
        {
            self.block_coverage(&id.key)?;
            return Ok(Some("closure_scope_conflict"));
        }
        if !turn.closed {
            // Verify availability before reserving any keys. An alias-only observation
            // is not a terminal; it neither completes nor extends the covered scope.
            for key in &wanted {
                if let Some(step) = self.touch_step(key)? {
                    if step.turn.as_deref() == Some(&id.key) {
                        continue;
                    }
                    if step.turn.is_none() && step.booked_seq.is_none() {
                        self.conflicting_step(key, "closure_step_conflict")?;
                    }
                    self.block_coverage(&id.key)?;
                    return Ok(Some("closure_step_conflict"));
                }
                if read_turn(self.tx, key)?.is_some() || get_event(self.tx, SOURCE, key)?.is_some()
                {
                    self.block_coverage(&id.key)?;
                    return Ok(Some("closure_key_unavailable"));
                }
            }
            for key in wanted {
                self.tx.execute(
                    "INSERT INTO kimi_steps (step_key, turn_key, covered) VALUES (?1, ?2, 1) \
                     ON CONFLICT (step_key) DO UPDATE SET covered = 1 WHERE turn_key = excluded.turn_key",
                    params![key, id.key],
                )?;
            }
            self.tx.execute(
                "UPDATE kimi_turns SET closed = 1 WHERE turn_key = ?1",
                [&id.key],
            )?;
        }
        self.turns.insert(id.key.clone());
        Ok(None)
    }

    fn block_coverage(&self, key: &str) -> Result<()> {
        self.tx.execute(
            "UPDATE kimi_turns SET coverage_conflict = 1 WHERE turn_key = ?1",
            [key],
        )?;
        Ok(())
    }

    fn book(mut self, mut recent: Option<&mut crate::recent::Observation>) -> Result<Effects> {
        // Settle all evidence in this batch (including contradictions) before projecting rows.
        for key in std::mem::take(&mut self.turns) {
            if let Some(turn) = read_turn(self.tx, &key)? {
                if turn.finalized {
                    continue;
                }
                let completed = self.try_complete(&turn)?;
                if !completed
                    && !turn.fallback_conflict
                    && turn.booked_seq.is_none()
                    && let Some(usage) = &turn.fallback
                    && get_event(self.tx, SOURCE, &turn.id.key)?.is_none()
                {
                    let seq = insert(
                        self.tx,
                        &mut self.catalogs,
                        &candidate(&turn.id, false, usage, usage.model.as_ref()),
                    )?;
                    self.tx.execute(
                        "UPDATE kimi_turns SET booked_seq = ?2 WHERE turn_key = ?1",
                        params![turn.id.key, seq],
                    )?;
                    self.effects.inserted += 1;
                }
            }
        }
        for (key, new_alias) in std::mem::take(&mut self.steps) {
            if let Some(step) = read_step(self.tx, &key)? {
                self.project_step(&step, new_alias, recent.as_deref_mut())?;
            }
        }
        for (key, before) in self.pending_before {
            let after = read_step(self.tx, &key)?.filter(StepState::is_pending);
            if before != after {
                self.effects
                    .pending_transition(before.is_some(), after.is_some());
            }
        }
        Ok(self.effects)
    }

    fn try_complete(&mut self, turn: &TurnState) -> Result<bool> {
        if !turn.closed || turn.coverage_conflict || turn.fallback_conflict {
            return Ok(false);
        }
        let mut steps = Vec::new();
        for key in member_keys(self.tx, &turn.id.key, true)? {
            let Some(step) = self.touch_step(&key)? else {
                return Ok(false);
            };
            if step.id.is_none()
                || step.terminal.is_none()
                || step.conflicted
                || step.booked_seq.is_some()
                || get_event(self.tx, SOURCE, &key)?.is_some()
            {
                return Ok(false);
            }
            steps.push(step);
        }
        if steps.is_empty() || !agrees_with_fallback(turn.fallback.as_ref(), &steps) {
            return Ok(false);
        }
        let old = get_event(self.tx, SOURCE, &turn.id.key)?;
        match (&old, turn.booked_seq, &turn.fallback) {
            (None, None, _) => {}
            (Some(old), Some(seq), Some(usage))
                if matches_owned(
                    old,
                    seq,
                    &candidate(&turn.id, false, usage, usage.model.as_ref()),
                ) => {}
            _ => return Ok(false),
        }
        let events = steps
            .iter()
            .map(StepState::as_candidate)
            .collect::<Option<Vec<_>>>();
        let events = events.ok_or(Error::InvalidKimiBatch)?;
        let Some(pricing) = self.split_pricing(old.as_ref(), &events)? else {
            return Ok(false);
        };
        if let Some(old) = &old {
            let removed = self.tx.execute(
                "DELETE FROM usage_events WHERE source = ?1 AND event_key = ?2 AND first_ingest_seq = ?3",
                params![SOURCE, turn.id.key, old.row.first_ingest_seq],
            )?;
            if removed != 1 {
                return Err(Error::InvalidKimiBatch);
            }
            self.effects.removed += 1;
        }
        for (event, pricing) in events.iter().zip(pricing) {
            self.book_step(event, pricing)?;
        }
        self.tx.execute(
            "UPDATE kimi_turns SET finalized = 1, booked_seq = NULL WHERE turn_key = ?1",
            [&turn.id.key],
        )?;
        Ok(true)
    }

    fn split_pricing(
        &mut self,
        old: Option<&StoredEvent>,
        events: &[Candidate],
    ) -> Result<Option<Vec<Option<EventPricing>>>> {
        let Some(old) = old.map(|old| &old.row).filter(|old| {
            old.charge.is_some()
                || old.price.is_some()
                || old.pricing_audit.as_ref().is_some_and(|audit| audit.frozen)
        }) else {
            return Ok(Some(events.iter().map(|_| None).collect()));
        };
        let (Some(audit), Some(old_price), Some(_)) = (&old.pricing_audit, &old.price, &old.charge)
        else {
            return Ok(None);
        };
        if !audit.frozen || audit.catalog_version != old_price.version {
            return Ok(None);
        }
        let catalog = match self.catalogs.by_version(self.tx, &audit.catalog_version) {
            Ok(catalog) => catalog,
            Err(Error::Catalog(_)) => return Ok(None),
            Err(error) => return Err(error),
        };
        let mut prices = Vec::with_capacity(events.len());
        for event in events {
            let audit = PricingAudit {
                catalog_version: audit.catalog_version.clone(),
                decision: catalog.resolve(SOURCE, event.raw_model.as_deref()),
                frozen: true,
            };
            let Ok(pricing) = EventPricing::estimate_catalog(audit, &event.tokens) else {
                return Ok(None);
            };
            if pricing.charge.is_none()
                || pricing
                    .price
                    .as_ref()
                    .is_none_or(|price| price.multiplier != old_price.multiplier)
            {
                return Ok(None);
            }
            prices.push(Some(pricing));
        }
        Ok(Some(prices))
    }

    fn book_step(&mut self, event: &Candidate, pricing: Option<EventPricing>) -> Result<()> {
        let seq = insert_with_pricing(self.tx, &mut self.catalogs, event, pricing)?;
        self.tx.execute(
            "UPDATE kimi_steps SET booked_seq = ?2 WHERE step_key = ?1",
            params![event.key, seq],
        )?;
        self.effects.inserted += 1;
        Ok(())
    }

    fn project_step(
        &mut self,
        step: &StepState,
        new_alias: bool,
        recent: Option<&mut crate::recent::Observation>,
    ) -> Result<()> {
        let Some(mut event) = step.as_candidate().filter(|_| !step.conflicted) else {
            return Ok(());
        };
        let old = get_event(self.tx, SOURCE, &event.key)?;
        match (step.booked_seq, old) {
            (None, None) if step.turn.is_none() => {
                self.book_step(&event, None)?;
                if let Some(recent) = recent {
                    recent.inserted(
                        &event,
                        step.terminal.as_ref().and_then(|usage| usage.generation_ms),
                    );
                }
            }
            (Some(seq), Some(old))
                if new_alias
                    && matches_owned(&old, seq, &event)
                    && old.row.raw_model != event.raw_model =>
            {
                event.revision = old
                    .row
                    .revision
                    .checked_add(1)
                    .ok_or(Error::InvalidKimiBatch)?;
                self.effects
                    .event(write_event(self.tx, &mut self.catalogs, SOURCE, &event)?);
            }
            _ => (),
        }
        Ok(())
    }
}

type Rejection = Option<&'static str>;

enum StepObservation<'a> {
    Terminal(&'a Measurement),
    Alias(&'a str),
}
enum KnownStepObservation<'a> {
    Terminal(Measurement),
    Alias(&'a str),
}

struct TurnState {
    id: Identity,
    fallback: Option<Measurement>,
    booked_seq: Option<u64>,
    closed: bool,
    finalized: bool,
    coverage_conflict: bool,
    fallback_conflict: bool,
}

#[derive(Clone, Default, Eq, PartialEq)]
struct StepState {
    turn: Option<String>,
    id: Option<Identity>,
    terminal: Option<Measurement>,
    model_alias: Option<String>,
    booked_seq: Option<u64>,
    covered: bool,
    conflicted: bool,
}

impl StepState {
    fn is_pending(&self) -> bool {
        self.terminal.is_some() && self.booked_seq.is_none()
    }

    fn as_candidate(&self) -> Option<Candidate> {
        let usage = self.terminal.as_ref()?;
        Some(candidate(
            self.id.as_ref()?,
            true,
            usage,
            self.model_alias.as_ref().or(usage.model.as_ref()),
        ))
    }
}

fn read_turn(db: &Connection, key: &str) -> rusqlite::Result<Option<TurnState>> {
    db.query_row(
        "SELECT session, agent, parent_agent, fallback, booked_seq, closed, finalized, coverage_conflict, fallback_conflict \
         FROM kimi_turns WHERE turn_key = ?1", [key], |row| Ok(TurnState {
            id: Identity { key: key.into(), session: row.get(0)?, agent: row.get(1)?, parent_agent: row.get(2)? },
            fallback: decode_optional(row, 3)?, booked_seq: row.get(4)?, closed: row.get(5)?, finalized: row.get(6)?,
            coverage_conflict: row.get(7)?, fallback_conflict: row.get(8)?,
        }),
    ).optional()
}

fn read_step(db: &Connection, key: &str) -> rusqlite::Result<Option<StepState>> {
    db.query_row(
        "SELECT turn_key, session, agent, parent_agent, terminal, model_alias, booked_seq, covered, conflicted \
         FROM kimi_steps WHERE step_key = ?1", [key], |row| {
            let session: Option<String> = row.get(1)?;
            let id = if let Some(session) = session {
                Some(Identity { key: key.into(), session, agent: row.get(2)?, parent_agent: row.get(3)? })
            } else { None };
            Ok(StepState {
                turn: row.get(0)?, id, terminal: decode_optional(row, 4)?, model_alias: row.get(5)?,
                booked_seq: row.get(6)?, covered: row.get(7)?, conflicted: row.get(8)?,
            })
        },
    ).optional()
}

fn member_keys(db: &Connection, key: &str, closed: bool) -> rusqlite::Result<BTreeSet<String>> {
    let mut query = db.prepare(if closed {
        "SELECT step_key FROM kimi_steps WHERE turn_key = ?1 AND covered = 1"
    } else {
        "SELECT step_key FROM kimi_steps WHERE turn_key = ?1 AND terminal IS NOT NULL"
    })?;
    query.query_map([key], |row| row.get(0))?.collect()
}

fn member_count(db: &Connection, key: &str) -> rusqlite::Result<usize> {
    db.query_row(
        "SELECT COUNT(*) FROM kimi_steps WHERE turn_key = ?1",
        [key],
        |row| row.get(0),
    )
}

fn normalized(usage: &Measurement) -> Option<Measurement> {
    let tokens = usage.tokens.normalized().ok()?;
    if buckets(&tokens).into_iter().all(|count| count.is_none())
        || usage
            .model
            .as_deref()
            .is_some_and(|model| !valid_label(model))
    {
        return None;
    }
    Some(Measurement {
        tokens,
        ..usage.clone()
    })
}

fn buckets(tokens: &Tokens) -> [Option<u64>; 5] {
    let input_total = tokens.total_input.or_else(|| {
        tokens
            .new_input?
            .checked_add(tokens.cache_read?)?
            .checked_add(tokens.cache_write?)
    });
    [
        tokens.new_input,
        tokens.cache_read,
        tokens.cache_write,
        tokens.output,
        input_total,
    ]
}

fn agrees_with_fallback(fallback: Option<&Measurement>, steps: &[StepState]) -> bool {
    fallback.is_none_or(|fallback| {
        buckets(&fallback.tokens)
            .into_iter()
            .enumerate()
            .all(|(index, known)| {
                known.is_none_or(|known| {
                    steps.iter().try_fold(0_u64, |sum, step| {
                        sum.checked_add(buckets(&step.terminal.as_ref()?.tokens)[index]?)
                    }) == Some(known)
                })
            })
    })
}

fn matches_owned(old: &StoredEvent, seq: u64, event: &Candidate) -> bool {
    old.row.first_ingest_seq == seq
        && old.row.session == event.session
        && old.row.response == event.response
        && old.row.occurred_at_ms == event.occurred_at_ms
        && old.row.tokens == event.tokens
}

fn candidate(id: &Identity, step: bool, usage: &Measurement, model: Option<&String>) -> Candidate {
    Candidate {
        key: id.key.clone(),
        revision: INITIAL_REVISION,
        occurred_at_ms: usage.occurred_at_ms,
        session: Some(id.session.clone()),
        response: step.then(|| id.key.clone()),
        raw_model: model.cloned(),
        tokens: usage.tokens.clone(),
        price: None,
    }
}

fn insert(tx: &Transaction<'_>, catalogs: &mut CatalogSnapshots, event: &Candidate) -> Result<u64> {
    insert_with_pricing(tx, catalogs, event, None)
}

fn insert_with_pricing(
    tx: &Transaction<'_>,
    catalogs: &mut CatalogSnapshots,
    event: &Candidate,
    pricing: Option<EventPricing>,
) -> Result<u64> {
    if !matches!(
        write_event_with_initial_pricing(tx, catalogs, SOURCE, event, pricing)?,
        EventWrite::Inserted
    ) {
        return Err(Error::RevisionConflict {
            key: event.key.clone(),
            revision: event.revision,
        });
    }
    Ok(get_event(tx, SOURCE, &event.key)?
        .ok_or_else(|| Error::InvalidEvent {
            key: event.key.clone(),
            reason: "event insert lost".into(),
        })?
        .row
        .first_ingest_seq)
}
