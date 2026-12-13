//! Structural inspection of typed [`CoreProgram`] footprints and constants.

use std::collections::BTreeSet;

use norn_ir::v2::core::{CoreProgram, Literal, Op};

use super::{ProgramReads, each_op};

/// Extract top-level fields read under `alias` (first link hop or direct property).
#[must_use]
pub(crate) fn program_reads(program: &CoreProgram, alias: &str) -> ProgramReads {
    let mut fields = BTreeSet::new();
    let whole_root = program.params.iter().any(|param| param.name == alias);
    for path in program.read_paths() {
        if path.alias != alias {
            continue;
        }
        if let Some(first_hop) = path.hops.first() {
            fields.insert(first_hop.as_str().to_owned());
        } else {
            fields.insert(path.property.as_str().to_owned());
        }
    }
    ProgramReads { fields, whole_root }
}

/// Extract all segment paths (`[hop0, ..., property]`) read under `alias`.
#[must_use]
pub(crate) fn program_read_paths(program: &CoreProgram, alias: &str) -> Vec<Vec<String>> {
    program
        .read_paths()
        .into_iter()
        .filter(|path| path.alias == alias)
        .map(|path| {
            let mut segments: Vec<String> = path
                .hops
                .into_iter()
                .map(|hop| hop.as_str().to_owned())
                .collect();
            segments.push(path.property.0);
            segments
        })
        .collect()
}

/// Whether `program` reads or checks presence on `alias`.
#[must_use]
pub(crate) fn program_uses_alias(program: &CoreProgram, alias: &str) -> bool {
    program.read_paths().iter().any(|path| path.alias == alias)
}

/// Constant boolean returned directly by `program`, if any.
#[must_use]
pub(crate) fn program_const_bool(program: &CoreProgram) -> Option<bool> {
    if !program.params.is_empty() || !program.tables.is_empty() {
        return None;
    }
    let result_let = program
        .body
        .lets
        .iter()
        .find(|binding| binding.id == program.body.result)?;
    if let Op::Const {
        value: Literal::Bool(flag),
    } = &result_let.op
    {
        Some(*flag)
    } else {
        None
    }
}

/// Whether `program` contains any typed interval overlap operation.
#[must_use]
pub(crate) fn program_uses_interval_op(program: &CoreProgram) -> bool {
    let mut uses_interval = false;
    each_op(program, &mut |op| {
        if matches!(op, Op::IntervalsOverlap { .. }) {
            uses_interval = true;
        }
    });
    uses_interval
}

/// Slice names referenced by `program` either via `slice.<name>.*` or direct slice alias.
#[must_use]
pub(crate) fn program_referenced_slice_names(program: &CoreProgram) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    for path in program.read_paths() {
        if path.alias == "slice" {
            if let Some(first_hop) = path.hops.first() {
                names.insert(first_hop.as_str().to_owned());
            } else {
                names.insert(path.property.0);
            }
        } else if !matches!(
            path.alias.as_str(),
            "input" | "self" | "actor" | "clock" | "aggregates" | "row"
        ) {
            names.insert(path.alias);
        }
    }
    names
}
