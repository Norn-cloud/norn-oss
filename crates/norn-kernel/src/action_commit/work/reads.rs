//! Static read, clock, and provenance extraction over typed [`CoreProgram`]s.

use std::collections::BTreeSet;

use norn_ir::v2::core::{Block, CoreProgram, Let, Op, ReadPath};
use norn_ir::v2::ty::CoreType;
use norn_ir::{ActionRoot, JsonValue};

/// Static reads of one logical root (`input`, `slice`, `aggregates`, `actor`,
/// `clock`, or a flat field) extracted from a [`CoreProgram`].
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct CoreRootReads {
    pub(crate) whole_root: bool,
    pub(crate) paths: BTreeSet<Vec<String>>,
}

fn visit_core_lets(program: &CoreProgram, visit: &mut impl FnMut(&Let)) {
    fn visit_block(block: &Block, visit: &mut impl FnMut(&Let)) {
        for binding in &block.lets {
            visit(binding);
            match &binding.op {
                Op::If {
                    then, otherwise, ..
                } => {
                    visit_block(then, visit);
                    visit_block(otherwise, visit);
                }
                Op::Fold { step, .. } => visit_block(step, visit),
                Op::Const { .. }
                | Op::Param { .. }
                | Op::Read { .. }
                | Op::Exists { .. }
                | Op::Un { .. }
                | Op::Bin { .. }
                | Op::Div { .. }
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
                | Op::ListConcat { .. }
                | Op::ScaledBinary { .. }
                | Op::Tally { .. }
                | Op::Match { .. }
                | Op::Unwrap { .. }
                | Op::Record { .. }
                | Op::List { .. }
                | Op::Field { .. }
                | Op::Declassify { .. }
                | Op::Endorse { .. }
                | Op::ReadSetting { .. } => {}
            }
        }
    }

    visit_block(&program.body, visit);
    for table in program.tables.iter() {
        for arm in table.arms.iter() {
            if let Some(guard) = &arm.guard {
                visit_block(guard, visit);
            }
            visit_block(&arm.body, visit);
        }
    }
}

fn expand_type_paths(prefix: &[String], ty: &CoreType, out: &mut CoreRootReads) {
    match ty {
        CoreType::Option { inner } => expand_type_paths(prefix, inner, out),
        CoreType::Record { members } if !members.is_empty() => {
            for (name, member_ty) in members {
                let mut next = prefix.to_vec();
                next.push(name.clone());
                expand_type_paths(&next, member_ty, out);
            }
        }
        CoreType::Bool
        | CoreType::Int(_)
        | CoreType::Decimal(_)
        | CoreType::Quantity(_)
        | CoreType::Currency
        | CoreType::Text { .. }
        | CoreType::Enum { .. }
        | CoreType::Instant
        | CoreType::Date
        | CoreType::Duration
        | CoreType::List { .. }
        | CoreType::Record { .. }
        | CoreType::JsonExt => {
            if prefix.is_empty() {
                out.whole_root = true;
            } else {
                out.paths.insert(prefix.to_vec());
            }
        }
    }
}

fn relative_root_prefix(path: &ReadPath, root: &str) -> Option<Vec<String>> {
    if path.alias == root {
        let mut segs: Vec<String> = path
            .hops
            .iter()
            .map(|hop| hop.as_str().to_owned())
            .collect();
        segs.push(path.property.as_str().to_owned());
        return Some(segs);
    }
    if path.alias == "self" {
        let mut full: Vec<String> = path
            .hops
            .iter()
            .map(|hop| hop.as_str().to_owned())
            .collect();
        full.push(path.property.as_str().to_owned());
        if let Some((first, rest)) = full.split_first()
            && first == root
        {
            return Some(rest.to_vec());
        }
    }
    None
}

/// Extract all paths read under `root` from `program`, returning `Err(())` for
/// parameterized programs so callers fail closed.
pub(crate) fn core_root_reads(program: &CoreProgram, root: &str) -> Result<CoreRootReads, ()> {
    if !program.params.is_empty() {
        return Err(());
    }
    let mut out = CoreRootReads::default();
    visit_core_lets(program, &mut |binding| match &binding.op {
        Op::Read { path } => {
            if let Some(prefix) = relative_root_prefix(path, root) {
                expand_type_paths(&prefix, &binding.ty, &mut out);
            }
        }
        Op::Exists { path } => {
            if let Some(prefix) = relative_root_prefix(path, root) {
                if prefix.is_empty() {
                    out.whole_root = true;
                } else {
                    out.paths.insert(prefix);
                }
            }
        }
        Op::Const { .. }
        | Op::Param { .. }
        | Op::Un { .. }
        | Op::Bin { .. }
        | Op::Div { .. }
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
        | Op::ListConcat { .. }
        | Op::ScaledBinary { .. }
        | Op::Tally { .. }
        | Op::If { .. }
        | Op::Match { .. }
        | Op::Fold { .. }
        | Op::Unwrap { .. }
        | Op::Record { .. }
        | Op::List { .. }
        | Op::Field { .. }
        | Op::Declassify { .. }
        | Op::Endorse { .. }
        | Op::ReadSetting { .. } => {}
    });
    Ok(out)
}

/// Whether `program` reads `root` anywhere (failing closed on parameterized
/// programs).
#[must_use]
pub(crate) fn core_reads_root(program: &CoreProgram, root: &str) -> bool {
    core_root_reads(program, root).map_or(true, |reads| reads.whole_root || !reads.paths.is_empty())
}

/// Whether `program` contains any `Op::ReadSetting` anywhere.
#[must_use]
pub(crate) fn program_has_read_setting(program: &CoreProgram) -> bool {
    let mut found = false;
    visit_core_lets(program, &mut |binding| {
        if matches!(binding.op, Op::ReadSetting { .. }) {
            found = true;
        }
    });
    found
}

/// ACTION-CLOCK-1: whether `program` reads `clock` or any effective-dated
/// setting (failing closed on parameterized programs).
#[must_use]
pub(crate) fn core_reads_clock(program: &CoreProgram) -> bool {
    core_reads_root(program, "clock") || program_has_read_setting(program)
}

/// Non-reserved top-level field names read directly under `alias == "self"`.
pub(crate) fn core_flat_self_roots(program: &CoreProgram) -> Result<BTreeSet<String>, ()> {
    if !program.params.is_empty() {
        return Err(());
    }
    let mut names = BTreeSet::new();
    for path in program.read_paths() {
        if path.alias != "self" {
            continue;
        }
        let first = path
            .hops
            .first()
            .map_or_else(|| path.property.as_str(), norn_ir::LinkId::as_str);
        if !matches!(first, "input" | "slice" | "aggregates" | "actor" | "clock") {
            names.insert(first.to_owned());
        }
    }
    Ok(names)
}

/// Whether every read in `program` targets only `input` (or flat non-reserved
/// input fields under `self`), with no `slice`, `aggregates`, `actor`, `clock`,
/// settings, or parameters.
#[must_use]
pub(crate) fn core_reads_only_input(program: &CoreProgram) -> bool {
    if !program.params.is_empty() || program_has_read_setting(program) {
        return false;
    }
    program.read_paths().into_iter().all(|path| {
        if path.alias == "input" {
            true
        } else if path.alias == "self" {
            let first = path
                .hops
                .first()
                .map_or_else(|| path.property.as_str(), norn_ir::LinkId::as_str);
            !matches!(first, "slice" | "aggregates" | "actor" | "clock")
        } else {
            false
        }
    })
}

/// Extract owned-row `self` property names read by `program`. Returns
/// `Ok(None)` for an opaque whole-`self` read and `Err(())` for an unsupported
/// alias or parameterized program so callers fail closed.
pub(crate) fn core_owned_row_self_properties(
    program: &CoreProgram,
) -> Result<Option<BTreeSet<String>>, ()> {
    if !program.params.is_empty() || program_has_read_setting(program) {
        return Err(());
    }
    let mut properties = BTreeSet::new();
    let mut opaque = false;
    let mut bad_alias = false;
    visit_core_lets(program, &mut |binding| {
        let (path, is_read) = match &binding.op {
            Op::Read { path } => (path, true),
            Op::Exists { path } => (path, false),
            Op::Const { .. }
            | Op::Param { .. }
            | Op::Un { .. }
            | Op::Bin { .. }
            | Op::Div { .. }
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
            | Op::ListConcat { .. }
            | Op::ScaledBinary { .. }
            | Op::Tally { .. }
            | Op::If { .. }
            | Op::Match { .. }
            | Op::Fold { .. }
            | Op::Unwrap { .. }
            | Op::Record { .. }
            | Op::List { .. }
            | Op::Field { .. }
            | Op::Declassify { .. }
            | Op::Endorse { .. }
            | Op::ReadSetting { .. } => return,
        };
        if path.alias == "input" {
            return;
        }
        if path.alias != "self" {
            bad_alias = true;
            return;
        }
        let mut full: Vec<String> = path
            .hops
            .iter()
            .map(|hop| hop.as_str().to_owned())
            .collect();
        full.push(path.property.as_str().to_owned());
        let Some((first, rest)) = full.split_first() else {
            opaque = true;
            return;
        };
        if first == "input" {
            return;
        }
        if first == "self" {
            if let Some(prop) = rest.first() {
                properties.insert(prop.clone());
            } else if is_read {
                let mut nested = CoreRootReads::default();
                expand_type_paths(&[], &binding.ty, &mut nested);
                if nested.whole_root {
                    opaque = true;
                } else {
                    for segs in nested.paths {
                        if let Some(prop) = segs.first() {
                            properties.insert(prop.clone());
                        } else {
                            opaque = true;
                        }
                    }
                }
            } else {
                opaque = true;
            }
        } else {
            properties.insert(first.clone());
        }
    });
    if bad_alias {
        return Err(());
    }
    if opaque {
        return Ok(None);
    }
    Ok(Some(properties))
}

/// ACTION-SLICE-DERIVE-1: index of the first derivation step on `action` that
/// reads `slice` or `aggregates` (failing closed on parameterized programs).
#[must_use]
pub(crate) fn first_slice_derivation_index(action: &ActionRoot) -> Option<usize> {
    let has_slice = !action.slice.is_empty();
    let has_aggregates = !action.aggregates.is_empty();
    if !has_slice && !has_aggregates {
        return None;
    }
    action.derive.iter().position(|step| {
        (has_slice && core_reads_root(&step.expression, "slice"))
            || (has_aggregates && core_reads_root(&step.expression, "aggregates"))
    })
}

fn step_is_server_derived(
    action: &ActionRoot,
    expr: &CoreProgram,
    all_input_fields: &BTreeSet<&str>,
    trusted: &BTreeSet<String>,
) -> bool {
    let has_slice = !action.slice.is_empty();
    let has_aggregates = !action.aggregates.is_empty();
    let input_clean = core_root_reads(expr, "input").is_ok_and(|reads| {
        !reads.whole_root
            && reads
                .paths
                .iter()
                .all(|path| path.first().is_some_and(|field| trusted.contains(field)))
    });
    input_clean
        && all_input_fields.iter().all(|field| {
            if trusted.contains(*field)
                || matches!(*field, "input" | "actor" | "clock")
                || (*field == "slice" && has_slice)
                || (*field == "aggregates" && has_aggregates)
            {
                return true;
            }
            core_root_reads(expr, field)
                .is_ok_and(|reads| !reads.whole_root && reads.paths.is_empty())
        })
}

/// ORIGIN-DATAFLOW-1: input fields derived solely from server roots (`actor`,
/// `clock`, `slice`, `aggregates`, literals) with `inputRequired: false`.
#[must_use]
pub(crate) fn trusted_server_derived_fields(action: &ActionRoot) -> BTreeSet<String> {
    let all_input_fields: BTreeSet<&str> = action
        .input_schema
        .get("properties")
        .and_then(JsonValue::as_object)
        .map_or_default(|props| props.keys().map(String::as_str).collect());
    let required_fields: BTreeSet<&str> = action
        .derive
        .iter()
        .filter(|step| step.input_required)
        .map(|step| step.field.as_str())
        .collect();
    let mut trusted = BTreeSet::new();
    for step in &action.derive {
        if BTreeSet::contains(&required_fields, step.field.as_str()) {
            trusted.remove(&step.field);
            continue;
        }
        if step_is_server_derived(action, &step.expression, &all_input_fields, &trusted) {
            trusted.insert(step.field.clone());
        } else {
            trusted.remove(&step.field);
        }
    }
    trusted
}
