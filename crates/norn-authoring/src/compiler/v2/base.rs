use std::collections::{BTreeMap, BTreeSet};

use norn_ir::v2::core::RulePayloadV3;
use norn_ir::v2::ty::{CoreType, DecimalTy, IntRange};
use norn_ir::{
    ConsumptionMode, DecimalLiteral, InterfaceName, Invariant, LinkCardinality, MarkingId,
    ObjectTypeName, PropertyId, PropertyType, PropertyTypeDef, Rounding,
};
use serde::Serialize;
use serde_json::Value;

use super::envelope::EXTENSION_KEY;
use super::model::{
    InheritedMembers, LifecycleDecl, LinkDecl, NamingSeriesDecl, ObjectDecl, OwnedRowsDecl,
    PropertyContract, PropertyDecl, ThroughDecl,
};

#[cfg(test)]
mod measure_tests;

const DEFAULT_INT_LO: i64 = -9_007_199_254_740_991;
const DEFAULT_INT_HI: i64 = 9_007_199_254_740_991;
const MAX_REF_DEPTH: usize = 16;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BaseObjectSchema {
    pub name: ObjectTypeName,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub concept_id: Option<norn_ir::ConceptId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extends: Option<ObjectTypeName>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub implements: Vec<InterfaceName>,
    #[serde(default)]
    pub consumption: ConsumptionMode,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub immutable: bool,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub properties: BTreeMap<String, PropertyDecl>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub through: BTreeMap<String, ThroughDecl>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub links: BTreeMap<String, LinkDecl>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub markings: Vec<MarkingId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lifecycle: Option<LifecycleDecl>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unique: Vec<Vec<PropertyId>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub naming_series: Option<NamingSeriesDecl>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub owned_rows: BTreeMap<String, OwnedRowsDecl>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub invariants: Vec<RulePayloadV3>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub derived_aggregates: Vec<norn_ir::v2::DerivedAggregate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reversal: Option<norn_ir::v2::ReversalSpec>,
}

impl BaseObjectSchema {
    pub(super) fn to_object_decl(&self) -> ObjectDecl {
        ObjectDecl {
            name: self.name.clone(),
            concept_id: self.concept_id.clone(),
            implements: self.implements.clone(),
            consumption: self.consumption,
            immutable: self.immutable,
            properties: self.properties.clone(),
            through: self.through.clone(),
            links: self.links.clone(),
            lifecycle: self.lifecycle.clone(),
            markings: self.markings.clone(),
            extends: self.extends.clone(),
            presentation: None,
            catalog: BTreeMap::new(),
            unique: self.unique.clone(),
            invariants: self.invariants.clone(),
            version: "0.1.0".to_owned(),
            scope: Vec::new(),
            naming_series: self.naming_series.clone(),
            owned_rows: self.owned_rows.clone(),
            distinct_from: Vec::new(),
            derived_aggregates: self.derived_aggregates.clone(),
            reversal: self.reversal.clone(),
            inherited: InheritedMembers::default(),
        }
    }
}

#[must_use]
pub fn base_objects_from_envelopes(
    envelopes: &[Value],
) -> BTreeMap<ObjectTypeName, BaseObjectSchema> {
    let catalog = collect_property_types(envelopes);
    let mut raw: BTreeMap<ObjectTypeName, BaseObjectSchema> = BTreeMap::new();
    for envelope in envelopes {
        if envelope.get("kind").and_then(Value::as_str) != Some("entity") {
            continue;
        }
        let Some(payload) = envelope.get("payload") else {
            continue;
        };
        if let Some(schema) = parse_base_object(payload, &catalog) {
            raw.insert(schema.name.clone(), schema);
        }
    }
    let parent_chains: Vec<(ObjectTypeName, String, String)> = raw
        .values()
        .filter_map(|s| s.reversal.as_ref().and_then(|r| r.chain.as_ref()))
        .map(|c| {
            (
                c.parent.clone(),
                c.latest_link.as_str().to_owned(),
                c.revision_property.as_str().to_owned(),
            )
        })
        .collect();
    for (parent, latest_link, rev_prop) in parent_chains {
        if let Some(schema) = raw.get_mut(&parent) {
            if let Some(link) = schema.links.get_mut(&latest_link) {
                link.sealed_kernel = true;
            }
            if let Some(prop) = schema.properties.get_mut(&rev_prop) {
                prop.sealed_kernel = true;
            }
        }
    }
    resolve_inheritance(&raw)
}

enum CatalogEntry {
    Unique(Value),
    Ambiguous,
}

struct ResolvedContract<'a> {
    contract: PropertyContract,
    markings: Vec<MarkingId>,
    terminal: &'a Value,
    constraints: Option<Value>,
}

fn collect_property_types(envelopes: &[Value]) -> BTreeMap<String, CatalogEntry> {
    let mut catalog = BTreeMap::new();
    for envelope in envelopes {
        if envelope.get("kind").and_then(Value::as_str) != Some("entity") {
            continue;
        }
        let Some(items) = envelope
            .pointer("/payload/propertyTypes")
            .and_then(Value::as_array)
        else {
            continue;
        };
        for item in items {
            let Some(name) = item.get("name").and_then(Value::as_str) else {
                continue;
            };
            catalog
                .entry(name.to_owned())
                .and_modify(|slot| *slot = CatalogEntry::Ambiguous)
                .or_insert_with(|| CatalogEntry::Unique(item.clone()));
        }
    }
    catalog
}

fn parse_base_object(
    payload: &Value,
    catalog: &BTreeMap<String, CatalogEntry>,
) -> Option<BaseObjectSchema> {
    let obj = payload.get("objectType")?;
    let concept_id = obj
        .get("conceptId")
        .map(|v| serde_json::from_value(v.clone()))
        .transpose()
        .ok()?;
    let invariants = obj
        .get("invariants")
        .map(|value| serde_json::from_value::<Vec<Invariant>>(value.clone()))
        .transpose()
        .ok()?
        .unwrap_or_default()
        .into_iter()
        .map(|invariant| invariant.rule)
        .collect();
    let ext = payload
        .get("extensions")
        .and_then(|ext| ext.get(EXTENSION_KEY));
    let derived_aggregates: Vec<norn_ir::v2::DerivedAggregate> =
        match ext.and_then(|e| e.get("derivedAggregates")) {
            None | Some(Value::Null) => Vec::new(),
            Some(v) => serde_json::from_value(v.clone()).ok()?,
        };
    let reversal: Option<norn_ir::v2::ReversalSpec> = match ext.and_then(|e| e.get("reversal")) {
        None | Some(Value::Null) => None,
        Some(v) => Some(serde_json::from_value(v.clone()).ok()?),
    };
    let v2_obj = ext.and_then(|ext| ext.get("object"));
    if let Some(v2) = v2_obj {
        if v2.get("invariants").is_some() {
            return None;
        }
        let mut schema = parse_v2_extension_object(v2, invariants, catalog)?;
        schema.concept_id = concept_id;
        if obj.get("immutable").and_then(Value::as_bool) == Some(true) {
            schema.immutable = true;
        }
        if let Some(canonical_lc) = parse_entity_lifecycle(obj.get("lifecycles")) {
            match &mut schema.lifecycle {
                Some(lc) => {
                    super::lifecycle::merge_inherited_immutable(lc, &canonical_lc);
                    super::lifecycle::merge_inherited_endings(lc, &canonical_lc);
                }
                None if v2.get("lifecycle").is_none_or(Value::is_null) => {
                    schema.lifecycle = Some(canonical_lc);
                }
                None => {}
            }
        }
        for property in obj
            .get("properties")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            if let Some(id) = property.get("id").and_then(Value::as_str)
                && let Some(field) = schema.properties.get_mut(id)
            {
                let resolved = resolve_property_contract(
                    property.get("type")?,
                    property.get("constraints"),
                    catalog,
                )?;
                if let Some(v2_named) = &field.contract.named
                    && resolved.contract.named.as_ref() != Some(v2_named)
                {
                    return None;
                }
                if resolved.contract.currency_source.is_some() && !is_decimal_core(&field.ty) {
                    return None;
                }
                let prev_non_blank = field.contract.non_blank;
                field.contract = resolved.contract;
                field.contract.non_blank |= prev_non_blank;
                extend_markings(&mut field.markings, resolved.markings);
                if property
                    .get("immutableAfterCreate")
                    .and_then(Value::as_bool)
                    == Some(true)
                {
                    field.create_only = true;
                }
            }
        }
        mark_sealed_members(&mut schema, &derived_aggregates, reversal.as_ref());
        schema.derived_aggregates = derived_aggregates;
        schema.reversal = reversal;
        return Some(schema);
    }
    let name = ObjectTypeName(obj.get("name")?.as_str()?.to_owned());
    let extends = obj
        .get("extends")
        .and_then(Value::as_str)
        .map(|s| ObjectTypeName(s.to_owned()));
    let implements = string_list(obj.get("implements"))
        .into_iter()
        .map(InterfaceName)
        .collect();
    let consumption = obj
        .get("consumption")
        .and_then(|v| serde_json::from_value::<ConsumptionMode>(v.clone()).ok())
        .unwrap_or_default();
    let immutable = obj
        .get("immutable")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let markings = string_list(obj.get("markings"))
        .into_iter()
        .map(MarkingId)
        .collect();
    let properties = parse_entity_properties(obj.get("properties"), catalog)?;
    let links = parse_entity_links(obj.get("links"));
    let lifecycle = parse_entity_lifecycle(obj.get("lifecycles"));
    let unique = parse_entity_unique(obj.get("identity"));
    let mut schema = BaseObjectSchema {
        concept_id,
        name,
        extends,
        implements,
        consumption,
        immutable,
        properties,
        through: BTreeMap::new(),
        links,
        markings,
        lifecycle,
        unique,
        naming_series: None,
        owned_rows: BTreeMap::new(),
        invariants,
        derived_aggregates: Vec::new(),
        reversal: None,
    };
    mark_sealed_members(&mut schema, &derived_aggregates, reversal.as_ref());
    schema.derived_aggregates = derived_aggregates;
    schema.reversal = reversal;
    Some(schema)
}

fn mark_sealed_members(
    schema: &mut BaseObjectSchema,
    derived_aggregates: &[norn_ir::v2::DerivedAggregate],
    reversal: Option<&norn_ir::v2::ReversalSpec>,
) {
    for agg in derived_aggregates {
        if let Some(prop) = schema.properties.get_mut(agg.property.as_str()) {
            prop.sealed_kernel = true;
        }
    }
    if let Some(spec) = reversal {
        for prop_id in [
            spec.reversed_property.as_str(),
            spec.is_reversal_property.as_str(),
        ] {
            if let Some(prop) = schema.properties.get_mut(prop_id) {
                prop.sealed_kernel = true;
            }
        }
        if let Some(link) = schema.links.get_mut(spec.link.as_str()) {
            link.sealed_kernel = true;
        }
        if let Some(chain) = &spec.chain
            && let Some(link) = schema.links.get_mut(chain.previous_link.as_str())
        {
            link.sealed_kernel = true;
        }
    }
}

fn parse_v2_extension_object(
    v2: &Value,
    invariants: Vec<RulePayloadV3>,
    catalog: &BTreeMap<String, CatalogEntry>,
) -> Option<BaseObjectSchema> {
    let name = ObjectTypeName(v2.get("name")?.as_str()?.to_owned());
    let extends = v2
        .get("extends")
        .and_then(Value::as_str)
        .map(|s| ObjectTypeName(s.to_owned()));
    let implements = string_list(v2.get("implements"))
        .into_iter()
        .map(InterfaceName)
        .collect();
    let consumption = v2
        .get("consumption")
        .and_then(|v| serde_json::from_value::<ConsumptionMode>(v.clone()).ok())
        .unwrap_or_default();
    let immutable = v2
        .get("immutable")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let markings = string_list(v2.get("markings"))
        .into_iter()
        .map(MarkingId)
        .collect();
    let properties = parse_v2_properties(v2, catalog)?;
    let through = match v2.get("through") {
        Some(raw) => serde_json::from_value::<BTreeMap<String, ThroughDecl>>(raw.clone()).ok()?,
        None => BTreeMap::new(),
    };
    let mut links = BTreeMap::new();
    if let Some(map) = v2.get("links").and_then(Value::as_object) {
        for (id, link) in map {
            let Some(target) = link.get("target").and_then(Value::as_str) else {
                continue;
            };
            let Some(cardinality) = link
                .get("cardinality")
                .and_then(|c| serde_json::from_value::<LinkCardinality>(c.clone()).ok())
            else {
                continue;
            };
            links.insert(
                id.clone(),
                LinkDecl {
                    target: ObjectTypeName(target.to_owned()),
                    cardinality,
                    sealed_kernel: false,
                },
            );
        }
    }
    let lifecycle = v2.get("lifecycle").and_then(|lc| {
        let initial = lc.get("initial")?.as_str()?.to_owned();
        let states = string_list(lc.get("states"));
        if states.is_empty() {
            return None;
        }
        let allowed: BTreeSet<&str> = states.iter().map(String::as_str).collect();
        if !BTreeSet::contains(&allowed, initial.as_str()) {
            return None;
        }
        let immutable = string_list(lc.get("immutable"));
        if immutable
            .iter()
            .any(|state| !BTreeSet::contains(&allowed, state.as_str()))
        {
            return None;
        }
        let endings = super::lifecycle::parse_json_endings(lc.get("endings"), Some(&allowed))?;
        Some(LifecycleDecl {
            states,
            initial,
            immutable,
            endings,
        })
    });
    let unique = v2
        .get("unique")
        .and_then(Value::as_array)
        .map_or_default(|keys| {
            keys.iter()
                .map(|key| string_list(Some(key)).into_iter().map(PropertyId).collect())
                .filter(|key: &Vec<PropertyId>| !key.is_empty())
                .collect()
        });
    let naming_series = v2
        .get("namingSeries")
        .and_then(|v| serde_json::from_value::<NamingSeriesDecl>(v.clone()).ok());
    let owned_rows = v2
        .get("ownedRows")
        .and_then(|v| serde_json::from_value::<BTreeMap<String, OwnedRowsDecl>>(v.clone()).ok())
        .unwrap_or_default();
    Some(BaseObjectSchema {
        concept_id: None,
        name,
        extends,
        implements,
        consumption,
        immutable,
        properties,
        through,
        links,
        markings,
        lifecycle,
        unique,
        naming_series,
        owned_rows,
        invariants,
        derived_aggregates: Vec::new(),
        reversal: None,
    })
}

fn parse_v2_properties(
    v2: &Value,
    catalog: &BTreeMap<String, CatalogEntry>,
) -> Option<BTreeMap<String, PropertyDecl>> {
    let mut properties = BTreeMap::new();
    let Some(map) = v2.get("properties").and_then(Value::as_object) else {
        return Some(properties);
    };
    for (id, prop) in map {
        let Some(ty) = prop
            .get("type")
            .and_then(|t| serde_json::from_value::<CoreType>(t.clone()).ok())
        else {
            continue;
        };
        let mut markings: Vec<MarkingId> = string_list(prop.get("markings"))
            .into_iter()
            .map(MarkingId)
            .collect();
        let mut contract = if let Some(named_val) = prop.get("named") {
            let reference = serde_json::json!({"kind":"ref","name":named_val.as_str()?});
            let resolved = resolve_property_contract(&reference, None, catalog)?;
            if resolved.contract.currency_source.is_some() && !is_decimal_core(&ty) {
                return None;
            }
            extend_markings(&mut markings, resolved.markings);
            resolved.contract
        } else {
            PropertyContract::default()
        };
        let snapshot = match prop.get("snapshot") {
            Some(raw) => Some(serde_json::from_value(raw.clone()).ok()?),
            None => None,
        };
        if prop.get("nonBlank").and_then(Value::as_bool) == Some(true) {
            contract.non_blank = true;
        }
        properties.insert(
            id.clone(),
            PropertyDecl {
                contract,
                ty,
                markings,
                prose: prop.get("prose").and_then(Value::as_bool).unwrap_or(false),
                sealed_kernel: false,
                create_only: prop
                    .get("createOnly")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                snapshot,
            },
        );
    }
    Some(properties)
}

fn parse_entity_properties(
    raw: Option<&Value>,
    catalog: &BTreeMap<String, CatalogEntry>,
) -> Option<BTreeMap<String, PropertyDecl>> {
    let mut out = BTreeMap::new();
    let Some(items) = raw.and_then(Value::as_array) else {
        return Some(out);
    };
    for prop in items {
        let Some(id) = prop.get("id").and_then(Value::as_str) else {
            continue;
        };
        let Some(ty_val) = prop.get("type") else {
            continue;
        };
        let resolved = resolve_property_contract(ty_val, prop.get("constraints"), catalog)?;
        let mut markings: Vec<MarkingId> = string_list(prop.get("markings"))
            .into_iter()
            .map(MarkingId)
            .collect();
        extend_markings(&mut markings, resolved.markings);
        let ty = entity_type_to_core(resolved.terminal, resolved.constraints.as_ref());
        out.insert(
            id.to_owned(),
            PropertyDecl {
                contract: resolved.contract,
                ty,
                markings,
                prose: false,
                sealed_kernel: false,
                create_only: prop
                    .get("immutableAfterCreate")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                snapshot: None,
            },
        );
    }
    Some(out)
}

fn resolve_property_contract<'a>(
    mut terminal: &'a Value,
    constraints: Option<&Value>,
    catalog: &'a BTreeMap<String, CatalogEntry>,
) -> Option<ResolvedContract<'a>> {
    let mut contract = PropertyContract::default();
    let mut markings = Vec::new();
    let mut visited = BTreeSet::new();
    let mut has_unit_source = false;
    let mut constraints = constraints.cloned();
    let mut non_blank = constraints_has_non_blank(constraints.as_ref());
    let mut current = serde_json::from_value::<PropertyType>(terminal.clone()).ok()?;
    loop {
        if !current.additivity().is_undeclared() {
            if !contract.additivity.is_undeclared() {
                return None;
            }
            contract.additivity.clone_from(current.additivity());
        }
        if let PropertyType::Ref { unit_source, .. } | PropertyType::Decimal { unit_source, .. } =
            &current
            && !unit_source.is_empty()
        {
            if has_unit_source {
                return None;
            }
            has_unit_source = true;
        }
        let PropertyType::Ref { name, .. } = &current else {
            if let PropertyType::Decimal {
                scale,
                unit,
                currency_source,
                per_unit,
                ..
            } = current
            {
                if scale.0 > u64::from(super::types::MAX_DECIMAL_SCALE)
                    || (has_unit_source
                        && (unit.is_some() || currency_source.is_some() || per_unit.is_some()))
                    || (currency_source.is_some() && unit.is_some())
                {
                    return None;
                }
                contract.currency_source = currency_source;
            } else {
                if has_unit_source
                    || (!contract.additivity.is_undeclared()
                        && !matches!(current, PropertyType::Integer { .. }))
                {
                    return None;
                }
                if matches!(current, PropertyType::Text { .. }) {
                    contract.non_blank = non_blank;
                }
            }
            break;
        };
        if visited.len() >= MAX_REF_DEPTH || !visited.insert(name.clone()) {
            return None;
        }
        contract.named.get_or_insert_with(|| name.clone());
        let Some(entry) = catalog.get(name.as_str()) else {
            break;
        };
        let CatalogEntry::Unique(entry) = entry else {
            return None;
        };
        let definition = serde_json::from_value::<PropertyTypeDef>(entry.clone()).ok()?;
        extend_markings(&mut markings, definition.markings);
        non_blank |= constraints_has_non_blank(entry.get("constraints"));
        constraints = merge_constraints(entry.get("constraints"), constraints.as_ref());
        terminal = entry.get("type")?;
        current = definition.property_type;
    }
    Some(ResolvedContract {
        contract,
        markings,
        terminal,
        constraints,
    })
}

fn constraints_has_non_blank(constraints: Option<&Value>) -> bool {
    constraints
        .and_then(|c| c.get("pattern"))
        .and_then(Value::as_str)
        == Some(super::types::NON_BLANK_TEXT_PATTERN)
}

fn is_decimal_core(ty: &CoreType) -> bool {
    match ty {
        CoreType::Decimal(_) => true,
        CoreType::Option { inner } => matches!(inner.as_ref(), CoreType::Decimal(_)),
        CoreType::Bool
        | CoreType::Int(_)
        | CoreType::Quantity(_)
        | CoreType::Currency
        | CoreType::Text { .. }
        | CoreType::Enum { .. }
        | CoreType::Instant
        | CoreType::Date
        | CoreType::Duration
        | CoreType::List { .. }
        | CoreType::Record { .. }
        | CoreType::JsonExt => false,
    }
}

fn extend_markings(markings: &mut Vec<MarkingId>, incoming: impl IntoIterator<Item = MarkingId>) {
    let mut seen: BTreeSet<MarkingId> = markings.iter().cloned().collect();
    for marking in incoming {
        if seen.insert(marking.clone()) {
            markings.push(marking);
        }
    }
}

fn entity_type_to_core(ty: &Value, constraints: Option<&Value>) -> CoreType {
    let nullable = constraints
        .and_then(|c| c.get("nullable"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let inner = match ty.get("kind").and_then(Value::as_str) {
        None => CoreType::JsonExt,
        Some(kind) => match kind {
            "boolean" => CoreType::Bool,
            "integer" => {
                let lo = parse_bound_i64(constraints, "min").unwrap_or(DEFAULT_INT_LO);
                let hi = parse_bound_i64(constraints, "max").unwrap_or(DEFAULT_INT_HI);
                CoreType::Int(IntRange {
                    lo: lo.min(hi),
                    hi: hi.max(lo),
                })
            }
            "decimal" => parse_decimal_core(ty, constraints),
            "text" => {
                let limits = norn_ir::ResourceLimitProfile::norn_limits_v1().value_limits();
                let explicit = constraints
                    .and_then(|c| c.get("maxLength"))
                    .and_then(Value::as_u64)
                    .filter(|n| *n > 0);
                let max_bytes =
                    u32::try_from(limits.effective_string_max_bytes(explicit)).unwrap_or(u32::MAX);
                CoreType::Text { max_bytes }
            }
            "enum" => {
                let values: BTreeSet<String> = ty
                    .get("values")
                    .and_then(Value::as_array)
                    .map_or_default(|entries| {
                        entries
                            .iter()
                            .filter_map(|e| {
                                e.get("value").and_then(Value::as_str).map(str::to_owned)
                            })
                            .collect()
                    });
                if values.is_empty() {
                    CoreType::JsonExt
                } else {
                    CoreType::Enum { values }
                }
            }
            "date" => CoreType::Date,
            "timestamp" => CoreType::Instant,
            "duration" => CoreType::Duration,
            _ => CoreType::JsonExt,
        },
    };
    if nullable && !matches!(inner, CoreType::Option { .. }) {
        CoreType::Option {
            inner: Box::new(inner),
        }
    } else {
        inner
    }
}

fn parse_decimal_core(ty: &Value, constraints: Option<&Value>) -> CoreType {
    let scale = ty
        .get("scale")
        .and_then(Value::as_u64)
        .and_then(|n| u8::try_from(n).ok())
        .unwrap_or(0);
    let mut default_bound = "999999999999999".to_owned();
    if scale > 0 {
        default_bound.push('.');
        default_bound.push_str(&"9".repeat(usize::from(scale)));
    }
    let lo = constraints
        .and_then(|c| c.get("min"))
        .and_then(Value::as_str)
        .map_or_else(|| format!("-{default_bound}"), str::to_owned);
    let hi = constraints
        .and_then(|c| c.get("max"))
        .and_then(Value::as_str)
        .map_or(default_bound, str::to_owned);
    let rounding = ty
        .get("rounding")
        .and_then(|v| serde_json::from_value::<Rounding>(v.clone()).ok());
    let amount = DecimalTy {
        scale,
        lo: DecimalLiteral(lo),
        hi: DecimalLiteral(hi),
        rounding,
    };
    if let Some(unit) = ty
        .get("unit")
        .and_then(|u| serde_json::from_value(u.clone()).ok())
    {
        CoreType::Quantity(Box::new(norn_ir::v2::ty::QuantityTy { amount, unit }))
    } else {
        CoreType::Decimal(Box::new(amount))
    }
}

fn parse_bound_i64(constraints: Option<&Value>, key: &str) -> Option<i64> {
    let val = constraints?.get(key)?;
    val.as_i64()
        .or_else(|| val.as_str().and_then(|s| s.parse::<i64>().ok()))
}

fn parse_entity_links(raw: Option<&Value>) -> BTreeMap<String, LinkDecl> {
    let mut out = BTreeMap::new();
    let Some(items) = raw.and_then(Value::as_array) else {
        return out;
    };
    for item in items {
        let Some(id) = item.get("id").and_then(Value::as_str) else {
            continue;
        };
        let Some(target) = item.get("target").and_then(Value::as_str) else {
            continue;
        };
        let Some(cardinality) = item
            .get("cardinality")
            .and_then(|c| serde_json::from_value::<LinkCardinality>(c.clone()).ok())
        else {
            continue;
        };
        out.insert(
            id.to_owned(),
            LinkDecl {
                target: ObjectTypeName(target.to_owned()),
                cardinality,
                sealed_kernel: false,
            },
        );
    }
    out
}

fn parse_entity_lifecycle(raw: Option<&Value>) -> Option<LifecycleDecl> {
    let lc = raw?
        .as_array()?
        .iter()
        .find(|entry| entry.get("property").and_then(Value::as_str) == Some("status"))?;
    let initial = lc
        .get("initial")
        .and_then(Value::as_array)
        .and_then(|items| items.first())
        .and_then(Value::as_str)?
        .to_owned();
    let mut states = BTreeSet::from([initial.clone()]);
    for state in string_list(lc.get("terminal")) {
        states.insert(state);
    }
    if let Some(transitions) = lc.get("transitions").and_then(Value::as_array) {
        for tr in transitions {
            for from in string_list(tr.get("from")) {
                states.insert(from);
            }
            if let Some(to) = tr.get("to").and_then(Value::as_str) {
                states.insert(to.to_owned());
            }
        }
    }
    let immutable = string_list(lc.get("immutable"));
    for state in &immutable {
        states.insert(state.clone());
    }
    let endings = super::lifecycle::parse_json_endings(lc.get("endings"), None)?;
    for entry in &endings {
        states.insert(entry.state.clone());
    }
    Some(LifecycleDecl {
        states: states.into_iter().collect(),
        initial,
        immutable,
        endings,
    })
}

fn parse_entity_unique(raw: Option<&Value>) -> Vec<Vec<PropertyId>> {
    raw.and_then(Value::as_array).map_or_default(|keys| {
        keys.iter()
            .filter(|key| key.get("namingSeries").is_none())
            .map(|key| {
                string_list(key.get("properties"))
                    .into_iter()
                    .map(PropertyId)
                    .collect()
            })
            .filter(|key: &Vec<PropertyId>| !key.is_empty())
            .collect()
    })
}

fn string_list(raw: Option<&Value>) -> Vec<String> {
    raw.and_then(Value::as_array).map_or_default(|items| {
        items
            .iter()
            .filter_map(|item| item.as_str().map(str::to_owned))
            .collect()
    })
}

#[test]
fn reloaded_subtype_keeps_the_named_parent_and_its_local_bound() -> Result<(), &'static str> {
    use serde_json::json;
    let base = base_objects_from_envelopes(&[
        json!({"kind":"entity","payload":{"propertyTypes":[
            {"name":"demo.code","type":{"kind":"text"}}
        ],"objectType":{"name":"demo.Parent","properties":[
            {"id":"code","type":{"kind":"ref","name":"demo.code"}}
        ]}}}),
        json!({"kind":"entity","payload":{
            "objectType":{"name":"demo.Child","extends":"demo.Parent","properties":[]},
            "extensions":{(EXTENSION_KEY):{"object":{"name":"demo.Child","extends":"demo.Parent",
                "properties":{"code":{"type":{"kind":"text","maxBytes":16}}}}}}
        }}),
        json!({"kind":"entity","payload":{"objectType":{"name":"demo.Leaf","extends":"demo.Child"}}}),
    ]);
    let code = base
        .get(&ObjectTypeName("demo.Leaf".to_owned()))
        .and_then(|object| object.properties.get("code"))
        .ok_or("lost inherited property")?;
    assert_eq!(
        code.contract
            .named
            .as_ref()
            .map(norn_ir::PropertyTypeName::as_str),
        Some("demo.code")
    );
    assert_eq!(code.ty, CoreType::Text { max_bytes: 16 });
    Ok(())
}

#[test]
fn reloaded_three_level_inheritance_preserves_non_blank() {
    use serde_json::json;
    let pattern = super::types::NON_BLANK_TEXT_PATTERN;
    norn_testkit::finite::check_property([false, true], |child_has_flag| {
        let child_prop = if child_has_flag {
            json!({"type":{"kind":"text","maxBytes":32},"nonBlank":true})
        } else {
            json!({"type":{"kind":"text","maxBytes":32}})
        };
        let base = base_objects_from_envelopes(&[
            json!({"kind":"entity","payload":{
                "objectType":{"name":"demo.Parent","properties":[
                    {"id":"code","type":{"kind":"text"},"constraints":{"pattern":pattern}}
                ]},
                "extensions":{(EXTENSION_KEY):{"object":{"name":"demo.Parent",
                    "properties":{"code":{"type":{"kind":"text","maxBytes":32},"nonBlank":true}}}}}
            }}),
            json!({"kind":"entity","payload":{
                "objectType":{"name":"demo.Child","extends":"demo.Parent","properties":[]},
                "extensions":{(EXTENSION_KEY):{"object":{"name":"demo.Child","extends":"demo.Parent",
                    "properties":{"code":child_prop}}}}
            }}),
        ]);
        let child = base
            .get(&ObjectTypeName("demo.Child".to_owned()))
            .and_then(|object| object.properties.get("code"))
            .expect("reloaded child code property");
        assert!(child.contract.non_blank);
    });
}

fn resolve_inheritance(
    raw: &BTreeMap<ObjectTypeName, BaseObjectSchema>,
) -> BTreeMap<ObjectTypeName, BaseObjectSchema> {
    let mut resolved = BTreeMap::new();
    for name in raw.keys() {
        let mut visited = BTreeSet::new();
        if let Some(merged) = resolve_one(name, raw, &mut visited) {
            resolved.insert(name.clone(), merged);
        }
    }
    resolved
}

fn resolve_one(
    name: &ObjectTypeName,
    raw: &BTreeMap<ObjectTypeName, BaseObjectSchema>,
    visited: &mut BTreeSet<ObjectTypeName>,
) -> Option<BaseObjectSchema> {
    if !visited.insert(name.clone()) {
        return None;
    }
    let mut schema = raw.get(name)?.clone();
    let Some(parent_name) = schema.extends.clone() else {
        return Some(schema);
    };
    let Some(parent) = resolve_one(&parent_name, raw, visited) else {
        return Some(schema);
    };
    for (id, prop) in parent.properties {
        if let Some(inherited) = schema.properties.get_mut(&id) {
            let contract = &mut inherited.contract;
            if contract.named.is_none() {
                contract.named = prop.contract.named;
            }
            if contract.currency_source.is_none() {
                if prop.contract.currency_source.is_some() && !is_decimal_core(&inherited.ty) {
                    return None;
                }
                contract.currency_source = prop.contract.currency_source;
            }
            if contract.additivity.is_undeclared() {
                contract.additivity = prop.contract.additivity;
            }
            if prop.contract.non_blank {
                contract.non_blank = true;
            }
            extend_markings(&mut inherited.markings, prop.markings);
            inherited.sealed_kernel |= prop.sealed_kernel;
            if prop.create_only {
                inherited.create_only = true;
            }
        } else {
            schema.properties.insert(id, prop);
        }
    }
    for (id, through) in parent.through {
        schema.through.entry(id).or_insert(through);
    }
    for (id, link) in parent.links {
        if let Some(existing) = schema.links.get_mut(&id) {
            existing.sealed_kernel |= link.sealed_kernel;
        } else {
            schema.links.insert(id, link);
        }
    }
    let mut seen_impl: BTreeSet<_> = schema.implements.iter().cloned().collect();
    for iface in parent.implements {
        if seen_impl.insert(iface.clone()) {
            schema.implements.push(iface);
        }
    }
    let mut seen_mark: BTreeSet<_> = schema.markings.iter().cloned().collect();
    for mark in parent.markings {
        if seen_mark.insert(mark.clone()) {
            schema.markings.push(mark);
        }
    }
    match (&mut schema.lifecycle, parent.lifecycle) {
        (None, Some(parent_lc)) => schema.lifecycle = Some(parent_lc),
        (Some(child_lc), Some(parent_lc)) => {
            super::lifecycle::merge_inherited_immutable(child_lc, &parent_lc);
            super::lifecycle::merge_inherited_endings(child_lc, &parent_lc);
        }
        (_, None) => {}
    }
    if parent.immutable {
        schema.immutable = true;
    }
    if consumption_rank(parent.consumption) > consumption_rank(schema.consumption) {
        schema.consumption = parent.consumption;
    }
    if !parent.unique.is_empty() {
        let mut seen_unique: BTreeSet<Vec<PropertyId>> = BTreeSet::new();
        let mut unique = Vec::new();
        for key in parent.unique.into_iter().chain(schema.unique) {
            if seen_unique.insert(key.clone()) {
                unique.push(key);
            }
        }
        schema.unique = unique;
    }
    if schema.naming_series.is_none() {
        schema.naming_series = parent.naming_series;
    }
    for (id, rows) in parent.owned_rows {
        schema.owned_rows.entry(id).or_insert(rows);
    }
    if !parent.invariants.is_empty() {
        let mut seen_inv: BTreeSet<String> = BTreeSet::new();
        let mut invariants = Vec::new();
        for rule in parent.invariants.into_iter().chain(schema.invariants) {
            let tail = rule
                .rule_id
                .rsplit_once('.')
                .map_or(rule.rule_id.as_str(), |(_, tail)| tail)
                .to_owned();
            if seen_inv.insert(tail) {
                invariants.push(rule);
            }
        }
        schema.invariants = invariants;
    }
    Some(schema)
}

fn merge_constraints(base: Option<&Value>, own: Option<&Value>) -> Option<Value> {
    match (
        base.and_then(Value::as_object),
        own.and_then(Value::as_object),
    ) {
        (Some(base_map), Some(own_map)) => {
            let mut merged = base_map.clone();
            for (key, value) in own_map {
                merged.insert(key.clone(), value.clone());
            }
            if base_map.get("nullable").and_then(Value::as_bool) == Some(true) {
                merged.insert("nullable".to_owned(), Value::Bool(true));
            }
            Some(Value::Object(merged))
        }
        (None, Some(_)) => own.cloned(),
        (Some(_), None) => base.cloned(),
        (None, None) => None,
    }
}

const fn consumption_rank(mode: ConsumptionMode) -> u8 {
    match mode {
        ConsumptionMode::Unrestricted => 0,
        ConsumptionMode::Affine => 1,
        ConsumptionMode::Linear => 2,
    }
}
