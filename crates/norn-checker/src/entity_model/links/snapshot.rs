//! Direct snapshot input and result domains for Core property programs.
use super::{SnapshotDomains, SnapshotScope};

use norn_ir::v2::ty::{CoreType, DecimalTy, IntRange, QuantityTy};
use norn_ir::{PropertyConstraints, PropertyType};

use crate::Diagnostic;
use crate::object_types::{Resolved, codes};
use crate::property_types::{error, span_at};

pub(in crate::entity_model) fn check_snapshot(
    program: &norn_ir::v2::core::CoreProgram,
    properties: &SnapshotDomains,
) -> Result<norn_core::AdmittedCore, String> {
    let core = crate::lifecycle_guard::admit(program)?;
    check_reads(&core, properties)?;
    Ok(core)
}

fn check_reads(core: &norn_core::AdmittedCore, properties: &SnapshotDomains) -> Result<(), String> {
    let presence_only = std::cell::LazyCell::new(|| presence_predicate(core));
    for (path, actual) in core.read_types() {
        let name = path.property.as_str();
        let Some(field) = properties.fields.get(name) else {
            if properties.scope == SnapshotScope::LocalSubtype {
                continue;
            }
            return Err(format!("unknown property {name:?}"));
        };
        let domains = &field.domains;
        if field.presence_only && !(*presence_only && matches!(actual, CoreType::Option { .. })) {
            return Err(format!(
                "currency-bound property {name:?} supports only presence tests"
            ));
        }
        if properties.scope == SnapshotScope::Complete && domains.is_empty() {
            return Err(format!("read of {name:?} has no declared property domain"));
        }
        for domain in domains {
            let Some(declared) = domain else {
                return Err(format!("read of {name:?} has no supported Core domain"));
            };
            if !core_type_covers(actual, declared) {
                if let (CoreType::Text { max_bytes: read }, CoreType::Text { max_bytes: field }) =
                    (actual, declared)
                {
                    return Err(format!(
                        "read of {name:?} accepts {read} UTF-8 bytes but the snapshot permits {field}"
                    ));
                }
                return Err(format!(
                    "read of {name:?} does not cover its declared type, constraints, nullability and unit"
                ));
            }
        }
    }
    Ok(())
}

/// A currency carried by a sibling property is unavailable to numeric Core
/// operations. Only allow flat Boolean combinations of option presence tests.
/// Excluding equality, extraction and nested blocks prevents losing the unit.
fn presence_predicate(core: &norn_core::AdmittedCore) -> bool {
    use norn_ir::v2::core::{BinOp, Op, UnOp};
    matches!(core.range(), norn_core::Abs::Bool)
        && core.program().tables.is_empty()
        && core.program().body.lets.iter().all(|binding| {
            matches!(
                &binding.op,
                Op::Read { .. }
                    | Op::Un {
                        fun: UnOp::IsSome | UnOp::Not,
                        ..
                    }
                    | Op::Bin {
                        fun: BinOp::And | BinOp::Or,
                        ..
                    }
            )
        })
}

/// UTF-8 byte bounds overapproximate text on input. On output, each
/// scalar needs at least one byte, so a byte cap of N implies at most
/// N scalars. Core ranges alone cannot prove a format or minimum.
pub(in crate::entity_model) fn check_computed(
    member: &Resolved<'_>,
    at: &[&str],
    properties: &SnapshotDomains,
    out: &mut Vec<Diagnostic>,
) {
    let Some(program) = &member.property.computed else {
        return;
    };
    if program.body.lets.is_empty() {
        return;
    }
    let result = crate::lifecycle_guard::admit_snapshot(program).and_then(|core| {
        check_reads(&core, properties)?;
        if properties.scope != SnapshotScope::Complete
            && matches!(
                member.ty.resolution,
                crate::property_types::TypeResolution::Unresolved { .. }
            )
        {
            return Ok(());
        }
        let constraints = member.constraints();
        let base = member
            .base()
            .ok_or_else(|| "unresolved computed property type".to_owned())?;
        let mut target = property_core_domain(base, &constraints, false)
            .ok_or_else(|| "unsupported computed result domain".to_owned())?;
        if !member.nullable()
            && let CoreType::Option { inner } = target
        {
            target = *inner;
        }
        if let PropertyType::Text { format } = base {
            if format.is_some()
                || constraints
                    .iter()
                    .any(|c| c.pattern.is_some() || c.min_length.is_some_and(|min| min.0 > 0))
            {
                return Err("result requires a text constraint Core cannot establish".to_owned());
            }
            let inner = if let CoreType::Option { inner } = &mut target {
                inner.as_mut()
            } else {
                &mut target
            };
            if let CoreType::Text { max_bytes } = inner {
                for limit in constraints.iter().filter_map(|c| c.max_length) {
                    *max_bytes = (*max_bytes).min(u32::try_from(limit.0).unwrap_or(u32::MAX));
                }
            }
        }
        if !core.range().narrowing(&target).is_empty() {
            return Err("computed result may exceed the declared property domain".to_owned());
        }
        Ok(())
    });
    if let Err(reason) = result {
        out.push(error(
            codes::INVALID_COMPUTED,
            format!(
                "invalid Core computation for {:?} because {reason}",
                member.property.id.as_str()
            ),
            span_at(at, &["computed"]),
        ));
    }
}

pub(crate) fn property_core_domain(
    ty: &PropertyType,
    constraints: &[&PropertyConstraints],
    presence_only: bool,
) -> Option<CoreType> {
    let nullable = constraints.iter().any(|constraint| constraint.nullable);
    let mut domain = match ty {
        PropertyType::Boolean {} => CoreType::Bool,
        PropertyType::Integer { .. } => {
            let mut lo = i64::MIN;
            let mut hi = i64::MAX;
            for constraint in constraints {
                if let Some(min) = &constraint.min {
                    lo = lo.max(min.as_str().parse().ok()?);
                }
                if let Some(max) = &constraint.max {
                    hi = hi.min(max.as_str().parse().ok()?);
                }
            }
            CoreType::Int(IntRange { lo, hi })
        }
        PropertyType::Text { .. } => {
            let chars = constraints
                .iter()
                .filter_map(|c| c.max_length)
                .map(|n| n.0)
                .min();
            let limit =
                u32::try_from(norn_ir::ValueLimits::DEFAULT.effective_string_max_bytes(chars))
                    .ok()?;
            CoreType::Text { max_bytes: limit }
        }
        PropertyType::Enum { values } => CoreType::Enum {
            values: values.iter().map(|value| value.value.clone()).collect(),
        },
        PropertyType::Timestamp { .. } => CoreType::Instant,
        PropertyType::Date {} => CoreType::Date,
        PropertyType::Duration {} => CoreType::Duration,
        PropertyType::Decimal {
            scale,
            rounding,
            unit,
            currency_source,
            per_unit,
            unit_source,
            ..
        } => {
            if (currency_source.is_some() && !presence_only)
                || per_unit.is_some()
                || !unit_source.is_empty()
            {
                return None;
            }
            let scale = u8::try_from(scale.0).ok()?;
            let (mut lo, mut hi) = (decimal_limit(scale, true)?, decimal_limit(scale, false)?);
            for constraint in constraints {
                if let Some(min) = &constraint.min
                    && decimal_cmp(min.as_str(), lo.as_str())? == std::cmp::Ordering::Greater
                {
                    lo.clone_from(min);
                }
                if let Some(max) = &constraint.max
                    && decimal_cmp(max.as_str(), hi.as_str())? == std::cmp::Ordering::Less
                {
                    hi.clone_from(max);
                }
            }
            let amount = DecimalTy {
                scale,
                lo,
                hi,
                rounding: *rounding,
            };
            if let Some(unit) = unit {
                CoreType::Quantity(Box::new(QuantityTy {
                    amount,
                    unit: unit.clone(),
                }))
            } else {
                CoreType::Decimal(Box::new(amount))
            }
        }
        PropertyType::Record { .. }
        | PropertyType::JsonExt { .. }
        | PropertyType::DecimalBinding { .. }
        | PropertyType::Ref { .. } => return None,
    };
    if nullable {
        domain = CoreType::Option {
            inner: Box::new(domain),
        };
    }
    Some(domain)
}

pub(crate) fn core_type_covers(actual: &CoreType, declared: &CoreType) -> bool {
    use CoreType as C;
    match (actual, declared) {
        (C::Option { inner: a }, C::Option { inner: d }) => core_type_covers(a, d),
        (C::Int(a), C::Int(d)) => a.lo <= d.lo && a.hi >= d.hi,
        (C::Decimal(a), C::Decimal(d)) => decimal_ty_covers(a, d),
        (C::Quantity(a), C::Quantity(d)) => {
            a.unit == d.unit && decimal_ty_covers(&a.amount, &d.amount)
        }
        (C::Text { max_bytes: a }, C::Text { max_bytes: d }) => a >= d,
        (C::Enum { values: a }, C::Enum { values: d }) => d.is_subset(a),
        (C::Bool, C::Bool)
        | (C::Instant, C::Instant)
        | (C::Date, C::Date)
        | (C::Duration, C::Duration) => true,
        _ => false,
    }
}

fn decimal_ty_covers(actual: &DecimalTy, declared: &DecimalTy) -> bool {
    actual.scale == declared.scale
        && actual.rounding == declared.rounding
        && decimal_cmp(&actual.lo.0, &declared.lo.0)
            .is_some_and(|o| o != std::cmp::Ordering::Greater)
        && decimal_cmp(&actual.hi.0, &declared.hi.0).is_some_and(|o| o != std::cmp::Ordering::Less)
}

fn decimal_limit(scale: u8, negative: bool) -> Option<norn_ir::DecimalLiteral> {
    let mut digits = norn_core::MAX_MANTISSA.to_string();
    if scale > 0 {
        let split = digits.len().checked_sub(usize::from(scale))?;
        digits.insert(split, '.');
    }
    if negative {
        digits.insert(0, '-');
    }
    Some(norn_ir::DecimalLiteral(digits))
}

fn decimal_cmp(left: &str, right: &str) -> Option<std::cmp::Ordering> {
    use crate::property_types::Decimal;
    Some(Decimal::parse_str(left)?.cmp(&Decimal::parse_str(right)?))
}
