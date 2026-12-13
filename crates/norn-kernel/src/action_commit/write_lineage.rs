//! Per-property lineage of a transition target, split from the action's
//! program counter by the checker's derive-totality answer.
//!
//! A total derive no precondition or fallible derive reads cannot refuse, so
//! its slice operands reach only the target properties its field is patched
//! into; every other changed property keeps the program-counter reads.
//! Anything this split cannot attribute stays on the whole-row lineage path.

use std::collections::{BTreeMap, BTreeSet};

use norn_checker::ifc::totality::{DeriveTypes, pc_free_derives};
use norn_ir::{ActionEffectProgram, ActionRoot, ObjectTypeName};

use crate::cell_host::{CellCommit, FactKey, JsonObject};
use crate::decision_commit::TypeCatalog;

use super::receipt::ActionWriteLineage;
use super::reference_proof::{
    ReferenceReadSplits, build_reference_property_reads, canonical_slice_keys,
};

/// The kernel catalog as the checker's derive-totality oracle.
pub(super) struct KernelTypes<'a, 'b>(pub(super) &'a TypeCatalog<'b>);

impl DeriveTypes for KernelTypes<'_, '_> {
    fn variants(&self, declared: &str) -> Vec<&norn_checker::EffectiveObjectType> {
        let mut descendants: BTreeMap<ObjectTypeName, Vec<ObjectTypeName>> = BTreeMap::new();
        for ty in self.0.object_type_names() {
            for ancestor in self.0.lineage(&ty) {
                descendants.entry(ancestor).or_default().push(ty.clone());
            }
        }
        descendants
            .remove(&ObjectTypeName(declared.to_owned()))
            .unwrap_or_default()
            .iter()
            .map(|ty| self.0.effective_type(ty))
            .collect::<Option<Vec<_>>>()
            .unwrap_or_default()
    }

    fn governed(&self, object: &norn_checker::EffectiveObjectType) -> bool {
        matches!(
            object.invariants,
            norn_checker::entity_instance::InvariantPresence::Declared
        ) || self
            .0
            .governing_laws(&object.name)
            .map_or(true, |laws| !laws.is_empty())
    }
}

type Pair = (String, String);

fn slice_pairs(expression: &norn_ir::v2::core::CoreProgram) -> Option<BTreeSet<Pair>> {
    let reads = super::work::core_root_reads(expression, "slice").ok()?;
    if reads.whole_root {
        return None;
    }
    reads
        .paths
        .into_iter()
        .map(|path| {
            let [entry, property] = path.as_slice() else {
                return None;
            };
            Some((entry.clone(), property.clone()))
        })
        .collect()
}

fn input_fields(expression: &norn_ir::v2::core::CoreProgram) -> Option<BTreeSet<String>> {
    let reads = super::work::core_root_reads(expression, "input").ok()?;
    if reads.whole_root {
        return None;
    }
    let mut fields: BTreeSet<String> = reads
        .paths
        .into_iter()
        .map(|path| path.first().cloned())
        .collect::<Option<_>>()?;
    fields.extend(super::work::core_flat_self_roots(expression).ok()?);
    Some(fields)
}

/// The slice operands each total-derived field carries, through earlier
/// total derives it reads.
fn total_sources(
    action: &ActionRoot,
    total: &BTreeSet<usize>,
) -> Option<BTreeMap<String, BTreeSet<Pair>>> {
    let mut sources: BTreeMap<String, BTreeSet<Pair>> = BTreeMap::new();
    for step in total.iter().filter_map(|index| action.derive.get(*index)) {
        let mut pairs = slice_pairs(&step.expression)?;
        for field in input_fields(&step.expression)? {
            if let Some(upstream) = sources.get(&field) {
                pairs.extend(upstream.iter().cloned());
            }
        }
        sources.entry(step.field.clone()).or_default().extend(pairs);
    }
    Some(sources)
}

fn needs_field(fields: &BTreeSet<String>, field: &str) -> bool {
    fields.contains(field)
}

fn without_derives(action: &ActionRoot, keep: &BTreeSet<usize>) -> ActionRoot {
    let mut copy = action.clone();
    copy.derive = keep
        .iter()
        .filter_map(|index| action.derive.get(*index))
        .cloned()
        .collect();
    copy
}

/// Split `full` for a transition whose derives the checker proves total and
/// free of the program counter. `None` keeps the ordinary whole-target
/// lineage, as for a commit that mutates links: the host labels links from
/// the program counter alone, and a link may name a derived field.
pub(super) fn split<E, C, I>(
    catalog: &TypeCatalog<'_>,
    action: &ActionRoot,
    (commit, target, effective_input): (&CellCommit<E, C, I>, &FactKey, &JsonObject),
    predicate_members: &BTreeSet<FactKey>,
    full: &ReferenceReadSplits,
) -> Option<ActionWriteLineage> {
    let Some(ActionEffectProgram::FireTransition { set_fields, .. }) = &action.effect_program
    else {
        return None;
    };
    if !commit.links.is_empty() {
        return None;
    }
    let free = pc_free_derives(action, &KernelTypes(catalog));
    if free.is_empty() {
        return None;
    }
    let mut used_fields: BTreeSet<String> = set_fields.values().cloned().collect();
    let mut split_derives = BTreeSet::new();
    for &index in free.iter().rev() {
        let Some(step) = action.derive.get(index) else {
            continue;
        };
        if needs_field(&used_fields, &step.field) {
            split_derives.insert(index);
            used_fields.extend(input_fields(&step.expression)?);
        }
    }
    if split_derives.is_empty() {
        return None;
    }
    let all: BTreeSet<usize> = (0..action.derive.len()).collect();
    let counter_derives: BTreeSet<usize> = all.difference(&split_derives).copied().collect();
    let (references, counter) = build_reference_property_reads(
        catalog,
        &without_derives(action, &counter_derives),
        commit,
        target,
        effective_input,
        predicate_members,
    )?;
    if references != full.0 {
        return None;
    }
    let model = crate::CommitModel::new(catalog);
    let keys = canonical_slice_keys(catalog, action, effective_input)?;
    let sources = total_sources(action, &split_derives)?;
    let mut write_reads = Vec::new();
    for (property, field) in set_fields {
        let Some(pairs) = sources.get(field) else {
            continue;
        };
        let mut reads = Vec::new();
        for (entry, operand) in pairs {
            let key = keys.get(entry)?;
            for (read, _) in full
                .1
                .iter()
                .filter(|(read, _)| model.canonical(&read.key) == *key)
            {
                reads.push((read.clone(), vec![operand.clone()]));
            }
        }
        if !reads.is_empty() {
            write_reads.push((target.clone(), property.as_str().to_owned(), reads));
        }
    }
    Some(ActionWriteLineage {
        counter,
        values: write_reads,
    })
}
