use std::collections::{BTreeMap, BTreeSet};

use norn_ir::metric::DimensionPath;
use norn_ir::v2::core::{BinOp, Literal, Op, RulePayloadV3};
use norn_ir::v2::view::{AggFn, ViewIrV2, ViewPath, ViewValue, average_type};
use norn_ir::{LinkId, Multiplicity, PropertyAdditivity, PropertyId, PropertyType, SliceKey};

use super::{Site, codes};
use crate::entity_instance::{EffectiveCatalog, EffectiveKind, EffectiveProperty};
use crate::metric_interchange::{codes as metric, currency_source};
use norn_ir::v2::ty::CoreType;

fn fixed_currencies(view: &ViewIrV2) -> BTreeMap<ViewPath, BTreeSet<&str>> {
    let mut fixed: BTreeMap<ViewPath, BTreeSet<&str>> = BTreeMap::new();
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
                    && let Some(Op::Const {
                        value: Literal::Text(code) | Literal::Enum(code),
                    }) = ops.get(constant).copied()
                    && norn_ir::is_currency_code(code)
                {
                    let vp = ViewPath {
                        hops: path.hops.clone(),
                        property: path.property.clone(),
                    };
                    fixed.entry(vp).or_default().insert(code);
                }
            }
        }
    }
    fixed
}

fn collect_rule_equalities(
    rule: &RulePayloadV3,
    object_type: &norn_ir::ObjectTypeName,
    is_law: bool,
    edges: &mut BTreeMap<ViewPath, BTreeSet<ViewPath>>,
) {
    if is_law && rule.on_unknown.effective() != norn_ir::v2::closure::UnknownPolicy::Refuse {
        return;
    }
    let [row] = rule.slice.as_slice() else {
        return;
    };
    if row.object_type != *object_type || row.optional || row.key != SliceKey::TriggerObject {
        return;
    }
    let body = &rule.program.body;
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
        } else if *fun == BinOp::Eq
            && let (Some(Op::Read { path: left }), Some(Op::Read { path: right })) =
                (ops.get(lhs).copied(), ops.get(rhs).copied())
            && left.alias == row.name
            && right.alias == row.name
            && (!is_law || (left.hops.len() <= 1 && right.hops.len() <= 1))
        {
            let a = ViewPath {
                hops: left.hops.clone(),
                property: left.property.clone(),
            };
            let b = ViewPath {
                hops: right.hops.clone(),
                property: right.property.clone(),
            };
            if a != b {
                edges.entry(a.clone()).or_default().insert(b.clone());
                edges.entry(b).or_default().insert(a);
            }
        }
    }
}

fn path_equivalences(
    view: &ViewIrV2,
    laws: &[&RulePayloadV3],
) -> BTreeMap<ViewPath, BTreeSet<ViewPath>> {
    let mut edges = BTreeMap::new();
    if let Some(filter) = &view.filter {
        collect_rule_equalities(filter, &view.from, false, &mut edges);
    }
    for law in laws {
        collect_rule_equalities(law, &view.from, true, &mut edges);
    }
    edges
}

fn equivalent_paths(
    edges: &BTreeMap<ViewPath, BTreeSet<ViewPath>>,
    start: &ViewPath,
) -> Vec<ViewPath> {
    let mut seen = BTreeSet::from([start.clone()]);
    let mut queue = std::collections::VecDeque::from([start.clone()]);
    while let Some(cur) = queue.pop_front() {
        if let Some(neighbors) = edges.get(&cur) {
            for next in neighbors {
                if seen.insert(next.clone()) {
                    queue.push_back(next.clone());
                }
            }
        }
    }
    seen.into_iter().collect()
}

struct Labels<'a> {
    fixed_currencies: BTreeMap<ViewPath, BTreeSet<&'a str>>,
    equivalences: BTreeMap<ViewPath, BTreeSet<ViewPath>>,
    grouped: BTreeSet<&'a PropertyId>,
    aggregate: bool,
    visible: BTreeSet<&'a ViewPath>,
    visible_summary: BTreeSet<&'a ViewPath>,
    summary: BTreeSet<&'a str>,
    title: Option<&'a str>,
}

impl<'a> Labels<'a> {
    fn new(view: &'a ViewIrV2, laws: &[&RulePayloadV3]) -> Self {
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
            equivalences: path_equivalences(view, laws),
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

    fn covers_currency(&self, column: Option<&str>, path: &ViewPath) -> bool {
        equivalent_paths(&self.equivalences, path).iter().any(|eq| {
            self.fixed_currencies
                .get(eq)
                .is_some_and(|codes| codes.len() == 1)
                || self.includes(column, eq)
        })
    }

    fn includes_or_equiv(&self, column: Option<&str>, path: &ViewPath) -> bool {
        equivalent_paths(&self.equivalences, path)
            .iter()
            .any(|eq| self.includes(column, eq))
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
        } => {
            let full = source.prefixed(measure.hops);
            measured_currency(catalog, view, &full, unit)
        }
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
    let vp = ViewPath {
        hops: source.links.clone(),
        property: source.property.clone(),
    };
    let fixed = fixed_currencies(view);
    let edges = path_equivalences(view, &[]);
    equivalent_paths(&edges, &vp).iter().any(|eq| {
        fixed
            .get(eq)
            .is_some_and(|codes| codes.len() == 1 && codes.contains(unit))
    })
}

pub(super) fn check(
    site: &mut Site<'_>,
    pointer: &str,
    view: &ViewIrV2,
    catalog: &EffectiveCatalog,
    laws: &[&RulePayloadV3],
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
            (site, &at),
            (view, catalog, laws),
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
                (site, &format!("{pointer}/groupBy/{index}")),
                (view, catalog, laws),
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
    (site, at): (&mut Site<'_>, &str),
    (view, catalog, laws): (&'a ViewIrV2, &EffectiveCatalog, &[&RulePayloadV3]),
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
        !keys
            .get_or_init(|| Labels::new(view, laws))
            .includes_or_equiv(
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
    let labels = keys.get_or_init(|| Labels::new(view, laws));
    let full = path.prefixed(measure.hops);
    let key = ViewPath {
        hops: full.links,
        property: full.property,
    };
    if !labels.covers_currency(column, &key) {
        site.push(metric::CURRENCY_SOURCE_MISMATCH, at, format!("{}: display the currency of {owner}.{id} and group by it when aggregating, or use one fixed currency", view.view_id));
    }
}

#[cfg(test)]
#[test]
fn linked_fixed_currency_and_path_equality_cover_currency_source() {
    use serde_json::json;

    let inv_path = ViewPath {
        hops: vec![LinkId("folder".to_owned())],
        property: PropertyId("currency".to_owned()),
    };
    let own_path = ViewPath {
        hops: Vec::new(),
        property: PropertyId("currency".to_owned()),
    };
    let eq_law: RulePayloadV3 = serde_json::from_value(json!({
        "ruleId": "demo.row.same_ccy",
        "ruleVersion": "3",
        "params": {},
        "output": {"kind": "bool"},
        "slice": [{"name": "self", "objectType": "demo.Row", "key": "triggerObject"}],
        "program": {
            "params": [],
            "body": {
                "lets": [
                    {"id": 0, "ty": {"kind": "currency"}, "op": {"kind": "read", "path": {"alias": "self", "property": "currency"}}},
                    {"id": 1, "ty": {"kind": "currency"}, "op": {"kind": "read", "path": {"alias": "self", "hops": ["folder"], "property": "currency"}}},
                    {"id": 2, "ty": {"kind": "bool"}, "op": {"kind": "bin", "fun": "eq", "lhs": 0, "rhs": 1}}
                ],
                "result": 2
            }
        }
    }))
    .unwrap();
    let fixed_filter: RulePayloadV3 = serde_json::from_value(json!({
        "ruleId": "demo.totals.where",
        "ruleVersion": "3",
        "params": {},
        "output": {"kind": "bool"},
        "slice": [{"name": "row", "objectType": "demo.Row", "key": "triggerObject"}],
        "program": {
            "params": [],
            "body": {
                "lets": [
                    {"id": 0, "ty": {"kind": "currency"}, "op": {"kind": "read", "path": {"alias": "row", "hops": ["folder"], "property": "currency"}}},
                    {"id": 1, "ty": {"kind": "currency"}, "op": {"kind": "const", "value": {"kind": "text", "value": "USD"}}},
                    {"id": 2, "ty": {"kind": "bool"}, "op": {"kind": "bin", "fun": "eq", "lhs": 0, "rhs": 1}}
                ],
                "result": 2
            }
        }
    }))
    .unwrap();

    let approval_law: RulePayloadV3 = serde_json::from_value(json!({
        "ruleId": "demo.row.approval_ccy",
        "ruleVersion": "3",
        "onUnknown": "require_approval",
        "params": {},
        "output": {"kind": "bool"},
        "slice": [{"name": "self", "objectType": "demo.Row", "key": "triggerObject"}],
        "program": {
            "params": [],
            "body": {
                "lets": [
                    {"id": 0, "ty": {"kind": "currency"}, "op": {"kind": "read", "path": {"alias": "self", "property": "currency"}}},
                    {"id": 1, "ty": {"kind": "currency"}, "op": {"kind": "read", "path": {"alias": "self", "hops": ["folder"], "property": "currency"}}},
                    {"id": 2, "ty": {"kind": "bool"}, "op": {"kind": "bin", "fun": "eq", "lhs": 0, "rhs": 1}}
                ],
                "result": 2
            }
        }
    }))
    .unwrap();
    let two_hop_law: RulePayloadV3 = serde_json::from_value(json!({
        "ruleId": "demo.row.two_hop_ccy",
        "ruleVersion": "3",
        "params": {},
        "output": {"kind": "bool"},
        "slice": [{"name": "self", "objectType": "demo.Row", "key": "triggerObject"}],
        "program": {
            "params": [],
            "body": {
                "lets": [
                    {"id": 0, "ty": {"kind": "currency"}, "op": {"kind": "read", "path": {"alias": "self", "property": "currency"}}},
                    {"id": 1, "ty": {"kind": "currency"}, "op": {"kind": "read", "path": {"alias": "self", "hops": ["folder", "holder"], "property": "currency"}}},
                    {"id": 2, "ty": {"kind": "bool"}, "op": {"kind": "bin", "fun": "eq", "lhs": 0, "rhs": 1}}
                ],
                "result": 2
            }
        }
    }))
    .unwrap();
    let two_hop_path = ViewPath {
        hops: vec![LinkId("folder".to_owned()), LinkId("holder".to_owned())],
        property: PropertyId("currency".to_owned()),
    };

    norn_testkit::finite::check_property([0_u8, 1, 2, 3, 4], |case| {
        let mut view: ViewIrV2 = serde_json::from_value(json!({
            "viewId": "demo.totals",
            "from": "demo.Row",
            "groupBy": if case >= 2 { json!(["currency"]) } else { json!([]) },
            "select": [
                {"name": "currency", "ty": {"kind": "currency"}, "value": {"kind": "field", "path": {"hops": [], "property": "currency"}}},
                {"name": "total", "ty": {"kind": "int", "lo": 0, "hi": 1000}, "value": {"kind": "aggregate", "fun": "sum", "path": {"hops": [], "property": "amount"}}}
            ],
            "defaultLimit": 50,
            "maxLimit": 100
        }))
        .unwrap();
        if case == 1 {
            view.filter = Some(fixed_filter.clone());
        }
        let laws: Vec<&RulePayloadV3> = match case {
            2 => vec![&eq_law],
            3 => vec![&approval_law],
            4 => vec![&two_hop_law],
            _ => Vec::new(),
        };
        let labels = Labels::new(&view, &laws);
        match case {
            0 | 3 => assert!(!labels.covers_currency(Some("total"), &inv_path)),
            1 => assert!(labels.covers_currency(Some("total"), &inv_path)),
            2 => {
                assert!(labels.covers_currency(Some("total"), &inv_path));
                assert!(labels.covers_currency(Some("total"), &own_path));
            }
            _ => assert!(!labels.covers_currency(Some("total"), &two_hop_path)),
        }
    });

    let folder_env: norn_ir::ArtifactEnvelope = serde_json::from_value(json!({
        "irVersion": "0.1",
        "artifactId": "demo.Folder.entity",
        "kind": "entity",
        "namespace": "demo",
        "name": "Folder",
        "version": "1.0.0",
        "lifecycle": "draft",
        "scope": {},
        "dependencies": [],
        "provenance": {"source": "authoring_sdk"},
        "payload": {
            "entityVersion": "2.0",
            "objectType": {
                "name": "demo.Folder",
                "properties": [
                    {"id": "currency", "type": {"kind": "enum", "values": [{"value": "USD"}, {"value": "EUR"}]}},
                    {"id": "amount", "type": {"kind": "decimal", "scale": 2, "currencySource": {"links": [], "property": "currency"}}}
                ]
            }
        }
    }))
    .unwrap();
    let row_env: norn_ir::ArtifactEnvelope = serde_json::from_value(json!({
        "irVersion": "0.1",
        "artifactId": "demo.Row.entity",
        "kind": "entity",
        "namespace": "demo",
        "name": "Row",
        "version": "1.0.0",
        "lifecycle": "draft",
        "scope": {},
        "dependencies": [],
        "provenance": {"source": "authoring_sdk"},
        "payload": {
            "entityVersion": "2.0",
            "objectType": {
                "name": "demo.Row",
                "properties": [
                    {"id": "currency", "type": {"kind": "enum", "values": [{"value": "USD"}, {"value": "EUR"}]}}
                ],
                "links": [
                    {"id": "folder", "target": "demo.Folder", "cardinality": {"to": "one", "from": "many", "required": true}}
                ]
            }
        }
    }))
    .unwrap();
    let artifacts = [folder_env, row_env];
    let scoped =
        crate::entity_scopes::ScopedView::of(&artifacts[1], &artifacts, &[], &BTreeSet::new());
    let catalog = scoped.catalog();
    let root_filter: RulePayloadV3 = serde_json::from_value(json!({
        "ruleId": "demo.root_usd.where",
        "ruleVersion": "3",
        "params": {},
        "output": {"kind": "bool"},
        "slice": [{"name": "row", "objectType": "demo.Row", "key": "triggerObject"}],
        "program": {
            "params": [],
            "body": {
                "lets": [
                    {"id": 0, "ty": {"kind": "currency"}, "op": {"kind": "read", "path": {"alias": "row", "property": "currency"}}},
                    {"id": 1, "ty": {"kind": "currency"}, "op": {"kind": "const", "value": {"kind": "text", "value": "USD"}}},
                    {"id": 2, "ty": {"kind": "bool"}, "op": {"kind": "bin", "fun": "eq", "lhs": 0, "rhs": 1}}
                ],
                "result": 2
            }
        }
    }))
    .unwrap();
    let linked_amount = ViewPath {
        hops: vec![LinkId("folder".to_owned())],
        property: PropertyId("amount".to_owned()),
    };
    norn_testkit::finite::check_property([false, true], |uses_linked_filter| {
        let view: ViewIrV2 = serde_json::from_value(json!({
            "viewId": "demo.linked_measure",
            "from": "demo.Row",
            "filter": if uses_linked_filter { json!(fixed_filter) } else { json!(root_filter) },
            "select": [
                {"name": "amt", "ty": {"kind": "decimal", "scale": 2, "lo": "0.00", "hi": "100.00"}, "value": {"kind": "field", "path": {"hops": ["folder"], "property": "amount"}}}
            ],
            "defaultLimit": 50,
            "maxLimit": 100
        }))
        .unwrap();
        assert_eq!(
            measures_in(catalog, &view, &linked_amount, "USD"),
            uses_linked_filter
        );
    });
}
