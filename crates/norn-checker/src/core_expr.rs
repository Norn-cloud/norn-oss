//! Shared typed Core admission, footprint extraction, structural inspection,
//! and budgeted evaluation for non-law `norn-checker` consumers.

mod admit;
mod eval;
mod inspect;

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::v2::core::{CoreProgram, Op, ReadPath};
use norn_ir::v2::idx::ValueId;
use norn_ir::v2::ty::CoreType;

pub(crate) use admit::{
    abs_matches_zen, abs_may_be_null, abs_to_zen_type, admit_program_against_env,
    admit_program_against_env_any, admit_program_standalone, admit_program_with_aliases,
    admit_unary_cell_program, core_env_for_program, core_env_for_zen, core_type_matches_zen,
    refined_derivation_type,
};
pub(crate) use eval::{
    core_bool_const, core_read_opt_text, core_read_text, core_text_const, core_value_to_expr,
    core_value_to_json, core_value_to_runtime, decode_core_program, eval_core_with_expr_context,
    eval_core_with_json_context, eval_core_with_runtime_row, eval_unary_cell_with_json,
    expr_value_to_core, json_value_to_core,
};
pub(crate) use inspect::{
    program_command_records, program_const_bool, program_const_literal, program_const_text,
    program_direct_fields, program_is_direct_field_read, program_object_literals,
    program_read_paths, program_reads, program_referenced_slice_names, program_row_expr,
    program_uses_alias, program_uses_interval_op,
};

/// Default static fuel budget when a site does not pass a profile limit.
pub(crate) const DEFAULT_CORE_BUDGET: u64 = 10_000;

/// Maximum UTF-8 byte length used when synthesizing typed literal Core programs.
pub(crate) const DEFAULT_TEXT_MAX_BYTES: u32 = 4096;

/// Why a [`CoreProgram`] was refused at admission.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CoreAdmissionError {
    pub(crate) message: String,
    pub(crate) over_budget: bool,
}

impl CoreAdmissionError {
    pub(crate) fn invalid(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            over_budget: false,
        }
    }

    pub(crate) fn over_budget(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            over_budget: true,
        }
    }
}

impl std::fmt::Display for CoreAdmissionError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

/// Top-level fields a [`CoreProgram`] reads under one alias.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct ProgramReads {
    pub(crate) fields: BTreeSet<String>,
    pub(crate) whole_root: bool,
}

/// Static value shape of one field inside a typed Core record constructor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum CoreFieldValue {
    String(String),
    Bool(bool),
    Null,
    Dynamic,
}

/// One typed Core record constructor extracted from a [`CoreProgram`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CoreObjectLiteral {
    pub(crate) fields: BTreeMap<String, CoreFieldValue>,
}

/// Engine tag for typed Core decision graph/table admission and evaluation.
pub(crate) const DECISION_ENGINE_TAG: &str = "norn-core-decision/1";

/// Whether `program` is the exact canonical 2-let actor stamp (`self.actor` -> `.subjectId`).
#[must_use]
pub(crate) fn is_actor_subject_stamp(program: &CoreProgram) -> bool {
    is_reserved_stamp(program, "actor", &["subjectId"])
}

/// Whether `program` is an exact canonical 2-let commit-clock stamp (`self.clock` -> `.nowIso` | `.nowMillis`).
#[must_use]
pub(crate) fn is_clock_stamp(program: &CoreProgram) -> bool {
    is_reserved_stamp(program, "clock", &["nowIso", "nowMillis"])
}

fn is_reserved_stamp(program: &CoreProgram, root_prop: &str, allowed_fields: &[&str]) -> bool {
    if !program.params.is_empty() || !program.tables.is_empty() {
        return false;
    }
    let [first, second] = program.body.lets.as_slice() else {
        return false;
    };
    if first.id != ValueId::from_raw(0)
        || second.id != ValueId::from_raw(1)
        || program.body.result != ValueId::from_raw(1)
    {
        return false;
    }
    let Op::Read { path } = &first.op else {
        return false;
    };
    if path.alias != "self" || !path.hops.is_empty() || path.property.as_str() != root_prop {
        return false;
    }
    let CoreType::Record { members } = &first.ty else {
        return false;
    };
    let Op::Field { record, field } = &second.op else {
        return false;
    };
    if *record != ValueId::from_raw(0) || !allowed_fields.contains(&field.as_str()) {
        return false;
    }
    let Some(member_ty) = members.get(field) else {
        return false;
    };
    let field_ty_valid = |ty: &CoreType| match (root_prop, field.as_str()) {
        ("actor", "subjectId") => matches!(ty, CoreType::Text { .. }),
        ("clock", "nowIso") => matches!(ty, CoreType::Text { .. } | CoreType::Instant),
        ("clock", "nowMillis") => matches!(ty, CoreType::Int(_)),
        _ => false,
    };
    field_ty_valid(member_ty) && field_ty_valid(&second.ty) && member_ty == &second.ty
}

/// Fields derived by exactly one `!input_required` canonical actor subject stamp.
#[must_use]
pub(crate) fn actor_stamped_fields(action: &norn_ir::ActionRoot) -> BTreeSet<String> {
    stamped_fields(action, is_actor_subject_stamp)
}

/// Fields derived by exactly one `!input_required` canonical commit-clock stamp.
#[must_use]
pub(crate) fn clock_stamped_fields(action: &norn_ir::ActionRoot) -> BTreeSet<String> {
    stamped_fields(action, is_clock_stamp)
}

fn stamped_fields(
    action: &norn_ir::ActionRoot,
    matches_stamp: fn(&CoreProgram) -> bool,
) -> BTreeSet<String> {
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for step in &action.derive {
        *counts.entry(step.field.as_str()).or_insert(0) += 1;
    }
    action
        .derive
        .iter()
        .filter(|step| {
            !step.input_required
                && counts.get(step.field.as_str()).copied() == Some(1)
                && matches_stamp(&step.expression)
        })
        .map(|step| step.field.clone())
        .collect()
}

/// Whether `program` reads the commit clock (either `clock.*` or `self.clock`).
#[must_use]
pub(crate) fn program_reads_clock(program: &CoreProgram) -> bool {
    program.read_paths().iter().any(|path| {
        path.alias == norn_expr::CLOCK_VARIABLE
            || (path.alias == "self"
                && path.hops.is_empty()
                && path.property.as_str() == norn_expr::CLOCK_VARIABLE)
    })
}

/// ORIGIN-DATAFLOW-1: input fields derived solely from server roots (`actor`,
/// `clock`, `self.actor`, `self.clock`, `slice`, `aggregates`, literals) with
/// `inputRequired: false`.
#[must_use]
fn path_is_trusted(
    path: &ReadPath,
    all_input_fields: &BTreeSet<&str>,
    trusted: &BTreeSet<String>,
    slice_len: usize,
    aggregates_len: usize,
) -> bool {
    match path.alias.as_str() {
        "input" => {
            let first = path
                .hops
                .first()
                .map_or(path.property.as_str(), |hop| hop.as_str());
            trusted.contains(first)
        }
        "self" => {
            path.hops.is_empty()
                && matches!(
                    path.property.as_str(),
                    norn_expr::ACTOR_VARIABLE | norn_expr::CLOCK_VARIABLE
                )
        }
        alias if alias == norn_expr::ACTOR_VARIABLE || alias == norn_expr::CLOCK_VARIABLE => true,
        "slice" => slice_len > 0,
        "aggregates" => aggregates_len > 0,
        alias => !all_input_fields.contains(alias) || trusted.contains(alias),
    }
}

pub(crate) fn trusted_server_derived_fields(action: &norn_ir::ActionRoot) -> BTreeSet<String> {
    let all_input_fields: BTreeSet<&str> = action
        .input_schema
        .get("properties")
        .and_then(norn_ir::JsonValue::as_object)
        .map_or_default(|props| props.keys().map(String::as_str).collect());
    let required_fields: BTreeSet<&str> = action
        .derive
        .iter()
        .filter(|step| step.input_required)
        .map(|step| step.field.as_str())
        .collect();
    let slice_len = action.slice.len();
    let aggregates_len = action.aggregates.len();
    let mut trusted = BTreeSet::new();
    for step in &action.derive {
        if required_fields.get(step.field.as_str()).is_some() {
            trusted.remove(&step.field);
            continue;
        }
        let all_trusted = step.expression.read_paths().iter().all(|path| {
            path_is_trusted(path, &all_input_fields, &trusted, slice_len, aggregates_len)
        });
        if all_trusted {
            trusted.insert(step.field.clone());
        } else {
            trusted.remove(&step.field);
        }
    }
    trusted
}

/// Index of the first action derivation step that reads `slice` or `aggregates`.
#[must_use]
pub(crate) fn first_slice_derivation_index(action: &norn_ir::ActionRoot) -> Option<usize> {
    first_slice_derivation_index_for(&action.derive, action.slice.len(), action.aggregates.len())
}

/// Index of the first derivation step that reads `slice` or `aggregates` when declared.
#[must_use]
pub(crate) fn first_slice_derivation_index_for(
    derive: &[norn_ir::ActionInputDerivation],
    slice_len: usize,
    aggregates_len: usize,
) -> Option<usize> {
    if slice_len == 0 && aggregates_len == 0 {
        return None;
    }
    derive.iter().position(|step| {
        step.expression.read_paths().iter().any(|path| {
            (slice_len > 0 && path.alias == "slice")
                || (aggregates_len > 0 && path.alias == "aggregates")
        })
    })
}

/// Visit every `Let` binding in `core` (body, branches, fold steps, and match tables).
pub(crate) fn each_let<'a>(
    core: &'a CoreProgram,
    visit: &mut impl FnMut(&'a norn_ir::v2::core::Let),
) {
    fn walk<'a>(
        block: &'a norn_ir::v2::core::Block,
        visit: &mut impl FnMut(&'a norn_ir::v2::core::Let),
    ) {
        for binding in &block.lets {
            visit(binding);
            match &binding.op {
                Op::If {
                    then, otherwise, ..
                } => {
                    walk(then, visit);
                    walk(otherwise, visit);
                }
                Op::Fold { step, .. } => walk(step, visit),
                Op::Const { .. }
                | Op::Param { .. }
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
    walk(&core.body, visit);
    for table in core.tables.iter() {
        for arm in table.arms.iter() {
            walk(&arm.body, visit);
            if let Some(guard) = &arm.guard {
                walk(guard, visit);
            }
        }
    }
}

/// Visit every operation in `core` (body, branches, fold steps, and match tables).
pub(crate) fn each_op<'a>(core: &'a CoreProgram, visit: &mut impl FnMut(&'a Op)) {
    each_let(core, &mut |binding| visit(&binding.op));
}
