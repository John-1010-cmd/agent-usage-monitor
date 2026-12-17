use std::collections::{BTreeMap, btree_map::Entry};

use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use serde::{Deserialize, Serialize};

use crate::{
    claude::{Fact, Snapshot, Stamp},
    kimi::Checkpoint,
    pricing::Tokens,
};

use super::{
    Candidate, CatalogSnapshots, Effects, Error, EventWrite, Ledger, Result, decode, encode,
    get_event, read_cursor, read_source_revision, record_revision, write_event,
};

const SOURCE: &str = "claude";
const INITIAL_REVISION: u64 = 1;

impl Ledger {
    pub(crate) fn claude_checkpoint(&self, stream: &str) -> Result<Option<Checkpoint>> {
        Ok(read_checkpoint(&self.db, stream)?)
    }

    pub(crate) fn commit_claude(
        &self,
        stream: &str,
        expected_source_revision: u64,
        previous: Option<&Checkpoint>,
        next: &Checkpoint,
        facts: &[(u64, Fact)],
    ) -> Result<Effects> {
        let tx = Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate)?;
        guard_batch(&tx, stream, expected_source_revision, previous, next, facts)?;
        let mut messages = BTreeMap::new();
        let mut pending = BTreeMap::new();
        for (_, fact) in facts {
            match fact {
                Fact::Ignore => {}
                Fact::Snapshot { message_id, data } => {
                    observe(&tx, &mut messages, message_id, Fields::from(data))?;
                }
                Fact::Fragment {
                    association,
                    request_id,
                    data,
                } => {
                    observe_link(
                        &tx,
                        &mut messages,
                        &mut pending,
                        association,
                        request_id,
                        LinkFact::Fragment(data),
                    )?;
                }
                Fact::Proof {
                    association,
                    request_id,
                    message_id,
                } => {
                    observe_link(
                        &tx,
                        &mut messages,
                        &mut pending,
                        association,
                        request_id,
                        LinkFact::Proof(message_id),
                    )?;
                }
            }
        }
        let mut catalogs = CatalogSnapshots::default();
        let mut effects = Effects::default();
        for (_, (before, after)) in pending {
            effects.pending_transition(before, after);
        }
        for (key, update) in messages {
            effects.event(book(&tx, &mut catalogs, key, update)?);
        }
        tx.execute(
            "INSERT INTO claude_checkpoints (stream, position, stamp) VALUES (?1, ?2, ?3) \
             ON CONFLICT (stream) DO UPDATE SET position = excluded.position, stamp = excluded.stamp",
            params![stream, next.offset.to_string(), next.stamp],
        )?;
        tx.execute(
            "INSERT INTO ingest_cursors (source, stream, position) VALUES (?1, ?2, ?3) \
             ON CONFLICT (source, stream) DO UPDATE SET position = excluded.position",
            params![SOURCE, stream, next.offset.to_string()],
        )?;
        record_revision(&tx, SOURCE, effects.corrected != 0)?;
        tx.commit()?;
        Ok(effects)
    }

    /// The strongest source evidence, independent of the local event revision.
    pub fn claude_stamp(&self, message_id: &str) -> Result<Option<Stamp>> {
        Ok(read_message(&self.db, message_id)?.map(|(state, _)| state.evidence.stamp))
    }

    pub fn claude_pending_count(&self) -> Result<usize> {
        Ok(self.db.query_row(
            "SELECT COUNT(*) FROM claude_links WHERE pending_state IS NOT NULL",
            [],
            |row| row.get(0),
        )?)
    }
}

fn read_checkpoint(db: &Connection, stream: &str) -> rusqlite::Result<Option<Checkpoint>> {
    db.query_row(
        "SELECT position, stamp FROM claude_checkpoints WHERE stream = ?1",
        [stream],
        |row| {
            Ok(Checkpoint {
                offset: decode(row, 0)?,
                stamp: row.get(1)?,
            })
        },
    )
    .optional()
}

fn guard_batch(
    tx: &Transaction<'_>,
    stream: &str,
    expected_revision: u64,
    previous: Option<&Checkpoint>,
    next: &Checkpoint,
    facts: &[(u64, Fact)],
) -> Result<()> {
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
        return Err(Error::ClaudeCheckpointConflict);
    }
    if next.offset < from {
        return Err(Error::CursorRewind {
            from,
            through: next.offset,
        });
    }
    if next.stamp.is_empty()
        || facts.first().map(|(offset, _)| *offset) != Some(from)
        || facts
            .last()
            .is_none_or(|(offset, _)| *offset >= next.offset)
        || facts.windows(2).any(|pair| pair[0].0 >= pair[1].0)
    {
        return Err(Error::InvalidClaudeBatch);
    }
    Ok(())
}

#[derive(Deserialize, Serialize)]
struct Field<T> {
    stamp: Stamp,
    value: T,
}

impl<T: Eq> Field<T> {
    fn merge(into: &mut Option<Self>, from: Option<Self>, name: &'static str) -> Result<bool> {
        let Some(from) = from else { return Ok(false) };
        if let Some(current) = into {
            if current.stamp == from.stamp && current.value != from.value {
                return Err(Error::ClaudeEvidenceConflict(name));
            }
            if current.stamp >= from.stamp {
                return Ok(false);
            }
        }
        *into = Some(from);
        Ok(true)
    }
}

impl<T: Clone> Field<T> {
    fn value(field: &Option<Self>) -> Option<T> {
        field.as_ref().map(|field| field.value.clone())
    }
}

#[derive(Deserialize, Serialize)]
struct Fields {
    stamp: Stamp,
    new_input: Option<Field<u64>>,
    cache_read: Option<Field<u64>>,
    cache_write: Option<Field<u64>>,
    output: Option<Field<u64>>,
    total_input: Option<Field<u64>>,
    model: Option<Field<String>>,
    occurred_at_ms: Option<Field<i64>>,
}

impl From<&Snapshot> for Fields {
    fn from(snapshot: &Snapshot) -> Self {
        fn field<T>(stamp: Stamp, value: Option<T>) -> Option<Field<T>> {
            value.map(|value| Field { stamp, value })
        }
        let stamp = snapshot.stamp;
        let tokens = &snapshot.tokens;
        Self {
            stamp,
            new_input: field(stamp, tokens.new_input),
            cache_read: field(stamp, tokens.cache_read),
            cache_write: field(stamp, tokens.cache_write),
            output: field(stamp, tokens.output),
            total_input: field(stamp, tokens.total_input),
            model: field(stamp, snapshot.model.clone()),
            occurred_at_ms: field(stamp, snapshot.occurred_at_ms),
        }
    }
}

impl Fields {
    fn merge(&mut self, from: Self) -> Result<bool> {
        let mut changed = from.stamp > self.stamp;
        self.stamp = self.stamp.max(from.stamp);
        changed |= Field::merge(&mut self.new_input, from.new_input, "new input tokens")?;
        changed |= Field::merge(&mut self.cache_read, from.cache_read, "cache read tokens")?;
        changed |= Field::merge(
            &mut self.cache_write,
            from.cache_write,
            "cache write tokens",
        )?;
        changed |= Field::merge(&mut self.output, from.output, "output tokens")?;
        changed |= Field::merge(
            &mut self.total_input,
            from.total_input,
            "total input tokens",
        )?;
        changed |= Field::merge(&mut self.model, from.model, "model")?;
        changed |= Field::merge(&mut self.occurred_at_ms, from.occurred_at_ms, "event time")?;
        Ok(changed)
    }

    fn tokens(&self) -> Tokens {
        Tokens {
            new_input: Field::value(&self.new_input),
            cache_read: Field::value(&self.cache_read),
            cache_write: Field::value(&self.cache_write),
            output: Field::value(&self.output),
            total_input: Field::value(&self.total_input),
        }
    }
}

#[derive(Deserialize, Serialize)]
struct MessageState {
    evidence: Fields,
    projection_revision: u64,
}

fn read_message(
    db: &Connection,
    message_id: &str,
) -> rusqlite::Result<Option<(MessageState, u64)>> {
    db.query_row(
        "SELECT state, booked_seq FROM claude_messages WHERE message_id = ?1",
        [message_id],
        |row| Ok((decode(row, 0)?, row.get(1)?)),
    )
    .optional()
}

struct Update {
    evidence: Fields,
    booking: Option<(u64, u64)>,
    changed: bool,
}

fn observe(
    tx: &Transaction<'_>,
    messages: &mut BTreeMap<String, Update>,
    key: &str,
    data: Fields,
) -> Result<()> {
    let update = match messages.entry(key.into()) {
        Entry::Occupied(update) => update.into_mut(),
        Entry::Vacant(update) => match read_message(tx, key)? {
            Some((state, seq)) => update.insert(Update {
                booking: Some((seq, state.projection_revision)),
                evidence: state.evidence,
                changed: false,
            }),
            None => {
                update.insert(Update {
                    evidence: data,
                    booking: None,
                    changed: true,
                });
                return Ok(());
            }
        },
    };
    update.changed |= update.evidence.merge(data)?;
    Ok(())
}

fn book(
    tx: &Transaction<'_>,
    catalogs: &mut CatalogSnapshots,
    key: String,
    update: Update,
) -> Result<EventWrite> {
    let conflict = || Error::ClaudeEvidenceConflict("unavailable message projection");
    let row = get_event(tx, SOURCE, &key)?;
    let occurred_at_ms = Field::value(&update.evidence.occurred_at_ms);
    let raw_model = Field::value(&update.evidence.model);
    let tokens = update
        .evidence
        .tokens()
        .normalized()
        .map_err(|reason| Error::InvalidEvent {
            key: key.clone(),
            reason,
        })?;
    let (revision, projection_changed) = match (update.booking, row.as_ref().map(|row| &row.row)) {
        (None, None) => (INITIAL_REVISION, true),
        (Some((seq, revision)), Some(row))
            if row.first_ingest_seq == seq && row.revision == revision =>
        {
            if !update.changed {
                return Ok(EventWrite::Unchanged);
            }
            if (row.occurred_at_ms, &row.raw_model, &row.tokens)
                == (occurred_at_ms, &raw_model, &tokens)
            {
                (revision, false)
            } else {
                (revision.checked_add(1).ok_or_else(conflict)?, true)
            }
        }
        _ => return Err(conflict()),
    };

    let (seq, write) = if projection_changed {
        let event = Candidate {
            key: key.clone(),
            revision,
            occurred_at_ms,
            raw_model,
            tokens,
            ..Candidate::default()
        };
        match (update.booking, write_event(tx, catalogs, SOURCE, &event)?) {
            (None, EventWrite::Inserted) => {
                let seq = get_event(tx, SOURCE, &key)?
                    .ok_or_else(conflict)?
                    .row
                    .first_ingest_seq;
                (seq, EventWrite::Inserted)
            }
            (Some((seq, _)), EventWrite::Corrected(actual)) if seq == actual => {
                (seq, EventWrite::Corrected(actual))
            }
            _ => return Err(conflict()),
        }
    } else {
        (
            update.booking.ok_or_else(conflict)?.0,
            EventWrite::Unchanged,
        )
    };
    let state = MessageState {
        evidence: update.evidence,
        projection_revision: revision,
    };
    tx.execute(
        "INSERT INTO claude_messages (message_id, state, booked_seq) VALUES (?1, ?2, ?3) \
         ON CONFLICT (message_id) DO UPDATE SET state = excluded.state, booked_seq = excluded.booked_seq",
        params![key, encode(&state)?, seq],
    )?;
    Ok(write)
}

struct Link {
    request_id: String,
    message_id: Option<String>,
    pending: Option<Fields>,
}

enum LinkFact<'a> {
    Fragment(&'a Snapshot),
    Proof(&'a str),
}

fn observe_link(
    tx: &Transaction<'_>,
    messages: &mut BTreeMap<String, Update>,
    transitions: &mut BTreeMap<String, (bool, bool)>,
    association: &str,
    request_id: &str,
    fact: LinkFact<'_>,
) -> Result<()> {
    if association.is_empty() || request_id.is_empty() {
        return Err(Error::InvalidClaudeBatch);
    }
    let mut link = tx
        .query_row(
            "SELECT request_id, message_id, pending_state FROM claude_links WHERE association = ?1",
            [association],
            |row| {
                Ok(Link {
                    request_id: row.get(0)?,
                    message_id: row.get(1)?,
                    pending: super::decode_optional(row, 2)?,
                })
            },
        )
        .optional()?
        .unwrap_or_else(|| Link {
            request_id: request_id.into(),
            message_id: None,
            pending: None,
        });
    if link.request_id != request_id {
        return Err(Error::ClaudeEvidenceConflict(
            "association has a different requestId",
        ));
    }
    let before = link.pending.is_some();
    match fact {
        LinkFact::Fragment(data) => {
            let data = Fields::from(data);
            if let Some(message_id) = &link.message_id {
                return observe(tx, messages, message_id, data);
            }
            if let Some(pending) = &mut link.pending {
                if !pending.merge(data)? {
                    return Ok(());
                }
            } else {
                link.pending = Some(data);
            }
        }
        LinkFact::Proof(message_id) => {
            if let Some(known) = &link.message_id {
                return if known == message_id {
                    Ok(())
                } else {
                    Err(Error::ClaudeEvidenceConflict(
                        "association has a different message.id",
                    ))
                };
            }
            if let Some(pending) = link.pending.take() {
                observe(tx, messages, message_id, pending)?;
            }
            link.message_id = Some(message_id.into());
        }
    }
    let after = link.pending.is_some();
    // Unchanged fragments and already-bound proofs have returned above. Compare the
    // first and final states so a link opened and resolved in one commit counts as neither.
    if before || after {
        transitions
            .entry(association.into())
            .or_insert((before, after))
            .1 = after;
    }
    tx.execute(
        "INSERT INTO claude_links (association, request_id, message_id, pending_state) VALUES (?1, ?2, ?3, ?4) \
         ON CONFLICT (association) DO UPDATE SET message_id = excluded.message_id, pending_state = excluded.pending_state",
        params![association, request_id, link.message_id, link.pending.as_ref().map(encode).transpose()?],
    )?;
    Ok(())
}
