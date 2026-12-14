//! Typed Core admission and domain-type compatibility checks.

use std::collections::BTreeMap;

use norn_core::{Abs, AdmittedCore, CoreEnv, Totality, admit_core};
use norn_expr::{Type, ZenTypeEnv};
use norn_ir::v2::core::{CoreProgram, Op, ReadPath, ReadSource};
use norn_ir::v2::ty::CoreType;

use super::{CoreAdmissionError, each_op};

/// Build a [`CoreEnv`] whose declared aliases match every root variable in `env`
/// (plus `"self"` when `actor` or `clock` reserved roots are bound).
#[must_use]
pub(crate) fn core_env_for_zen(env: &ZenTypeEnv, budget: u64) -> CoreEnv {
    let mut aliases: BTreeMap<String, ReadSource> = env
        .variables()
        .keys()
        .map(|name| {
            let source = if name == norn_expr::INPUT_VARIABLE {
                ReadSource::Input
            } else {
                ReadSource::Snapshot
            };
            (name.clone(), source)
        })
        .collect();
    if (env.variables().contains_key(norn_expr::ACTOR_VARIABLE)
        || env.variables().contains_key(norn_expr::CLOCK_VARIABLE))
        && !aliases.contains_key(norn_expr::SELF_VARIABLE)
    {
        aliases.insert(norn_expr::SELF_VARIABLE.to_owned(), ReadSource::Snapshot);
    }
    CoreEnv { aliases, budget }
}

/// Build a [`CoreEnv`] declaring every alias read by `program` as a snapshot read.
#[must_use]
pub(crate) fn core_env_for_program(program: &CoreProgram, budget: u64) -> CoreEnv {
    let aliases = program
        .read_paths()
        .into_iter()
        .map(|path| {
            let source = if path.alias == norn_expr::INPUT_VARIABLE {
                ReadSource::Input
            } else {
                ReadSource::Snapshot
            };
            (path.alias, source)
        })
        .collect();
    CoreEnv { aliases, budget }
}

/// Whether `actual` is compatible with the declared `ZenTypeEnv` field/target type `declared`.
#[must_use]
pub(crate) fn core_type_matches_zen(actual: &CoreType, declared: &Type, env: &ZenTypeEnv) -> bool {
    match (actual, declared) {
        (CoreType::Option { inner }, Type::Optional(field)) => {
            core_type_matches_zen(inner, field, env)
        }
        (CoreType::Bool, Type::Bool)
        | (CoreType::Date, Type::Date)
        | (CoreType::Duration, Type::Duration)
        | (CoreType::Instant, Type::Timestamp { .. })
        | (
            CoreType::Text { .. } | CoreType::Currency | CoreType::Instant | CoreType::Date,
            Type::Text { .. },
        )
        | (CoreType::Int(_), Type::Integer)
        | (CoreType::Int(_) | CoreType::Decimal(_), Type::Number)
        | (CoreType::Decimal(_) | CoreType::Quantity(_), Type::DecimalBinding { .. })
        | (CoreType::JsonExt, Type::Json) => true,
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
        (CoreType::Text { max_bytes }, Type::Enum { values }) => values
            .iter()
            .all(|value| u32::try_from(value.len()).is_ok_and(|bytes| bytes <= *max_bytes)),
        (CoreType::Enum { values }, Type::Enum { values: declared }) => {
            declared.iter().all(|item| values.contains(item))
                && values.iter().all(|item| declared.iter().any(|d| d == item))
        }
        (CoreType::Record { members }, Type::Record(name)) => {
            let Some(record) = env.record(name.as_str()) else {
                return false;
            };
            members.iter().all(|(key, ty)| {
                record
                    .fields
                    .get(key)
                    .is_some_and(|field| core_type_matches_zen(ty, &field.ty, env))
            })
        }
        (CoreType::List { elem, .. }, Type::List(inner)) => core_type_matches_zen(elem, inner, env),
        _ => false,
    }
}

/// Whether an admitted result range `actual` satisfies the expected `ZenTypeEnv` type `expected`.
#[must_use]
pub(crate) fn abs_matches_zen(actual: &Abs, expected: &Type, env: &ZenTypeEnv) -> bool {
    match (actual, expected) {
        (Abs::Opt { inner, .. }, Type::Optional(exp_inner)) => {
            abs_matches_zen(inner, exp_inner, env)
        }
        (
            Abs::Opt {
                may_none: false,
                inner,
            },
            other,
        ) => abs_matches_zen(inner, other, env),
        (other, Type::Optional(exp_inner)) => abs_matches_zen(other, exp_inner, env),
        (Abs::Bool, Type::Bool)
        | (Abs::Date { .. }, Type::Date)
        | (Abs::Duration, Type::Duration)
        | (Abs::Instant, Type::Timestamp { .. })
        | (Abs::Text { .. } | Abs::Currency | Abs::Instant | Abs::Date { .. }, Type::Text { .. })
        | (Abs::Int { .. }, Type::Integer)
        | (Abs::Int { .. } | Abs::Dec { unit: None, .. }, Type::Number)
        | (Abs::Dec { .. }, Type::DecimalBinding { .. })
        | (Abs::Json, Type::Json)
        | (Abs::Enum(_), Type::Text { .. }) => true,
        (
            Abs::Dec {
                scale, unit: None, ..
            },
            Type::Decimal {
                scale: exp_scale,
                unit: None,
                ..
            },
        ) => u64::from(*scale) == *exp_scale,
        (
            Abs::Dec {
                scale,
                unit: Some(unit),
                ..
            },
            Type::Decimal {
                scale: exp_scale,
                unit: Some(exp_unit),
                ..
            },
        ) => u64::from(*scale) == *exp_scale && unit == exp_unit,
        (Abs::Enum(values), Type::Enum { values: expected }) => {
            values.iter().all(|v| expected.iter().any(|e| e == v))
        }
        (Abs::List { elem, .. }, Type::List(exp_elem)) => abs_matches_zen(elem, exp_elem, env),
        (Abs::Record(members), Type::Record(name)) => {
            let Some(record) = env.record(name.as_str()) else {
                return false;
            };
            members.iter().all(|(key, val)| {
                record
                    .fields
                    .get(key)
                    .is_some_and(|field| abs_matches_zen(val, &field.ty, env))
            })
        }
        _ => false,
    }
}

/// Whether the admitted abstract result may evaluate to `None` / `null`.
#[must_use]
pub(crate) const fn abs_may_be_null(abs: &Abs) -> bool {
    matches!(abs, Abs::Opt { may_none: true, .. })
}

/// Refine a derivation's post-step type based on whether its admitted Core program may return `None`.
#[must_use]
pub(crate) fn refined_derivation_type(expected: Type, abs: &Abs) -> Type {
    if abs_may_be_null(abs) {
        expected.optional()
    } else if let Type::Optional(inner) = expected {
        *inner
    } else {
        expected
    }
}

/// Project an admitted [`Abs`] into a [`Type`] for schema inference (views, lenses, privacy).
#[must_use]
pub(crate) fn abs_to_zen_type(abs: &Abs) -> Option<Type> {
    match abs {
        Abs::Opt { may_none, inner } => {
            let ty = abs_to_zen_type(inner)?;
            Some(if *may_none { ty.optional() } else { ty })
        }
        Abs::Bool => Some(Type::Bool),
        Abs::Int { .. } => Some(Type::Integer),
        Abs::Dec { scale, unit, .. } => Some(Type::Decimal {
            scale: u64::from(*scale),
            unit: unit.clone(),
            currency_source: None,
            per_unit: None,
            rounding: norn_ir::Rounding::Refuse,
        }),
        Abs::Currency | Abs::Text { .. } => Some(Type::text()),
        Abs::Enum(values) => Some(Type::enumeration(values.iter().cloned())),
        Abs::Date { .. } => Some(Type::Date),
        Abs::Instant => Some(Type::Timestamp {
            timezone: norn_ir::TimezonePolicy::Utc,
        }),
        Abs::Duration => Some(Type::Duration),
        Abs::List { elem, .. } => abs_to_zen_type(elem).map(|inner| Type::List(Box::new(inner))),
        Abs::Json => Some(Type::Json),
        Abs::Record(_) => None,
    }
}

fn resolve_path_type<'a>(path: &ReadPath, env: &'a ZenTypeEnv) -> Result<&'a Type, String> {
    if path.alias == norn_expr::SELF_VARIABLE
        && path.hops.is_empty()
        && !env.variables().contains_key(norn_expr::SELF_VARIABLE)
        && matches!(
            path.property.as_str(),
            norn_expr::ACTOR_VARIABLE | norn_expr::CLOCK_VARIABLE
        )
    {
        let expected_record = if path.property.as_str() == norn_expr::ACTOR_VARIABLE {
            norn_expr::env::ACTION_PRINCIPAL_RECORD
        } else {
            norn_expr::ACTION_CLOCK_RECORD
        };
        let root_ty = env.variables().get(path.property.as_str()).ok_or_else(|| {
            format!(
                "reserved root `self.{}` is not bound at this site",
                path.property.as_str()
            )
        })?;
        if matches!(root_ty, Type::Record(name) if name == expected_record) {
            return Ok(root_ty);
        }
        return Err(format!(
            "reserved root `self.{}` cannot be shadowed by non-trusted type {root_ty:?}",
            path.property.as_str()
        ));
    }
    let mut current = env
        .variables()
        .get(&path.alias)
        .ok_or_else(|| format!("undeclared read alias {:?}", path.alias))?;
    for hop in &path.hops {
        let stripped = if let Type::Optional(inner) = current {
            inner.as_ref()
        } else {
            current
        };
        let Type::Record(name) = stripped else {
            return Err(format!(
                "read path {:?} traverses non-record member {:?}",
                path.alias,
                hop.as_str()
            ));
        };
        let record_name = name.as_str();
        let record = env
            .record(record_name)
            .ok_or_else(|| format!("unknown record {record_name:?} in read path"))?;
        let field = record
            .fields
            .get(hop.as_str())
            .ok_or_else(|| format!("unknown hop {:?} on record {record_name:?}", hop.as_str()))?;
        current = &field.ty;
    }
    let stripped = if let Type::Optional(inner) = current {
        inner.as_ref()
    } else {
        current
    };
    let Type::Record(name) = stripped else {
        return Err(format!(
            "read path {:?}.{} targets a non-record root",
            path.alias,
            path.property.as_str()
        ));
    };
    let record_name = name.as_str();
    let record = env
        .record(record_name)
        .ok_or_else(|| format!("unknown record {record_name:?}"))?;
    let field = record.fields.get(path.property.as_str()).ok_or_else(|| {
        format!(
            "unknown field {:?} on record {record_name:?}",
            path.property.as_str()
        )
    })?;
    Ok(&field.ty)
}

fn check_totality_and_ops(
    program: &CoreProgram,
    core: &AdmittedCore,
) -> Result<(), CoreAdmissionError> {
    check_budget_and_ops(program, core)?;
    if let Totality::Fallible { kinds, .. } = core.totality() {
        return Err(CoreAdmissionError::invalid(format!(
            "program must be total within its declared fuel bound (worst-case fuel {}, budget {}, possible traps {kinds:?})",
            core.report().cost_bound,
            core.budget()
        )));
    }
    Ok(())
}

fn check_budget_and_ops(
    program: &CoreProgram,
    core: &AdmittedCore,
) -> Result<(), CoreAdmissionError> {
    if !core.settings().is_empty() {
        return Err(CoreAdmissionError::invalid(
            "program cannot read law settings at this site",
        ));
    }
    if core.report().cost_bound > core.budget() {
        return Err(CoreAdmissionError::over_budget(format!(
            "static worst-case fuel {} exceeds budget {}",
            core.report().cost_bound,
            core.budget()
        )));
    }
    let mut op_error: Option<String> = None;
    each_op(program, &mut |op| {
        if op_error.is_some() {
            return;
        }
        if matches!(op, Op::Declassify { .. } | Op::Endorse { .. }) {
            op_error = Some("program contains a policy-only label operation".to_owned());
        }
    });
    if let Some(message) = op_error {
        return Err(CoreAdmissionError::invalid(message));
    }
    Ok(())
}

/// Admit `program` against `env` without constraining the result type.
pub(crate) fn admit_program_against_env_any(
    program: &CoreProgram,
    env: &ZenTypeEnv,
    budget: u64,
) -> Result<AdmittedCore, CoreAdmissionError> {
    admit_bound_expression(program, env, budget, false)
}

pub(crate) fn admit_precondition(
    program: &CoreProgram,
    env: &ZenTypeEnv,
    budget: u64,
) -> Result<AdmittedCore, CoreAdmissionError> {
    let core = admit_bound_expression(program, env, budget, true)?;
    check_result(&core, &Type::Bool, env)?;
    Ok(core)
}

fn admit_bound_expression(
    program: &CoreProgram,
    env: &ZenTypeEnv,
    budget: u64,
    precondition: bool,
) -> Result<AdmittedCore, CoreAdmissionError> {
    if !program.params.is_empty() {
        return Err(CoreAdmissionError::invalid(
            "expression program cannot declare parameters",
        ));
    }
    let core_env = core_env_for_zen(env, budget);
    let core = admit_core(program.clone(), &core_env)
        .map_err(|error| CoreAdmissionError::invalid(error.to_string()))?;
    if precondition && crate::law_core::precondition_calendar_sites(program, &core.report().traps) {
        check_budget_and_ops(program, &core)?;
    } else {
        check_totality_and_ops(program, &core)?;
    }
    check_reads(program, &core, env, None)?;
    Ok(core)
}

fn check_reads(
    program: &CoreProgram,
    core: &AdmittedCore,
    env: &ZenTypeEnv,
    mapping_target: Option<&Type>,
) -> Result<(), CoreAdmissionError> {
    if !core.footprints().prefetch.whole_aliases.is_empty() {
        return Err(CoreAdmissionError::invalid(format!(
            "program reads undeclared alias(es): {:?}",
            core.footprints().prefetch.whole_aliases
        )));
    }
    for (path, read_ty) in core.read_types() {
        let declared = resolve_path_type(path, env).map_err(CoreAdmissionError::invalid)?;
        let direct_quantity = mapping_target.is_some_and(|target| {
            path.alias == norn_expr::INPUT_VARIABLE
                && matches!(declared, Type::Number)
                && matches!(read_ty, CoreType::Quantity(_))
                && matches!(program.body.lets.as_slice(), [binding] if binding.id == program.body.result && matches!(binding.op, Op::Read { .. }))
                && core_type_matches_zen(read_ty, target, env)
        });
        if !direct_quantity && !core_type_matches_zen(read_ty, declared, env) {
            return Err(CoreAdmissionError::invalid(format!(
                "read path {:?}.{} declares {read_ty:?}, incompatible with environment type {declared:?}",
                path.alias,
                path.property.as_str()
            )));
        }
    }
    for path in program.read_paths() {
        resolve_path_type(&path, env).map_err(CoreAdmissionError::invalid)?;
    }
    Ok(())
}

/// A mapping quarantines a row whose local timestamp cannot be resolved.
/// All other operations must be total, including other calendar arithmetic.
pub(crate) fn admit_mapping_program(
    program: &CoreProgram,
    context: Option<(&ZenTypeEnv, &Type)>,
) -> Result<AdmittedCore, CoreAdmissionError> {
    use norn_ir::v2::core::TrapKind;
    if !program.params.is_empty() {
        return Err(CoreAdmissionError::invalid(
            "mapping cannot declare parameters",
        ));
    }
    let budget = super::DEFAULT_CORE_BUDGET;
    let env = context.map_or_else(
        || core_env_for_program(program, budget),
        |(bindings, _)| core_env_for_zen(bindings, budget),
    );
    let core = admit_core(program.clone(), &env)
        .map_err(|error| CoreAdmissionError::invalid(error.to_string()))?;
    check_budget_and_ops(program, &core)?;
    if !core.report().traps.is_empty() {
        let result = program.body.result;
        let resolves_input = program
            .read_paths()
            .iter()
            .any(|path| path.alias == norn_expr::INPUT_VARIABLE)
            && program.body.lets.iter().any(|binding| {
                binding.id == result && matches!(binding.op, Op::ResolveLocalTimestamp { .. })
            });
        if !resolves_input
            || !core.report().traps.iter().all(|site| {
                site.at == result
                    && matches!(
                        site.kind,
                        TrapKind::DateOverflow
                            | TrapKind::InvalidLocalTimestamp
                            | TrapKind::InvalidTimezone
                            | TrapKind::NonexistentLocalTime
                            | TrapKind::AmbiguousLocalTime
                    )
            })
        {
            check_totality_and_ops(program, &core)?;
        }
    }
    if let Some((bindings, expected)) = context {
        check_reads(program, &core, bindings, Some(expected))?;
        check_result(&core, expected, bindings)?;
    }
    Ok(core)
}

/// Admit `program` against `env` and verify its result range satisfies `expected`.
pub(crate) fn admit_program_against_env(
    program: &CoreProgram,
    env: &ZenTypeEnv,
    expected: &Type,
    budget: u64,
) -> Result<AdmittedCore, CoreAdmissionError> {
    let core = admit_program_against_env_any(program, env, budget)?;
    check_result(&core, expected, env)?;
    Ok(core)
}

fn check_result(
    core: &AdmittedCore,
    expected: &Type,
    env: &ZenTypeEnv,
) -> Result<(), CoreAdmissionError> {
    if !abs_matches_zen(core.range(), expected, env) {
        return Err(CoreAdmissionError::invalid(format!(
            "program returns {:?}, expected {expected:?}",
            core.range()
        )));
    }
    Ok(())
}

/// Admit a JDM unary input cell [`CoreProgram`]: param 0 must be named `"$"`
/// with a declared column type, returning Boolean within `budget`.
pub(crate) fn admit_unary_cell_program(
    program: &CoreProgram,
    budget: u64,
) -> Result<AdmittedCore, CoreAdmissionError> {
    if program.params.len() != 1 {
        return Err(CoreAdmissionError::invalid(
            "unary input cell program must declare exactly one parameter named \"$\"",
        ));
    }
    let Some(param) = program.params.iter().next() else {
        return Err(CoreAdmissionError::invalid(
            "unary input cell program missing parameter \"$\"",
        ));
    };
    if param.name != "$" {
        return Err(CoreAdmissionError::invalid(format!(
            "unary input cell parameter 0 must be named \"$\", found {:?}",
            param.name
        )));
    }
    let core = admit_program_standalone(program, budget)?;
    if core.range() != &Abs::Bool {
        return Err(CoreAdmissionError::invalid(format!(
            "unary input cell program must return Boolean, got {:?}",
            core.range()
        )));
    }
    Ok(core)
}

pub(crate) fn admit_decision_output(
    program: &CoreProgram,
    budget: u64,
) -> Result<AdmittedCore, CoreAdmissionError> {
    let core = admit_core(program.clone(), &core_env_for_program(program, budget))
        .map_err(|error| CoreAdmissionError::invalid(error.to_string()))?;
    check_budget_and_ops(program, &core)?;
    Ok(core)
}

/// Admit a standalone [`CoreProgram`] (e.g., a switch condition)
/// under its own read aliases and fuel budget.
pub(crate) fn admit_program_standalone(
    program: &CoreProgram,
    budget: u64,
) -> Result<AdmittedCore, CoreAdmissionError> {
    let core_env = core_env_for_program(program, budget);
    let core = admit_core(program.clone(), &core_env)
        .map_err(|error| CoreAdmissionError::invalid(error.to_string()))?;
    check_totality_and_ops(program, &core)?;
    Ok(core)
}
