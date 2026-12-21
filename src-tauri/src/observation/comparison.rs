use super::{Key, Witness};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Comparison {
    records: usize,
    keyed_records: usize,
    distinct_keys: usize,
    repeated_keys: usize,
    cross_file_keys: usize,
    cross_file: CrossFile,
    matching_keys: usize,
    conflicting_keys: usize,
    inconclusive_keys: usize,
    contexts: usize,
    parent_references: usize,
    linked_parents: usize,
    ambiguous_parents: usize,
}

#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct CrossFile {
    matching: usize,
    conflicting: usize,
    inconclusive: usize,
    same_meters: usize,
    same_models: usize,
    same_durations: usize,
}

#[derive(Serialize)]
pub(super) struct SnapshotKeys {
    before: usize,
    after: usize,
    shared: usize,
    #[serde(flatten)]
    agreement: CrossFile,
}

/// Same four-part keys across two observation times. Repetitions confined to
/// either time are never counted as matches between times.
pub(super) fn snapshot_keys(old: Vec<Witness>, new: Vec<Witness>) -> SnapshotKeys {
    let count = |rows: &[Witness]| {
        rows.iter()
            .filter_map(|row| match row {
                Witness::Receipt { key, .. } => *key,
                _ => None,
            })
            .collect::<BTreeSet<_>>()
            .len()
    };
    let before = count(&old);
    let after = count(&new);
    let pair = compare(&[old, new]);
    SnapshotKeys {
        before,
        after,
        shared: pair.cross_file_keys,
        agreement: pair.cross_file,
    }
}

#[derive(PartialEq)]
struct Fields<'a> {
    context: Option<&'a Key>,
    turn: Option<&'a Key>,
    model: Option<&'a Key>,
    values: &'a [Option<u64>; 5],
    duration: Option<u64>,
}

fn disagrees<T: Eq>(mut known: impl Iterator<Item = T>) -> bool {
    known
        .next()
        .is_some_and(|first| known.any(|other| other != first))
}

fn conflicting(group: &[(usize, Fields<'_>)]) -> bool {
    let fields = group.iter().map(|(_, fields)| fields);
    disagrees(fields.clone().filter_map(|f| f.context))
        || disagrees(fields.clone().filter_map(|f| f.turn))
        || disagrees(fields.clone().filter_map(|f| f.model))
        || disagrees(fields.clone().filter_map(|f| f.duration))
        || (0..5).any(|i| disagrees(fields.clone().filter_map(|f| f.values[i])))
}

type Parents<'a> = BTreeMap<&'a Key, BTreeSet<&'a Key>>;

// Iterative Kosaraju: an edge is cyclic exactly when both ends share a component.
// Keep every fork in the graph so a conflicting fork cannot hide a cycle.
fn components<'a>(nodes: &Parents<'a>) -> BTreeMap<&'a Key, &'a Key> {
    let mut children: BTreeMap<&Key, Vec<&Key>> = BTreeMap::new();
    for (&child, parents) in nodes {
        for &parent in parents {
            children.entry(parent).or_default().push(child);
        }
    }
    let mut seen = BTreeSet::new();
    let mut order = Vec::new();
    for &start in nodes.keys() {
        let mut stack = vec![(start, false)];
        while let Some((node, finished)) = stack.pop() {
            if finished {
                order.push(node);
            } else if seen.insert(node) {
                stack.push((node, true));
                if let Some(next) = children.get(node) {
                    stack.extend(next.iter().map(|&child| (child, false)));
                }
            }
        }
    }
    let mut roots = BTreeMap::new();
    for root in order.into_iter().rev() {
        let mut stack = vec![root];
        while let Some(node) = stack.pop() {
            if seen.remove(node) {
                roots.insert(node, root);
                stack.extend(nodes[node].iter().copied());
            }
        }
    }
    roots
}

pub(super) fn compare(files: &[Vec<Witness>]) -> Comparison {
    let mut counts = Comparison::default();
    let mut nodes = Parents::new();
    let mut groups = BTreeMap::new();
    for (file, witnesses) in files.iter().enumerate() {
        for witness in witnesses {
            match witness {
                Witness::Context { node, parent } => {
                    nodes.entry(node).or_default().extend(parent.iter());
                }
                Witness::Receipt {
                    key,
                    context,
                    turn,
                    model,
                    values,
                    duration,
                } => {
                    counts.records += 1;
                    let Some(key) = key else { continue };
                    counts.keyed_records += 1;
                    let fields = Fields {
                        context: context.as_ref(),
                        turn: turn.as_ref(),
                        model: model.as_ref(),
                        values,
                        duration: *duration,
                    };
                    groups
                        .entry(key)
                        .or_insert_with(Vec::new)
                        .push((file, fields));
                }
            }
        }
    }
    counts.contexts = nodes.len();
    let roots = components(&nodes);
    for (child, parents) in &nodes {
        let Some(parent) = parents.first() else {
            continue;
        };
        counts.parent_references += 1;
        if parents.len() > 1 || roots.get(child) == roots.get(parent) {
            counts.ambiguous_parents += 1;
        } else if nodes.contains_key(parent) {
            counts.linked_parents += 1;
        }
    }
    counts.distinct_keys = groups.len();
    for group in groups.values().filter(|g| g.len() > 1) {
        counts.repeated_keys += 1;
        let (first_file, first) = &group[0];
        let across = group.iter().any(|(file, _)| file != first_file);
        if across {
            counts.cross_file_keys += 1;
            let mut fields = group.iter().map(|(_, fields)| fields);
            counts.cross_file.same_meters += usize::from(
                first.values.iter().any(Option::is_some)
                    && fields.clone().all(|f| f.values == first.values),
            );
            counts.cross_file.same_models += usize::from(
                first.model.is_some() && fields.clone().all(|f| f.model == first.model),
            );
            counts.cross_file.same_durations += usize::from(
                first.duration.is_some() && fields.all(|f| f.duration == first.duration),
            );
        }
        if conflicting(group) {
            counts.conflicting_keys += 1;
            counts.cross_file.conflicting += usize::from(across);
        } else if first.context.is_some()
            && first.turn.is_some()
            && first.model.is_some()
            && first.values.iter().any(Option::is_some)
            && group.iter().all(|(_, fields)| fields == first)
        {
            counts.matching_keys += 1;
            counts.cross_file.matching += usize::from(across);
        } else {
            counts.inconclusive_keys += 1;
            counts.cross_file.inconclusive += usize::from(across);
        }
    }
    counts
}
