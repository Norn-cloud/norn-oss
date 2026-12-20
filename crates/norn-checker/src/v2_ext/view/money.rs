use std::collections::{BTreeMap, BTreeSet};

use norn_ir::v2::core::{BinOp, Literal, Op};
use norn_ir::v2::view::{AggFn, ViewIrV2, ViewValue, average_type};
use norn_ir::{PropertyAdditivity, PropertyId, PropertyType, SliceKey};

use super::{Site, codes};
use crate::entity_instance::{EffectiveCatalog, EffectiveKind, EffectiveProperty};
use crate::metric_interchange::{codes as metric, currency_source};
use norn_ir::v2::ty::CoreType;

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

struct Labels<'a> {
    fixed_currencies: BTreeSet<&'a PropertyId>,
    grouped: BTreeSet<&'a PropertyId>,
    visible_summary: BTreeSet<&'a PropertyId>,
    summary: BTreeSet<&'a str>,
}

impl<'a> Labels<'a> {
    fn new(view: &'a ViewIrV2) -> Self {
        let display = view.presentation.as_ref();
        let summary: BTreeSet<_> = display
            .and_then(|p| p.summary_columns.as_ref())
            .into_iter()
            .flatten()
            .map(String::as_str)
            .chain(display.and_then(|p| p.title_property.as_deref()))
            .collect();
        let groups: BTreeSet<_> = view.group_by.iter().collect();
        let mut grouped = BTreeSet::new();
        let mut visible_summary = BTreeSet::new();
        for column in &view.select {
            if let ViewValue::Field { path } = &column.value
                && path.hops.is_empty()
                && groups.contains(&path.property)
                && !display
                    .and_then(|p| p.fields.get(&column.name))
                    .is_some_and(|field| field.hidden || field.technical)
            {
                grouped.insert(&path.property);
                if summary.contains(column.name.as_str()) {
                    visible_summary.insert(&path.property);
                }
            }
        }
        Self {
            fixed_currencies: fixed_currencies(view),
            grouped,
            visible_summary,
            summary,
        }
    }

    fn includes(&self, column: &str, dimension: &PropertyId) -> bool {
        self.grouped.contains(dimension)
            && (!self.summary.contains(column) || self.visible_summary.contains(dimension))
    }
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

fn average_of(field: &EffectiveProperty) -> Option<CoreType> {
    if field.nullable {
        return None;
    }
    let EffectiveKind::Base(ty) = &field.kind else {
        return None;
    };
    match ty {
        PropertyType::Integer { .. } => average_type(0, None),
        PropertyType::Decimal {
            scale,
            unit,
            per_unit: None,
            ..
        } => average_type(u8::try_from(scale.0).ok()?, unit.as_ref()),
        PropertyType::Decimal {
            per_unit: Some(_), ..
        }
        | PropertyType::Text { .. }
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
}

fn aggregate_refusal(fun: AggFn, ty: &PropertyType) -> Option<&'static str> {
    match fun {
        AggFn::Sum => sum_refusal(ty),
        AggFn::Avg if matches!(ty.additivity(), PropertyAdditivity::Ratio { .. }) => {
            Some(metric::RATIO_AGGREGATION)
        }
        AggFn::Count | AggFn::Min | AggFn::Max | AggFn::Avg => None,
    }
}

fn declared_currency(field: &EffectiveProperty) -> Option<&norn_ir::metric::DimensionPath> {
    let EffectiveKind::Base(PropertyType::Decimal {
        currency_source, ..
    }) = &field.kind
    else {
        return None;
    };
    currency_source.as_ref()
}

pub(super) fn check(
    site: &mut Site<'_>,
    pointer: &str,
    view: &ViewIrV2,
    catalog: &EffectiveCatalog,
) {
    let keys = std::cell::OnceCell::new();
    let dimensions = view.uses_measure_sources();
    let root = view.from.as_str();
    let object = catalog.object_type_named(root).and_then(Result::ok);
    for (index, column) in view.select.iter().enumerate() {
        let field = column
            .stored_property()
            .and_then(|id| object?.property(id.as_str()));
        if (dimensions || column.currency_source.is_some())
            && field.and_then(declared_currency) != column.currency_source.as_ref()
        {
            site.push(
                metric::CURRENCY_SOURCE_MISMATCH,
                &format!("{pointer}/select/{index}/currencySource"),
                format!(
                    "{}: {} must use the stored measure's currency source",
                    view.view_id, column.name
                ),
            );
        }
        let ViewValue::Aggregate {
            fun: fun @ (AggFn::Sum | AggFn::Avg | AggFn::Min | AggFn::Max),
            ..
        } = &column.value
        else {
            continue;
        };
        let col_at = format!("{pointer}/select/{index}");
        let at = format!("{col_at}/value");
        let Some(field) = field else {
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
        if *fun == AggFn::Avg && average_of(field).as_ref() != Some(&column.ty) {
            site.push(
                codes::CORE_ADMIT,
                &col_at,
                format!("{}: avg {} needs a required integer or decimal with a compatible result type and unit", view.view_id, column.name)
            );
        }
        let EffectiveKind::Base(ty) = &field.kind else {
            continue;
        };
        let id = field.id.as_str();
        if let Some(code) = aggregate_refusal(*fun, ty) {
            site.push(
                code,
                &at,
                format!(
                    "{}: {root}.{id} does not support {fun:?} under its aggregation contract",
                    view.view_id
                ),
            );
        }
        check_dimensions(site, &at, view, catalog, &column.name, field, &keys);
    }
}

fn check_dimensions<'a>(
    site: &mut Site<'_>,
    at: &str,
    view: &'a ViewIrV2,
    catalog: &EffectiveCatalog,
    column: &str,
    field: &EffectiveProperty,
    keys: &std::cell::OnceCell<Labels<'a>>,
) {
    let EffectiveKind::Base(ty) = &field.kind else {
        return;
    };
    let id = field.id.as_str();
    let root = view.from.as_str();
    if let PropertyType::Decimal { unit_source, .. } = ty
        && unit_source
            .iter()
            .any(|key| !keys.get_or_init(|| Labels::new(view)).includes(column, key))
    {
        site.push(
            metric::INVALID_MEASURE,
            at,
            format!(
                "{}: group by and display every unit dimension before aggregating {root}.{id}",
                view.view_id
            ),
        );
    }
    let Some(path) = declared_currency(field) else {
        return;
    };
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
        site.push(metric::CURRENCY_SOURCE_MISMATCH, at, format!("{}: {root}.{id} has a variable linked currency. Use a single-code target or an amount with a local currency source", view.view_id));
        return;
    }
    let code = &path.property;
    let labels = keys.get_or_init(|| Labels::new(view));
    if !labels.fixed_currencies.contains(code) && !labels.includes(column, code) {
        site.push(metric::CURRENCY_SOURCE_MISMATCH, at, format!("{}: group by and select {root}.{} or filter it to one currency before aggregating {root}.{id}", view.view_id, code.as_str()));
    }
}
