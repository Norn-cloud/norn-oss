//! Direct `norn-core` domain-typing alignment and metered evaluation against
//! [`ZenTypeEnv`] and [`EvaluationBudget`].

use norn_core::{
    AdmittedCore, ContractError, EvalExit, EvalReport, ValidatedInputs, eval_with_budget,
    eval_with_budget_in,
};
use norn_ir::v2::core::ReadPath;
use norn_ir::v2::ty::CoreType;

use crate::convert::from_core_value;
use crate::env::{FieldSource, Type, ZenTypeEnv};
use crate::temporal::TzdbBundle;
use crate::{Evaluation, EvaluationAttempt, EvaluationBudget, ExprError};

/// The expression checker profile identifier after the typed Core cutover.
pub const CHECKER_PROFILE: &str = "norn-core/1";

/// Checks whether a [`CoreType`] declared in a `CoreProgram` is compatible with
/// a [`Type`] declared in a [`ZenTypeEnv`].
///
/// When `inherited` is true, an `Option<T>` Core read may match a narrowed
/// non-optional `T` field on a concrete subtype or implementing object type.
#[must_use]
pub fn core_type_matches(
    actual: &CoreType,
    declared: &Type,
    env: &ZenTypeEnv,
    inherited: bool,
) -> bool {
    match (actual, declared) {
        (CoreType::Option { inner }, Type::Optional(field)) => {
            core_type_matches(inner, field, env, inherited)
        }
        (CoreType::Option { inner }, field) if inherited => {
            core_type_matches(inner, field, env, inherited)
        }
        (CoreType::Bool, Type::Bool)
        | (CoreType::Date, Type::Date)
        | (CoreType::Duration, Type::Duration)
        | (CoreType::Instant, Type::Timestamp { .. })
        | (CoreType::Text { .. } | CoreType::Currency, Type::Text { .. })
        | (CoreType::Int(_), Type::Integer)
        | (CoreType::Int(_) | CoreType::Decimal(_), Type::Number)
        | (CoreType::Decimal(_) | CoreType::Quantity(_), Type::DecimalBinding { .. }) => true,
        (
            CoreType::Decimal(dec),
            Type::Decimal {
                scale, unit: None, ..
            },
        ) => u64::from(dec.scale) == *scale,
        (
            CoreType::Quantity(qty),
            Type::Decimal {
                scale,
                unit: Some(unit),
                ..
            },
        ) => u64::from(qty.amount.scale) == *scale && qty.unit == *unit,
        (CoreType::Enum { values }, Type::Enum { values: declared }) => {
            declared.iter().all(|item| values.contains(item))
        }
        (CoreType::Record { members }, Type::Record(name)) => {
            let Some(record) = env.record(name.as_str()) else {
                return false;
            };
            members.iter().all(|(key, ty)| {
                record.fields.get(key).is_some_and(|field| {
                    matches!(
                        field.source,
                        FieldSource::Property { .. } | FieldSource::Builtin
                    ) && core_type_matches(ty, &field.ty, env, inherited)
                })
            })
        }
        (CoreType::List { elem, .. }, Type::List(inner)) => {
            core_type_matches(elem, inner, env, inherited)
        }
        (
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
            | CoreType::Option { .. }
            | CoreType::List { .. }
            | CoreType::Record { .. }
            | CoreType::JsonExt,
            _,
        ) => false,
    }
}

/// Validates every read and presence-check path of an [`AdmittedCore`] against
/// `env`, enforcing declared root bindings, `max_link_depth`, and domain types.
///
/// # Errors
/// Returns a descriptive diagnostic string on the first unresolved root, hop,
/// member, link-depth overflow, or Core/domain type mismatch.
pub fn check_core_reads(
    core: &AdmittedCore,
    env: &ZenTypeEnv,
    inherited: bool,
) -> Result<(), String> {
    for (path, ty) in core.read_types() {
        let field_ty = resolve_path_field(path, env)?;
        if !core_type_matches(ty, field_ty, env, inherited) {
            return Err(format!(
                "Core read `{}` has type {ty:?}, incompatible with declared domain type `{field_ty}`",
                format_read_path(path),
            ));
        }
    }
    for path in core.program().read_paths() {
        if core.read_types().contains_key(&path) {
            continue;
        }
        let _field_ty = resolve_path_field(&path, env)?;
    }
    Ok(())
}

/// Evaluates an [`AdmittedCore`] on [`ValidatedInputs`] via
/// [`norn_core::eval_with_budget`] under an explicit [`EvaluationBudget`] and
/// the pinned `2025b` tzdb default, returning an [`EvaluationAttempt`]
/// compatible with [`TurnFuel::spend`](crate::TurnFuel::spend).
///
/// Exhaustion drains the full lent budget (`units_used == budget.units()`) so
/// subsequent calls on the same [`TurnFuel`](crate::TurnFuel) observe zero
/// remaining fuel and short-circuit immediately.
#[must_use]
pub fn evaluate_core_metered(
    core: &AdmittedCore,
    inputs: &ValidatedInputs,
    budget: EvaluationBudget,
) -> EvaluationAttempt {
    let limit = budget.units();
    if limit == 0 && !core.program().body.lets.is_empty() {
        return EvaluationAttempt {
            result: Err(ExprError::BudgetExhausted { limit: 0, used: 1 }),
            units_used: 0,
        };
    }
    finish_metered_eval(core, limit, eval_with_budget(core, inputs, limit))
}

/// Evaluates an [`AdmittedCore`] on [`ValidatedInputs`] via
/// [`norn_core::eval_with_budget_in`] under an explicit [`EvaluationBudget`]
/// and an explicit validated [`TzdbBundle`], returning an [`EvaluationAttempt`]
/// compatible with [`TurnFuel::spend`](crate::TurnFuel::spend).
#[must_use]
pub fn evaluate_core_metered_in(
    core: &AdmittedCore,
    inputs: &ValidatedInputs,
    budget: EvaluationBudget,
    tzdb: &TzdbBundle,
) -> EvaluationAttempt {
    let limit = budget.units();
    if limit == 0 && !core.program().body.lets.is_empty() {
        return EvaluationAttempt {
            result: Err(ExprError::BudgetExhausted { limit: 0, used: 1 }),
            units_used: 0,
        };
    }
    let resolver = crate::tzdb::BundleResolver(tzdb);
    finish_metered_eval(
        core,
        limit,
        eval_with_budget_in(core, inputs, limit, &resolver),
    )
}

fn finish_metered_eval(
    core: &AdmittedCore,
    limit: u64,
    outcome: Result<EvalReport, ContractError>,
) -> EvaluationAttempt {
    let report = match outcome {
        Ok(report) => report,
        Err(error) => {
            return EvaluationAttempt {
                result: Err(ExprError::Evaluation {
                    message: error.to_string(),
                }),
                units_used: 0,
            };
        }
    };
    if matches!(report.exit, EvalExit::OutOfFuel) || report.fuel_used > limit {
        return EvaluationAttempt {
            result: Err(ExprError::BudgetExhausted {
                limit: limit.min(core.budget()),
                used: report.fuel_used.max(limit.saturating_add(1)),
            }),
            units_used: limit,
        };
    }
    let units_used = report.fuel_used;
    let result = match report.exit {
        EvalExit::Value(core_value) => {
            from_core_value(&core_value).map(|value| Evaluation::new(value, units_used))
        }
        EvalExit::Trap(site) => Err(ExprError::Evaluation {
            message: if site.kind == norn_ir::v2::core::TrapKind::NonexistentLocalTime {
                format!(
                    "{} at {:?}",
                    crate::temporal::TemporalError::NonexistentLocalTime,
                    site.at
                )
            } else {
                format!(
                    "core evaluation trapped with {:?} at {:?}",
                    site.kind, site.at
                )
            },
        }),
        EvalExit::OutOfFuel => Err(ExprError::BudgetExhausted {
            limit: limit.min(core.budget()),
            used: report.fuel_used,
        }),
    };
    EvaluationAttempt { result, units_used }
}

fn resolve_path_field<'a>(path: &ReadPath, env: &'a ZenTypeEnv) -> Result<&'a Type, String> {
    let hops_len = u32::try_from(path.hops.len()).unwrap_or(u32::MAX);
    if hops_len > env.options().max_link_depth {
        return Err(format!(
            "read `{}` traverses {hops_len} links, exceeding max_link_depth {}",
            format_read_path(path),
            env.options().max_link_depth,
        ));
    }
    let Some(mut current) = env.variables().get(&path.alias) else {
        return Err(format!("unknown root variable `{}`", path.alias));
    };
    for hop in &path.hops {
        let other = strip_optional(current);
        let Type::Record(name) = other else {
            return Err(format!(
                "cannot traverse hop `{}` through non-record type `{other}`",
                hop.as_str(),
            ));
        };
        let record_name = name.as_str();
        let Some(record) = env.record(record_name) else {
            return Err(format!("unknown record `{record_name}`"));
        };
        let Some(field) = record.fields.get(hop.as_str()) else {
            return Err(format!(
                "unknown hop `{}` on record `{record_name}`",
                hop.as_str(),
            ));
        };
        current = &field.ty;
    }
    let other = strip_optional(current);
    let Type::Record(name) = other else {
        return Err(format!(
            "cannot read property `{}` from non-record type `{other}`",
            path.property.as_str(),
        ));
    };
    let record_name = name.as_str();
    let Some(record) = env.record(record_name) else {
        return Err(format!("unknown record `{record_name}`"));
    };
    let Some(field) = record.fields.get(path.property.as_str()) else {
        return Err(format!(
            "unknown member `{}` on record `{record_name}`",
            path.property.as_str(),
        ));
    };
    Ok(&field.ty)
}

fn strip_optional(mut ty: &Type) -> &Type {
    while let Type::Optional(inner) = ty {
        ty = inner;
    }
    ty
}

fn format_read_path(path: &ReadPath) -> String {
    let mut parts = Vec::with_capacity(path.hops.len().saturating_add(2));
    parts.push(path.alias.as_str());
    for hop in &path.hops {
        parts.push(hop.as_str());
    }
    parts.push(path.property.as_str());
    parts.join(".")
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use crate::fixtures::{bind, id, program};
    use norn_core::{CoreEnv, ValidatedInputs, admit_core};
    use norn_ir::v2::core::{BinOp, CoreProgram, Literal, Op};
    use norn_ir::v2::ty::{CoreType, IntRange};

    use super::evaluate_core_metered;
    use crate::{EvaluationBudget, ExprError, TurnFuel, Value};

    const INT_TY: CoreType = CoreType::Int(IntRange {
        lo: i64::MIN,
        hi: i64::MAX,
    });

    fn add_chain(steps: u32) -> CoreProgram {
        let one = Op::Const {
            value: Literal::Int(1),
        };
        let mut lets = vec![bind(0, INT_TY, one)];
        for i in 1..=steps {
            let lhs = id(i.saturating_sub(1));
            let add = Op::Bin {
                fun: BinOp::Add,
                lhs,
                rhs: id(0),
            };
            lets.push(bind(i, INT_TY, add));
        }
        program(lets, steps)
    }

    #[test]
    fn evaluate_core_metered_enforces_zero_short_circuit_and_sticky_drain() {
        let env = CoreEnv {
            aliases: BTreeMap::new(),
            budget: 1_000,
        };
        let heavy = admit_core(add_chain(6), &env).expect("admit heavy");
        let cheap = admit_core(add_chain(1), &env).expect("admit cheap");
        let heavy_in = ValidatedInputs::new(&heavy, Vec::new(), BTreeMap::new()).expect("inputs");
        let cheap_in = ValidatedInputs::new(&cheap, Vec::new(), BTreeMap::new()).expect("inputs");

        crate::check_property(
            [(0_u64, 0_u64, None), (100, 3, Some(2_i64))],
            |(budget, expected_units, expected_val)| {
                let attempt =
                    evaluate_core_metered(&cheap, &cheap_in, EvaluationBudget::new(budget));
                match expected_val {
                    None => {
                        assert_eq!(attempt.units_used, expected_units);
                        assert!(matches!(
                            attempt.result,
                            Err(ExprError::BudgetExhausted { limit: 0, used: 1 })
                        ));
                    }
                    Some(val) => {
                        assert_eq!(
                            attempt.result.expect("enough fuel").value(),
                            &Value::from(val)
                        );
                    }
                }
            },
        );

        let mut fuel = TurnFuel::new(3);
        let first = fuel.spend(|budget| evaluate_core_metered(&heavy, &heavy_in, budget));
        assert_eq!(first.units_used, 3);
        assert!(matches!(
            first.result,
            Err(ExprError::BudgetExhausted { limit: 3, .. })
        ));
        assert_eq!(fuel.remaining(), 0);

        let second = fuel.spend(|budget| evaluate_core_metered(&cheap, &cheap_in, budget));
        assert_eq!(second.units_used, 0);
        assert!(matches!(
            second.result,
            Err(ExprError::BudgetExhausted { limit: 0, used: 1 })
        ));
    }
}
