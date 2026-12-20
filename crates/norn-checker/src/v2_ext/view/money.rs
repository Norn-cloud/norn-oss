use std::collections::BTreeSet;

use norn_ir::metric::DimensionPath;
use norn_ir::v2::ty::CoreType;
use norn_ir::v2::view::{AggFn, ViewIrV2, ViewPath, ViewValue, average_type, fixed_currencies};
use norn_ir::{LinkId, Multiplicity, PropertyAdditivity, PropertyId, PropertyType};

use super::{Site, codes};
use crate::entity_instance::{EffectiveCatalog, EffectiveKind, EffectiveProperty};
use crate::metric_interchange::{codes as metric, currency_source};

struct Labels<'a> {
    fixed_currencies: BTreeSet<&'a PropertyId>,
    grouped: BTreeSet<&'a PropertyId>,
    aggregate: bool,
    visible: BTreeSet<&'a ViewPath>,
    visible_summary: BTreeSet<&'a ViewPath>,
    summary: BTreeSet<&'a str>,
    title: Option<&'a str>,
}

impl<'a> Labels<'a> {
    fn new(view: &'a ViewIrV2) -> Self {
        let display = view.presentation.as_ref();
        let summary: BTreeSet<_> = display
            .and_then(|p| p.summary_columns.as_ref())
            .into_iter()
            .flatten()
            .map(String::as_str)
            .collect();
        let mut visible = BTreeSet::new();
        let mut visible_summary = BTreeSet::new();
        for column in &view.select {
            if let ViewValue::Field { path } = &column.value
                && !display
                    .and_then(|p| p.fields.get(&column.name))
                    .is_some_and(|field| field.hidden || field.technical)
            {
                visible.insert(path);
                if summary.contains(column.name.as_str()) {
                    visible_summary.insert(path);
                }
            }
        }
        Self {
            fixed_currencies: fixed_currencies(view).into_keys().collect(),
            grouped: view.group_by.iter().collect(),
            aggregate: !view.group_by.is_empty()
                || view
                    .select
                    .iter()
                    .any(|column| matches!(&column.value, ViewValue::Aggregate { .. })),
            visible,
            visible_summary,
            summary,
            title: display.and_then(|p| p.title_property.as_deref()),
        }
    }

    fn includes(&self, column: Option<&str>, path: &ViewPath) -> bool {
        (!self.aggregate || (path.hops.is_empty() && self.grouped.contains(&path.property)))
            && self.visible.contains(path)
            && column.is_none_or(|name| {
                self.title != Some(name)
                    && (!self.summary.contains(name) || self.visible_summary.contains(path))
            })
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
        AggFn::Count | AggFn::Avg => return false,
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

struct Measure<'a> {
    owner: &'a str,
    hops: &'a [LinkId],
    field: &'a EffectiveProperty,
}

impl<'a> Measure<'a> {
    fn resolve(
        catalog: &'a EffectiveCatalog,
        mut owner: &'a str,
        hops: &'a [LinkId],
        id: &PropertyId,
    ) -> Option<Self> {
        for hop in hops {
            let link = catalog
                .links_for_object_type(owner)?
                .iter()
                .find(|link| &link.id == hop)?;
            if link.cardinality.to == Multiplicity::Many {
                return None;
            }
            owner = link.target.as_str();
        }
        let field = catalog
            .object_type_named(owner)?
            .ok()?
            .property(id.as_str())?;
        Some(Self { owner, hops, field })
    }

    fn currency(&self) -> Option<&'a DimensionPath> {
        let EffectiveKind::Base(PropertyType::Decimal {
            currency_source, ..
        }) = &self.field.kind
        else {
            return None;
        };
        currency_source.as_ref()
    }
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
    let mut unprojected: BTreeSet<_> = view.group_by.iter().collect();
    for (index, column) in view.select.iter().enumerate() {
        let path = column.stored_path();
        let measure =
            path.and_then(|source| Measure::resolve(catalog, root, &source.hops, &source.property));
        let col_at = format!("{pointer}/select/{index}");
        if (dimensions || column.currency_source.is_some())
            && measure
                .as_ref()
                .and_then(|m| m.currency().map(|p| p.prefixed(m.hops)))
                != column.currency_source
        {
            site.push(
                metric::CURRENCY_SOURCE_MISMATCH,
                &format!("{col_at}/currencySource"),
                format!(
                    "{}: {} must use the stored measure's currency source",
                    view.view_id, column.name
                ),
            );
        }
        let at = format!("{col_at}/value");
        match &column.value {
            ViewValue::Field { path } => {
                let grouped = path.hops.is_empty() && unprojected.remove(&path.property);
                if !dimensions && !grouped {
                    continue;
                }
            }
            ViewValue::Aggregate {
                fun: AggFn::Count, ..
            }
            | ViewValue::Computed { .. } => continue,
            ViewValue::Aggregate { fun, .. } => {
                if let Some(measure) = &measure {
                    check_aggregate(site, &col_at, &view.view_id, column, *fun, measure);
                }
            }
        }
        let Some(measure) = measure else {
            site.push(
                codes::CORE_ADMIT,
                &at,
                format!(
                    "{}: column {} requires a stored property of {root}",
                    view.view_id, column.name
                ),
            );
            continue;
        };
        check_dimensions(
            site,
            &at,
            view,
            catalog,
            Some(&column.name),
            &measure,
            &keys,
        );
    }
    for (index, id) in view.group_by.iter().enumerate() {
        if unprojected.contains(id)
            && let Some(measure) = Measure::resolve(catalog, root, &[], id)
        {
            check_dimensions(
                site,
                &format!("{pointer}/groupBy/{index}"),
                view,
                catalog,
                None,
                &measure,
                &keys,
            );
        }
    }
}

fn check_aggregate(
    site: &mut Site<'_>,
    at: &str,
    view: &str,
    column: &norn_ir::v2::view::ViewColumn,
    fun: AggFn,
    measure: &Measure<'_>,
) {
    let field = measure.field;
    let owner = measure.owner;
    let id = field.id.as_str();
    let name = &column.name;
    let place = format!("{at}/value");
    let EffectiveKind::Base(ty) = &field.kind else {
        site.push(
            codes::CORE_ADMIT,
            &place,
            format!("{view}: aggregate {name} requires a resolved scalar type"),
        );
        return;
    };
    if field.is_computed() {
        site.push(
            codes::CORE_ADMIT,
            &place,
            format!("{view}: aggregate {name} requires a stored property of {owner}"),
        );
        return;
    }
    if fun != AggFn::Avg
        && matches!(
            ty,
            PropertyType::Decimal {
                per_unit: Some(_),
                ..
            }
        )
    {
        site.push(
            metric::UNSUPPORTED_SEMANTICS,
            &place,
            format!("{view}: aggregate {name} does not support per-unit rate {owner}.{id}"),
        );
        return;
    }
    if !aggregate_unit_matches(ty, &column.ty) {
        site.push(
            metric::UNIT_MISMATCH,
            &place,
            format!("{view}: aggregate {name} must preserve the unit of {owner}.{id}"),
        );
    }
    if fun == AggFn::Avg {
        if average_of(field).as_ref() != Some(&column.ty) {
            site.push(
                codes::CORE_ADMIT,
                at,
                format!("{view}: avg {name} needs a required integer or decimal with a compatible result type and unit"),
            );
        }
    } else if !aggregate_type_matches(fun, field.nullable, ty, &column.ty) {
        site.push(
            codes::CORE_ADMIT,
            &place,
            format!("{view}: aggregate {name} type does not match stored {owner}.{id}"),
        );
    }
    if let Some(code) = aggregate_refusal(fun, ty) {
        site.push(
            code,
            &place,
            format!("{view}: {owner}.{id} does not support {fun:?} under its aggregation contract"),
        );
    }
}

fn check_dimensions<'a>(
    site: &mut Site<'_>,
    at: &str,
    view: &'a ViewIrV2,
    catalog: &EffectiveCatalog,
    column: Option<&str>,
    measure: &Measure<'_>,
    keys: &std::cell::OnceCell<Labels<'a>>,
) {
    let EffectiveKind::Base(PropertyType::Decimal { unit_source, .. }) = &measure.field.kind else {
        return;
    };
    let id = measure.field.id.as_str();
    let owner = measure.owner;
    if unit_source.iter().any(|key| {
        !keys.get_or_init(|| Labels::new(view)).includes(
            column,
            &ViewPath {
                hops: measure.hops.to_vec(),
                property: key.clone(),
            },
        )
    }) {
        site.push(
            metric::INVALID_MEASURE,
            at,
            format!(
                "{}: display each unit dimension of {owner}.{id} and group by it when aggregating",
                view.view_id
            ),
        );
    }
    let Some(path) = measure.currency() else {
        return;
    };
    let Some(currency) = currency_source(catalog, owner, path) else {
        site.push(
            metric::INVALID_CURRENCY,
            at,
            format!(
                "{}: {owner}.{id} requires one non-null currency source",
                view.view_id
            ),
        );
        return;
    };
    if matches!(&currency.kind, EffectiveKind::Base(PropertyType::Enum { values }) if values.len() == 1)
    {
        return;
    }
    let labels = keys.get_or_init(|| Labels::new(view));
    let full = path.prefixed(measure.hops);
    if full.links.is_empty() && labels.fixed_currencies.contains(&full.property) {
        return;
    }
    let key = ViewPath {
        hops: full.links,
        property: full.property,
    };
    if !labels.includes(column, &key) {
        site.push(metric::CURRENCY_SOURCE_MISMATCH, at, format!("{}: display the currency of {owner}.{id} and group by it when aggregating, or use one fixed currency", view.view_id));
    }
}
