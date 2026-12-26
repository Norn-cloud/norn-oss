use std::collections::{BTreeMap, BTreeSet};

use norn_ir::metric::DimensionPath;
use norn_ir::v2::core::{BinOp, Literal, Op};
use norn_ir::v2::view::{AggFn, ViewIrV2, ViewPath, ViewValue, average_type};
use norn_ir::{LinkId, Multiplicity, PropertyAdditivity, PropertyId, PropertyType, SliceKey};

use super::{Site, codes};
use crate::entity_instance::{EffectiveCatalog, EffectiveKind, EffectiveProperty};
use crate::metric_interchange::{codes as metric, currency_source};
use norn_ir::v2::ty::CoreType;

fn fixed_currencies(view: &ViewIrV2) -> BTreeMap<&PropertyId, BTreeSet<&str>> {
    let mut fixed: BTreeMap<&PropertyId, BTreeSet<&str>> = BTreeMap::new();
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
                    fixed.entry(&path.property).or_default().insert(code);
                }
            }
        }
    }
    fixed
}

struct Labels<'a> {
    fixed_currencies: BTreeMap<&'a PropertyId, BTreeSet<&'a str>>,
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
            fixed_currencies: fixed_currencies(view),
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

pub(in crate::v2_ext) fn measures_in(
    catalog: &EffectiveCatalog,
    view: &ViewIrV2,
    path: &ViewPath,
    unit: &str,
) -> bool {
    let root = view.from.as_str();
    let Some(measure) = Measure::resolve(catalog, root, &path.hops, &path.property) else {
        return false;
    };
    let EffectiveKind::Base(ty) = &measure.field.kind else {
        return false;
    };
    match ty {
        PropertyType::Integer { .. } => true,
        PropertyType::Decimal {
            unit: declared,
            currency_source: None,
            per_unit: None,
            unit_source,
            ..
        } => {
            unit_source.is_empty()
                && declared
                    .as_ref()
                    .is_none_or(|declared| declared.code == unit)
        }
        PropertyType::Decimal {
            currency_source: Some(source),
            ..
        } => measured_currency(catalog, view, source, unit),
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
        | PropertyType::Ref { .. } => false,
    }
}

fn measured_currency(
    catalog: &EffectiveCatalog,
    view: &ViewIrV2,
    source: &DimensionPath,
    unit: &str,
) -> bool {
    let Some(currency) = currency_source(catalog, view.from.as_str(), source) else {
        return false;
    };
    if let EffectiveKind::Base(PropertyType::Enum { values }) = &currency.kind
        && let [only] = values.as_slice()
    {
        return only.value == unit;
    }
    source.links.is_empty()
        && fixed_currencies(view)
            .get(&source.property)
            .is_some_and(|codes| codes.len() == 1 && codes.contains(unit))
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
    if fun == AggFn::Avg && average_of(measure.field).as_ref() != Some(&column.ty) {
        site.push(
            codes::CORE_ADMIT,
            at,
            format!("{view}: avg {} needs a required integer or decimal with a compatible result type and unit", column.name)
        );
    }
    if let EffectiveKind::Base(ty) = &measure.field.kind
        && let Some(code) = aggregate_refusal(fun, ty)
    {
        site.push(
            code,
            &format!("{at}/value"),
            format!(
                "{view}: {}.{} does not support {fun:?} under its aggregation contract",
                measure.owner,
                measure.field.id.as_str()
            ),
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
    if full.links.is_empty() && labels.fixed_currencies.contains_key(&full.property) {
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
