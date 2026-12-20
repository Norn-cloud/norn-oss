use std::collections::{BTreeMap, BTreeSet};

use norn_ir::v2::core::{BinOp, Literal, Op};
use norn_ir::v2::ty::CoreType;
use norn_ir::v2::view::{AggFn, ViewColumn, ViewIrV2, ViewValue};
use norn_ir::{PropertyAdditivity, PropertyId, PropertyType, SliceKey};

use super::{Site, codes};
use crate::entity_instance::{EffectiveCatalog, EffectiveKind, EffectiveProperty};
use crate::metric_interchange::{codes as metric, currency_source};

const AVG_MIN_SCALE: u8 = 6;
const MAX_DECIMAL_SCALE: u8 = 28;

fn fixed_currencies(view: &ViewIrV2) -> BTreeSet<&PropertyId> {
    let mut fixed = BTreeSet::new();
    let Some(filter) = &view.filter else {
        return fixed;
    };
    let [row] = filter.slice.as_slice() else {
        return fixed;
    };
    if row.object_type != view.from || row.optional || row.key != SliceKey::TriggerObject {
        return fixed;
    }
    let body = &filter.program.body;
    let ops: BTreeMap<_, _> = body
        .lets
        .iter()
        .map(|binding| (binding.id, &binding.op))
        .collect();
    let mut required = BTreeSet::from([body.result]);
    for binding in body.lets.iter().rev() {
        if !required.remove(&binding.id) {
            continue;
        }
        let Op::Bin { fun, lhs, rhs } = &binding.op else {
            continue;
        };
        if *fun == BinOp::And {
            required.extend([*lhs, *rhs]);
        } else if *fun == BinOp::Eq {
            for (field, constant) in [(lhs, rhs), (rhs, lhs)] {
                if let Some(Op::Read { path }) = ops.get(field).copied()
                    && path.alias == row.name
                    && path.hops.is_empty()
                    && let Some(Op::Const {
                        value: Literal::Text(code) | Literal::Enum(code),
                    }) = ops.get(constant).copied()
                    && norn_ir::is_currency_code(code)
                {
                    fixed.insert(&path.property);
                }
            }
        }
    }
    fixed
}

fn labelled_or_fixed(view: &ViewIrV2) -> BTreeSet<&PropertyId> {
    let mut keys = fixed_currencies(view);
    let groups: BTreeSet<_> = view.group_by.iter().collect();
    for column in &view.select {
        if let ViewValue::Field { path } = &column.value
            && path.hops.is_empty()
            && groups.contains(&path.property)
        {
            keys.insert(&path.property);
        }
    }
    keys
}

fn sum_refusal(ty: &PropertyType) -> Option<&'static str> {
    match ty.additivity() {
        PropertyAdditivity::Ratio { .. } => Some(metric::RATIO_AGGREGATION),
        PropertyAdditivity::NonAdditive {} => Some(metric::INVALID_ADDITIVITY),
        PropertyAdditivity::Undeclared {}
            if matches!(
                ty,
                PropertyType::Decimal {
                    currency_source: Some(_),
                    ..
                }
            ) =>
        {
            Some(metric::UNDECLARED_ADDITIVITY)
        }
        PropertyAdditivity::Undeclared {}
        | PropertyAdditivity::Additive {}
        | PropertyAdditivity::SemiAdditive {} => None,
    }
}

fn check_avg(
    site: &mut Site<'_>,
    (col_at, at): (&str, &str),
    view: &ViewIrV2,
    (root, field, ty): (&str, &EffectiveProperty, &PropertyType),
    column: &ViewColumn,
) {
    let target = if field.nullable {
        None
    } else {
        match ty {
            PropertyType::Integer { .. } => Some((0_u8, None)),
            PropertyType::Decimal { scale, unit, .. } => u8::try_from(scale.0)
                .ok()
                .filter(|&digits| digits <= MAX_DECIMAL_SCALE)
                .map(|digits| (digits, unit.as_ref())),
            PropertyType::Text { .. }
            | PropertyType::DecimalBinding { .. }
            | PropertyType::Boolean {}
            | PropertyType::Timestamp { .. }
            | PropertyType::Date {}
            | PropertyType::Duration {}
            | PropertyType::Enum { .. }
            | PropertyType::Record { .. }
            | PropertyType::JsonExt { .. }
            | PropertyType::Ref { .. } => None,
        }
    };
    let Some((source_scale, unit)) = target else {
        site.push(
            codes::CORE_ADMIT,
            at,
            format!(
                "{}: avg {} requires a required integer or decimal property of {root}",
                view.view_id, column.name
            ),
        );
        return;
    };
    if matches!(ty.additivity(), PropertyAdditivity::Ratio { .. }) {
        site.push(
            metric::RATIO_AGGREGATION,
            at,
            format!(
                "{}: {root}.{} is a ratio and cannot be averaged directly",
                view.view_id,
                field.id.as_str()
            ),
        );
    }
    let min_scale = source_scale.max(AVG_MIN_SCALE);
    let output_ok = match unit {
        None => matches!(
            &column.ty,
            CoreType::Option { inner }
                if matches!(
                    inner.as_ref(),
                    CoreType::Decimal(dec)
                        if (min_scale..=MAX_DECIMAL_SCALE).contains(&dec.scale)
                )
        ),
        Some(expected_unit) => matches!(
            &column.ty,
            CoreType::Option { inner }
                if matches!(
                    inner.as_ref(),
                    CoreType::Quantity(qty)
                        if &qty.unit == expected_unit
                            && (min_scale..=MAX_DECIMAL_SCALE).contains(&qty.amount.scale)
                )
        ),
    };
    if !output_ok {
        site.push(
            codes::CORE_ADMIT,
            col_at,
            format!(
                "{}: avg column {} requires an optional decimal output with scale at least {min_scale}",
                view.view_id, column.name
            ),
        );
    }
}

pub(super) fn check(
    site: &mut Site<'_>,
    pointer: &str,
    view: &ViewIrV2,
    catalog: &EffectiveCatalog,
) {
    let keys = std::cell::OnceCell::new();
    let root = view.from.as_str();
    let object = catalog.object_type_named(root).and_then(Result::ok);
    for (index, column) in view.select.iter().enumerate() {
        let ViewValue::Aggregate {
            fun: fun @ (AggFn::Sum | AggFn::Avg | AggFn::Min | AggFn::Max),
            path,
        } = &column.value
        else {
            continue;
        };
        let col_at = format!("{pointer}/select/{index}");
        let at = format!("{col_at}/value");
        let Some(field) = path
            .as_ref()
            .filter(|path| path.hops.is_empty())
            .and_then(|path| object?.property(path.property.as_str()))
        else {
            site.push(
                codes::CORE_ADMIT,
                &at,
                format!(
                    "{}: aggregate {} requires a stored property of {root}",
                    view.view_id, column.name
                ),
            );
            continue;
        };
        let EffectiveKind::Base(ty) = &field.kind else {
            if *fun == AggFn::Avg {
                site.push(
                    codes::CORE_ADMIT,
                    &at,
                    format!(
                        "{}: avg {} requires a required integer or decimal property of {root}",
                        view.view_id, column.name
                    ),
                );
            }
            continue;
        };
        let id = field.id.as_str();
        if *fun == AggFn::Sum
            && let Some(code) = sum_refusal(ty)
        {
            site.push(
                code,
                &at,
                format!(
                    "{}: {root}.{id} does not declare support for summation",
                    view.view_id
                ),
            );
        }
        if *fun == AggFn::Avg {
            check_avg(site, (&col_at, &at), view, (root, field, ty), column);
        }
        let PropertyType::Decimal {
            currency_source: Some(path),
            ..
        } = ty
        else {
            continue;
        };
        let Some(currency) = currency_source(catalog, root, path) else {
            site.push(
                metric::INVALID_CURRENCY,
                &at,
                format!(
                    "{}: {root}.{id} requires one non-null currency source",
                    view.view_id
                ),
            );
            continue;
        };
        if matches!(&currency.kind, EffectiveKind::Base(PropertyType::Enum { values }) if values.len() == 1)
        {
            continue;
        }
        if !path.links.is_empty() {
            site.push(metric::CURRENCY_SOURCE_MISMATCH, &at, format!("{}: {root}.{id} has a variable linked currency. Use a single-code target or an amount with a local currency source", view.view_id));
            continue;
        }
        let code = &path.property;
        if !keys.get_or_init(|| labelled_or_fixed(view)).contains(code) {
            site.push(metric::CURRENCY_SOURCE_MISMATCH, &at, format!("{}: group by and select {root}.{} or filter it to one currency before aggregating {root}.{id}", view.view_id, code.as_str()));
        }
    }
}
