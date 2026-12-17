use std::ops::AddAssign;

use super::EventWrite;

/// Committed changes to usage rows, unresolved measurements and isolation records.
/// Retiring a fallback and inserting its replacements are reported separately.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Effects {
    pub inserted: u128,
    pub corrected: u128,
    pub removed: u128,
    pub pending_added: u128,
    pub pending_updated: u128,
    pub pending_resolved: u128,
    pub isolated_added: u128,
}

impl Effects {
    /// Call only when the retained evidence actually changed; (true, true) is a refinement.
    pub(super) fn pending_transition(&mut self, before: bool, after: bool) {
        match (before, after) {
            (false, true) => self.pending_added += 1,
            (true, true) => self.pending_updated += 1,
            (true, false) => self.pending_resolved += 1,
            (false, false) => (),
        }
    }

    pub(super) fn event(&mut self, write: EventWrite) {
        match write {
            EventWrite::Inserted => self.inserted += 1,
            EventWrite::Corrected(_) => self.corrected += 1,
            EventWrite::Unchanged => (),
        }
    }
}

impl AddAssign for Effects {
    fn add_assign(&mut self, rhs: Self) {
        self.inserted += rhs.inserted;
        self.corrected += rhs.corrected;
        self.removed += rhs.removed;
        self.pending_added += rhs.pending_added;
        self.pending_updated += rhs.pending_updated;
        self.pending_resolved += rhs.pending_resolved;
        self.isolated_added += rhs.isolated_added;
    }
}
