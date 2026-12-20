use std::collections::{BTreeMap, BTreeSet};

use norn_ir::v2::core::{BinOp, Literal, Op};
use norn_ir::v2::view::{AggFn, ViewIrV2, ViewValue};
use norn_ir::{PropertyAdditivity, PropertyId, PropertyType, SliceKey};

use super::{Site, codes};
use crate::entity_instance::{EffectiveCatalog, EffectiveKind};
use crate::metric_interchange::{codes as metric, currency_source};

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
            fun: fun @ (AggFn::Sum | AggFn::Min | AggFn::Max),
            path,
        } = &column.value
        else {
            continue;
        };
        let at = format!("{pointer}/select/{index}/value");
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
            continue;
        };
        let id = field.id.as_str();
        let stored_unit = if let PropertyType::Decimal { unit, .. } = ty {
            unit.as_ref()
        } else {
            None
        };
        let output_unit = column
            .ty
            .non_optional()
            .decimal_parts()
            .and_then(|(_, unit)| unit);
        if stored_unit != output_unit {
            site.push(
                metric::UNIT_MISMATCH,
                &at,
                format!(
                    "{}: aggregate {} must preserve the unit of {root}.{id}",
                    view.view_id, column.name
                ),
            );
        }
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
