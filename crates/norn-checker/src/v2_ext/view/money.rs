use std::collections::BTreeSet;

use norn_ir::v2::ty::CoreType;
use norn_ir::v2::view::{AggFn, ViewIrV2, ViewValue, fixed_currencies};
use norn_ir::{PropertyAdditivity, PropertyId, PropertyType};

use super::{Site, codes};
use crate::entity_instance::{EffectiveCatalog, EffectiveKind, EffectiveProperty};
use crate::metric_interchange::{codes as metric, currency_source};

fn labelled_or_fixed(view: &ViewIrV2) -> BTreeSet<&PropertyId> {
    let mut keys: BTreeSet<_> = fixed_currencies(view).into_keys().collect();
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

fn aggregate_unit_matches(stored: &PropertyType, output: &CoreType) -> bool {
    let source = if let PropertyType::Decimal { unit, .. } = stored {
        unit.as_ref()
    } else {
        None
    };
    source
        == output
            .non_optional()
            .decimal_parts()
            .and_then(|(_, unit)| unit)
}

fn aggregate_type_matches(
    fun: AggFn,
    nullable: bool,
    stored: &PropertyType,
    output: &CoreType,
) -> bool {
    let inner = match fun {
        AggFn::Sum => {
            if nullable || matches!(output, CoreType::Option { .. }) {
                return false;
            }
            output
        }
        AggFn::Min | AggFn::Max => {
            let CoreType::Option { inner } = output else {
                return false;
            };
            inner.as_ref()
        }
        AggFn::Count => return false,
    };
    match stored {
        PropertyType::Integer { .. } => matches!(inner, CoreType::Int(_)),
        PropertyType::Decimal { scale, .. } => inner
            .decimal_parts()
            .is_some_and(|(amount, _)| u64::from(amount.scale) == scale.0),
        PropertyType::Boolean {} => fun != AggFn::Sum && matches!(inner, CoreType::Bool),
        PropertyType::Date {} => fun != AggFn::Sum && matches!(inner, CoreType::Date),
        PropertyType::Timestamp { .. } => fun != AggFn::Sum && matches!(inner, CoreType::Instant),
        PropertyType::Text { .. } | PropertyType::Enum { .. } => {
            fun != AggFn::Sum
                && matches!(
                    inner,
                    CoreType::Text { .. } | CoreType::Currency | CoreType::Enum { .. }
                )
        }
        PropertyType::DecimalBinding { .. }
        | PropertyType::Duration {}
        | PropertyType::Record { .. }
        | PropertyType::JsonExt { .. }
        | PropertyType::Ref { .. } => false,
    }
}

fn check_currency<'a>(
    site: &mut Site<'_>,
    at: &str,
    view: &'a ViewIrV2,
    catalog: &EffectiveCatalog,
    keys: &std::cell::OnceCell<BTreeSet<&'a PropertyId>>,
    field: &EffectiveProperty,
) {
    let EffectiveKind::Base(PropertyType::Decimal {
        currency_source: Some(path),
        ..
    }) = &field.kind
    else {
        return;
    };
    let root = view.from.as_str();
    let id = field.id.as_str();
    let Some(currency) = currency_source(catalog, root, path) else {
        site.push(
            metric::INVALID_CURRENCY,
            at,
            format!(
                "{}: {root}.{id} requires one non-null currency source",
                view.view_id
            ),
        );
        return;
    };
    if matches!(&currency.kind, EffectiveKind::Base(PropertyType::Enum { values }) if values.len() == 1)
    {
        return;
    }
    if !path.links.is_empty() {
        site.push(
            metric::CURRENCY_SOURCE_MISMATCH,
            at,
            format!(
                "{}: {root}.{id} has a variable linked currency. Use a single-code target or an amount with a local currency source",
                view.view_id
            ),
        );
        return;
    }
    let code = &path.property;
    if !keys.get_or_init(|| labelled_or_fixed(view)).contains(code) {
        site.push(
            metric::CURRENCY_SOURCE_MISMATCH,
            at,
            format!(
                "{}: group by and select {root}.{} or filter it to one currency before aggregating {root}.{id}",
                view.view_id,
                code.as_str()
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
            .filter(|field| !field.is_computed())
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
            site.push(
                codes::CORE_ADMIT,
                &at,
                format!(
                    "{}: aggregate {} requires a resolved scalar type",
                    view.view_id, column.name
                ),
            );
            continue;
        };
        let id = field.id.as_str();
        if matches!(
            ty,
            PropertyType::Decimal {
                per_unit: Some(_),
                ..
            }
        ) {
            site.push(
                metric::UNSUPPORTED_SEMANTICS,
                &at,
                format!(
                    "{}: aggregate {} does not support per-unit rate {root}.{id}",
                    view.view_id, column.name
                ),
            );
            continue;
        }
        if !aggregate_unit_matches(ty, &column.ty) {
            site.push(
                metric::UNIT_MISMATCH,
                &at,
                format!(
                    "{}: aggregate {} must preserve the unit of {root}.{id}",
                    view.view_id, column.name
                ),
            );
        }
        if !aggregate_type_matches(*fun, field.nullable, ty, &column.ty) {
            site.push(
                codes::CORE_ADMIT,
                &at,
                format!(
                    "{}: aggregate {} type does not match stored {root}.{id}",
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
        check_currency(site, &at, view, catalog, &keys, field);
    }
}
