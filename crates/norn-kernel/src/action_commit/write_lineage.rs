//! Per-property lineage of a transition target, split from the action's
//! program counter by the checker's derive-totality and presence answers.
//!
//! A total derive cannot refuse, so its slice operands reach only the target
//! properties its field is patched into; every other changed property keeps
//! the program-counter reads. A precondition read compared only against null
//! contributes only the markings whose mask hides presence. Anything this
//! split cannot attribute stays on the whole-row lineage path.

use std::collections::{BTreeMap, BTreeSet};

use norn_checker::ifc::totality::{DeriveTypes, presence_only_reads, total_derives};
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

fn slice_pairs(expression: &str) -> Option<BTreeSet<Pair>> {
    norn_expr::expression_read_paths_with_closures(expression, "slice")
        .ok()?
        .into_iter()
        .map(|path| {
            let [entry, property] = path.as_slice() else {
                return None;
            };
            Some((entry.clone(), property.clone()))
        })
        .collect()
}

fn input_fields(expression: &str) -> Option<BTreeSet<String>> {
    norn_expr::expression_read_paths_with_closures(expression, "input")
        .ok()?
        .into_iter()
        .map(|path| path.first().cloned())
        .collect()
}

/// The slice operands each total-derived field carries, through earlier
/// total derives it reads.
fn total_sources(
    action: &ActionRoot,
    total: &BTreeSet<usize>,
) -> Option<BTreeMap<String, BTreeSet<Pair>>> {
    let mut sources: BTreeMap<String, BTreeSet<Pair>> = BTreeMap::new();
    for step in total.iter().filter_map(|index| action.derive.get(*index)) {
        let mut pairs = slice_pairs(step.expression.as_str())?;
        for field in input_fields(step.expression.as_str())? {
            if let Some(upstream) = sources.get(&field) {
                pairs.extend(upstream.iter().cloned());
            }
        }
        sources.entry(step.field.clone()).or_default().extend(pairs);
    }
    Some(sources)
}

fn without_derives(action: &ActionRoot, keep: &BTreeSet<usize>, preconditions: bool) -> ActionRoot {
    let mut copy = action.clone();
    copy.derive = keep
        .iter()
        .filter_map(|index| action.derive.get(*index))
        .cloned()
        .collect();
    if !preconditions {
        copy.preconditions.clear();
    }
    copy
}

/// Split `full` for a transition whose derives the checker proves total.
/// `None` keeps the ordinary whole-target lineage.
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
    let total = total_derives(action, &KernelTypes(catalog));
    let presence: BTreeSet<Pair> = action
        .preconditions
        .iter()
        .flat_map(|condition| presence_only_reads(condition.as_str()))
        .collect();
    if total.is_empty() && presence.is_empty() {
        return None;
    }
    let total_fields: BTreeSet<String> = total
        .iter()
        .filter_map(|index| action.derive.get(*index))
        .map(|step| step.field.clone())
        .collect();
    let fallible: BTreeSet<usize> = (0..action.derive.len())
        .collect::<BTreeSet<_>>()
        .difference(&total)
        .copied()
        .collect();
    let mut program_counter = BTreeSet::new();
    let mut fallible_inputs = BTreeSet::new();
    for condition in &action.preconditions {
        fallible_inputs.extend(input_fields(condition.as_str())?);
        let reads = slice_pairs(condition.as_str())?;
        let only = presence_only_reads(condition.as_str());
        program_counter.extend(reads.difference(&only).cloned());
    }
    for step in fallible
        .iter()
        .filter_map(|index| action.derive.get(*index))
    {
        program_counter.extend(slice_pairs(step.expression.as_str())?);
        fallible_inputs.extend(input_fields(step.expression.as_str())?);
    }
    if !fallible_inputs.is_disjoint(&total_fields) {
        return None;
    }
    let counter_action = without_derives(action, &fallible, true);
    let bare_action = without_derives(action, &fallible, false);
    let (references, counter_reads) = build_reference_property_reads(
        catalog,
        &counter_action,
        commit,
        target,
        effective_input,
        predicate_members,
    )?;
    let (bare_references, bare_reads) = build_reference_property_reads(
        catalog,
        &bare_action,
        commit,
        target,
        effective_input,
        predicate_members,
    )?;
    if references != full.0 || bare_references != full.0 {
        return None;
    }
    let model = crate::CommitModel::new(catalog);
    let keys = canonical_slice_keys(catalog, action, effective_input)?;
    let key_of = |entry: &str| keys.get(entry).cloned();
    let keyed = |pairs: &BTreeSet<Pair>| -> BTreeSet<(FactKey, String)> {
        pairs
            .iter()
            .filter_map(|(entry, property)| Some((key_of(entry)?, property.clone())))
            .collect()
    };
    let presence_keys: BTreeSet<(FactKey, String)> = keyed(&presence)
        .difference(&keyed(&program_counter))
        .cloned()
        .collect();
    let bare: BTreeSet<(FactKey, String)> = bare_reads
        .iter()
        .flat_map(|(read, props)| {
            let canonical = model.canonical(&read.key);
            props
                .iter()
                .map(move |property| (canonical.clone(), property.clone()))
        })
        .collect();
    let only_keys: BTreeSet<(FactKey, String)> = presence_keys.difference(&bare).cloned().collect();
    let mut property_reads = Vec::with_capacity(counter_reads.len());
    let mut presence_reads = Vec::new();
    for (read, props) in counter_reads {
        let canonical = model.canonical(&read.key);
        let props: BTreeSet<(FactKey, String)> = props
            .into_iter()
            .map(|property| (canonical.clone(), property))
            .collect();
        let only: Vec<String> = props
            .intersection(&only_keys)
            .map(|(_, property)| property.clone())
            .collect();
        if !only.is_empty() {
            presence_reads.push((read.clone(), only));
        }
        let kept = props.difference(&only_keys);
        property_reads.push((read, kept.map(|(_, property)| property.clone()).collect()));
    }
    let sources = total_sources(action, &total)?;
    let mut write_reads = Vec::new();
    for (property, field) in set_fields {
        let Some(pairs) = sources.get(field) else {
            continue;
        };
        let mut reads = Vec::new();
        for (entry, operand) in pairs {
            let key = key_of(entry)?;
            for (read, _) in full
                .1
                .iter()
                .filter(|(read, _)| model.canonical(&read.key) == key)
            {
                reads.push((read.clone(), vec![operand.clone()]));
            }
        }
        if !reads.is_empty() {
            write_reads.push((target.clone(), property.as_str().to_owned(), reads));
        }
    }
    Some(ActionWriteLineage {
        counter: property_reads,
        presence: presence_reads,
        values: write_reads,
    })
}
