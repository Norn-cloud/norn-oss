//! Record-level typed Core guard admission and budgeted evaluation for
//! declarative definitions such as automations (`AUTOMATION-1`).
//!
//! Uses `norn-core` directly against the derived [`norn_expr::ZenTypeEnv`] so every guard
//! is checked over stored properties of `self` only and evaluated
//! deterministically under an explicit fuel budget.

use std::collections::{BTreeMap, BTreeSet};

use norn_expr::{
    ACTOR_VARIABLE, EntityDefinitions, EnvOptions, FieldSource, SELF_VARIABLE, Type, ZenTypeEnv,
    program_reads,
};
use norn_ir::v2::core::CoreProgram;
use norn_ir::{InterfaceDef, ObjectTypeDef, ObjectTypeName, PropertyTypeDef, RuntimeValue};

/// Fuel budget for evaluating one record guard program.
pub const GUARD_EVALUATION_BUDGET: u64 = 10_000;

/// Check that `program` is a well-typed boolean [`CoreProgram`] over `self`'s
/// **stored properties** of `object_type` under the declared entity model.
///
/// The transactional automation outbox snapshots stored property values only
/// (`ObjectRecord::values`), never computed properties, forward/inverse links,
/// or a trigger `actor` principal. Admission therefore binds `self` with
/// [`ZenTypeEnv::bind_self_to_stored_fields`] and refuses computed properties,
/// links, and `actor` references with clear findings.
///
/// # Errors
/// Returns human-readable diagnostic messages when the environment cannot be
/// derived, `program` fails Core admission, references computed fields,
/// links, or `actor`, or fails type/budget checking.
pub fn check_record_guard(
    object_types: &[ObjectTypeDef],
    interfaces: &[InterfaceDef],
    property_types: &[PropertyTypeDef],
    object_type: &str,
    program: &CoreProgram,
) -> Result<(), Vec<String>> {
    let definitions = EntityDefinitions {
        property_types,
        interfaces,
        object_types,
        extensions: &[],
    };
    let base = ZenTypeEnv::from_artifact_set_for_checking(
        &definitions,
        &BTreeSet::new(),
        EnvOptions::default(),
    )
    .map_err(|errors| {
        errors
            .into_iter()
            .map(|error| error.to_string())
            .collect::<Vec<_>>()
    })?;

    let mut computed_fields = BTreeSet::new();
    let mut link_fields = BTreeSet::new();
    if let Some(record) = base.record(object_type) {
        for (field_name, field) in &record.fields {
            if matches!(field.source, FieldSource::Property { read_only: true }) {
                computed_fields.insert(field_name.clone());
            } else if matches!(
                field.source,
                FieldSource::Link { .. } | FieldSource::Inverse { .. }
            ) {
                link_fields.insert(field_name.clone());
            }
        }
    }

    let env = base
        .bind_self_to_stored_fields(&ObjectTypeName(object_type.to_owned()), &BTreeSet::new())
        .map_err(|error| vec![error.to_string()])?;

    let mut shape_errors = Vec::new();
    let actor_reads = program_reads(program, ACTOR_VARIABLE);
    if actor_reads.whole_root || !actor_reads.fields.is_empty() {
        shape_errors.push(
            "guard expression cannot reference `actor`; only stored properties on `self` are available"
                .to_owned(),
        );
    }
    let self_reads = program_reads(program, SELF_VARIABLE);
    for field in &self_reads.fields {
        if computed_fields.contains(field) {
            shape_errors.push(format!(
                "guard expression cannot read computed property `{field}` on `{object_type}`; only stored properties are available"
            ));
        } else if link_fields.contains(field) {
            shape_errors.push(format!(
                "guard expression cannot traverse link `{field}` on `{object_type}`; only stored properties are available"
            ));
        }
    }
    if !shape_errors.is_empty() {
        return Err(shape_errors);
    }

    crate::core_expr::admit_program_against_env(
        program,
        &env,
        &Type::Bool,
        GUARD_EVALUATION_BUDGET,
    )
    .map_err(|error| vec![error.message])?;
    Ok(())
}

/// Evaluate an admitted boolean [`CoreProgram`] `program` against one record's
/// stored property values (`self`).
///
/// # Errors
/// Returns an error string when admission fails, values cannot be converted,
/// the fuel budget is exhausted, evaluation traps, or the result is not boolean.
pub fn evaluate_record_guard(
    program: &CoreProgram,
    values: &BTreeMap<String, RuntimeValue>,
) -> Result<bool, String> {
    let admitted = crate::core_expr::admit_program_standalone(program, GUARD_EVALUATION_BUDGET)
        .map_err(|error| error.to_string())?;
    let (value, _) =
        crate::core_expr::eval_core_with_runtime_row(&admitted, SELF_VARIABLE, values)?;
    let norn_core::Value::Bool(flag) = value else {
        return Err(format!("guard program returned {value:?}, expected bool"));
    };
    Ok(flag)
}
