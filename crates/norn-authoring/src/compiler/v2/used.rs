use std::collections::{BTreeMap, BTreeSet};

use norn_ir::v2::core::{Block, CoreProgram, Op};
use norn_ir::v2::idx::{Idx as _, IdxVec, ParamId};
use norn_ir::v2::ty::CoreType;
use norn_ir::{SliceDeclaration, SliceKey};

#[cfg(test)]
mod laws;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct UsedParts {
    pub(super) params: BTreeMap<String, CoreType>,
    pub(super) slice: Vec<SliceDeclaration>,
    pub(super) core: CoreProgram,
}

pub(super) fn used_parts(
    core: &CoreProgram,
    inputs: &BTreeMap<String, CoreType>,
    slice: &[SliceDeclaration],
) -> Option<UsedParts> {
    let (named, records) = used_names(core, slice);
    let mut kept = CoreProgram {
        params: IdxVec::new(),
        tables: core.tables.clone(),
        body: core.body.clone(),
    };
    let mut numbers = Vec::new();
    for param in core.params.iter() {
        numbers.push(if named.contains(param.name.as_str()) {
            Some(kept.params.push(param.clone()).ok()?)
        } else {
            None
        });
    }
    renumber(&mut kept.body, &numbers);
    for table in kept.tables.iter_mut() {
        for arm in table.arms.iter_mut() {
            renumber(&mut arm.body, &numbers);
            if let Some(guard) = &mut arm.guard {
                renumber(guard, &numbers);
            }
        }
    }
    (inputs_read(&kept) == inputs_read(core)).then(|| UsedParts {
        params: inputs
            .iter()
            .filter(|(name, _)| named.contains(name.as_str()))
            .map(|(name, ty)| (name.clone(), ty.clone()))
            .collect(),
        slice: slice
            .iter()
            .filter(|entry| records.contains(entry.name.as_str()))
            .cloned()
            .collect(),
        core: kept,
    })
}

fn used_names<'a>(
    core: &'a CoreProgram,
    slice: &'a [SliceDeclaration],
) -> (BTreeSet<&'a str>, BTreeSet<&'a str>) {
    let mut inputs = core.used_params();
    let mut records = BTreeSet::new();
    core.each_op(&mut |op| {
        if let Op::Read { path } | Op::Exists { path } = op {
            records.insert(path.alias.as_str());
        }
    });
    loop {
        let before = records.len();
        for entry in slice {
            if records.contains(entry.name.as_str()) {
                let named = names_in(&entry.key);
                if !matches!(entry.key, SliceKey::Link { .. }) {
                    inputs.extend(named.iter().copied());
                }
                records.extend(named);
            }
        }
        if records.len() == before {
            return (inputs, records);
        }
    }
}

fn names_in(key: &SliceKey) -> Vec<&str> {
    match key {
        SliceKey::TriggerObject
        | SliceKey::TriggerBefore
        | SliceKey::TriggerAfter
        | SliceKey::TriggerChanges => Vec::new(),
        SliceKey::Property { from, .. } | SliceKey::Link { from, .. } => vec![from],
        SliceKey::Parameter {
            from, default_from, ..
        } => std::iter::once(from)
            .chain(default_from)
            .map(String::as_str)
            .collect(),
        SliceKey::Predicate { filter, window, .. } => filter
            .values()
            .chain(window.iter().flat_map(|edges| [&edges.start, &edges.end]))
            .map(String::as_str)
            .collect(),
    }
}

fn inputs_read(core: &CoreProgram) -> Vec<Option<&str>> {
    let mut read = Vec::new();
    core.each_op(&mut |op| {
        if let Op::Param { param } = op {
            read.push(core.params.get(*param).map(|param| param.name.as_str()));
        }
    });
    read
}

fn renumber(block: &mut Block, numbers: &[Option<ParamId>]) {
    for binding in &mut block.lets {
        match &mut binding.op {
            Op::Param { param } => {
                let position = usize::try_from(param.raw()).ok();
                if let Some(Some(number)) = position.and_then(|position| numbers.get(position)) {
                    *param = *number;
                }
            }
            Op::If {
                then, otherwise, ..
            } => {
                renumber(then, numbers);
                renumber(otherwise, numbers);
            }
            Op::Fold { step, .. } | Op::AgreeBy { step, .. } => renumber(step, numbers),
            Op::Const { .. }
            | Op::Read { .. }
            | Op::Exists { .. }
            | Op::Un { .. }
            | Op::Bin { .. }
            | Op::Div { .. }
            | Op::ScaledBinary { .. }
            | Op::DateAddMonths { .. }
            | Op::IntervalsOverlap { .. }
            | Op::StartsWith { .. }
            | Op::Take { .. }
            | Op::Tokens { .. }
            | Op::DaysBetween { .. }
            | Op::SecondsBetween { .. }
            | Op::AddDays { .. }
            | Op::AddSeconds { .. }
            | Op::ResolveLocalTimestamp { .. }
            | Op::Tally { .. }
            | Op::ListQuery { .. }
            | Op::Match { .. }
            | Op::Unwrap { .. }
            | Op::Record { .. }
            | Op::List { .. }
            | Op::ListConcat { .. }
            | Op::Field { .. }
            | Op::Declassify { .. }
            | Op::Endorse { .. }
            | Op::ReadSetting { .. } => {}
        }
    }
}
