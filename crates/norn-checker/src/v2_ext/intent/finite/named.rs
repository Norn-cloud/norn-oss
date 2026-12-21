use std::collections::{BTreeMap, BTreeSet};

use norn_core::{Abs, Value as Cell};
use norn_ir::v2::ty::{CoreType, DecimalTy};
use norn_ir::{
    Decimal, ISO_4217, ObjectTypeName, PropertyAdditivity, PropertyConstraints, PropertyType,
    PropertyTypeName, Rounding, RuntimeValue,
};
use serde_json::{Map, Value, json};

use super::{
    EXT, Row, Shape, Subject, at, limited, matches_constraints, plain_text_within_stored_ceiling,
};
use crate::entity_artifacts::named::compatible;
use crate::entity_instance::{EffectiveKind, EffectiveObjectType, EffectiveProperty, PropertyKind};

#[cfg(test)]
mod inherited_tests;
#[cfg(test)]
mod witness_tests;

#[derive(Default)]
enum StoredSlot<'a> {
    #[default]
    Missing,
    Unique {
        owner: usize,
        field: &'a Value,
    },
    Duplicate,
}

struct AncestorTyped<'a> {
    ancestor: usize,
    object: &'a Value,
    prop: &'a Value,
}

#[derive(Default)]
struct AncestorProperty<'a> {
    stored: StoredSlot<'a>,
    typed: Vec<AncestorTyped<'a>>,
}

pub(super) fn enrich(subject: &Subject<'_>, effective: &EffectiveObjectType, fields: &mut Shape) {
    if !subject.boundaries.is_empty() || effective.name.as_str() != subject.name {
        return;
    }
    let object = at(at(subject.payload, EXT), "/object");
    let object_type = at(subject.payload, "/objectType");
    if !lineage_matches(subject, effective) {
        return;
    }
    let Some(ancestors) = collect_ancestors(subject) else {
        return;
    };
    let Some(v2_props) = object.get("properties").and_then(Value::as_object) else {
        return;
    };
    let Some(stored_by_id) = local_stored_properties(object_type) else {
        return;
    };
    for (name, prop) in v2_props {
        if fields.contains_key(name) {
            continue;
        }
        let Some(property) = unique_effective_property(effective, name) else {
            continue;
        };
        let resolved = if let Some(local_slot) = stored_by_id.get(name.as_str()).copied() {
            local_slot.and_then(|stored| {
                let ty = named_core_type(object, name, prop, stored, property)?;
                if let Some(ancestor) = ancestors.get(name.as_str())
                    && (!matches!(ty, CoreType::Text { .. })
                        || prop.get("markings").is_some()
                        || object.get("markings").is_some()
                        || object_type.get("markings").is_some()
                        || !restates_legacy_field(subject, ancestor, stored))
                {
                    return None;
                }
                Some(ty)
            })
        } else {
            resolve_inherited(object, name, prop, ancestors.get(name.as_str()), property)
        };
        if let Some(ty) = resolved {
            fields.insert(name.clone(), ty);
        }
    }
}

pub(super) fn accepts(effective: &EffectiveObjectType, row: &Row) -> bool {
    effective.properties.iter().all(|property| {
        if property.named_type.is_none() {
            return true;
        }
        if unique_effective_property(effective, property.id.as_str()).is_none()
            || !matches!(property.property_kind, PropertyKind::Stored { .. })
        {
            return false;
        }
        let Some(cell) = row.get(property.id.as_str()) else {
            return false;
        };
        let Some(value) = runtime_value(property, cell) else {
            return false;
        };
        property.check_runtime_value(&value).is_ok()
    })
}

fn runtime_value(property: &EffectiveProperty, cell: &Cell) -> Option<RuntimeValue> {
    let EffectiveKind::Base(base) = &property.kind else {
        return None;
    };
    if !matches!(base, PropertyType::Decimal { .. }) && property.unsupported().is_some() {
        return None;
    }
    let inner = match cell {
        Cell::None => {
            return matches!(
                base,
                PropertyType::Boolean {}
                    | PropertyType::Integer { .. }
                    | PropertyType::Decimal { .. }
                    | PropertyType::Text { .. }
                    | PropertyType::Enum { .. }
                    | PropertyType::Date {}
            )
            .then_some(RuntimeValue::Null);
        }
        Cell::Some(value) => {
            if !property.nullable || matches!(value.as_ref(), Cell::None | Cell::Some(_)) {
                return None;
            }
            value.as_ref()
        }
        Cell::Bool(_)
        | Cell::Int(_)
        | Cell::Dec(_)
        | Cell::Text(_)
        | Cell::Date(_)
        | Cell::Instant(_)
        | Cell::Duration(_)
        | Cell::List(_)
        | Cell::Record(_)
        | Cell::Json(_) => (!property.nullable).then_some(cell)?,
    };
    match base {
        PropertyType::Boolean {} => {
            let Cell::Bool(flag) = inner else {
                return None;
            };
            Some(RuntimeValue::Bool(*flag))
        }
        PropertyType::Integer { .. } => {
            let Cell::Int(number) = inner else {
                return None;
            };
            Some(RuntimeValue::Number(Decimal::from(*number)))
        }
        PropertyType::Decimal { .. } => {
            let Cell::Dec(number) = inner else {
                return None;
            };
            Decimal::parse(&number.to_string())
                .ok()
                .map(RuntimeValue::Number)
        }
        PropertyType::Text { .. } | PropertyType::Enum { .. } => {
            let Cell::Text(text) = inner else {
                return None;
            };
            Some(RuntimeValue::String(text.clone()))
        }
        PropertyType::Date {} => {
            let Cell::Date(date) = inner else {
                return None;
            };
            Some(RuntimeValue::String(date.to_string()))
        }
        PropertyType::Timestamp { .. }
        | PropertyType::Duration {}
        | PropertyType::Record { .. }
        | PropertyType::JsonExt { .. }
        | PropertyType::DecimalBinding { .. }
        | PropertyType::Ref { .. } => None,
    }
}

pub(super) fn lineage_matches(subject: &Subject<'_>, effective: &EffectiveObjectType) -> bool {
    let object = at(at(subject.payload, EXT), "/object");
    let object_type = at(subject.payload, "/objectType");
    if effective.lineage.len() != subject.ancestors.len().saturating_add(1)
        || effective.lineage.first().map(ObjectTypeName::as_str) != Some(subject.name)
        || !node_matches_lineage(
            object,
            object_type,
            subject.name,
            effective.lineage.get(1).map(ObjectTypeName::as_str),
            true,
        )
    {
        return false;
    }
    subject
        .ancestors
        .iter()
        .copied()
        .enumerate()
        .all(|(index, parent)| {
            let expected_name = effective
                .lineage
                .get(index.saturating_add(1))
                .map(ObjectTypeName::as_str);
            let expected_parent = effective
                .lineage
                .get(index.saturating_add(2))
                .map(ObjectTypeName::as_str);
            expected_name.is_some_and(|name| {
                node_matches_lineage(
                    at(at(parent, EXT), "/object"),
                    at(parent, "/objectType"),
                    name,
                    expected_parent,
                    false,
                )
            })
        })
}

fn node_matches_lineage(
    object: &Value,
    object_type: &Value,
    expected_name: &str,
    expected_parent: Option<&str>,
    require_v2: bool,
) -> bool {
    let extends_ok = match expected_parent {
        Some(parent) => object_type.get("extends").and_then(Value::as_str) == Some(parent),
        None => object_type.get("extends").is_none(),
    };
    if object_type.get("name").and_then(Value::as_str) != Some(expected_name)
        || !extends_ok
        || !valid_markings(object_type)
    {
        return false;
    }
    if object.is_null() {
        return !require_v2;
    }
    object.get("name").and_then(Value::as_str) == Some(expected_name)
        && object.get("extends") == object_type.get("extends")
        && valid_markings(object)
}

fn collect_ancestors<'a>(subject: &Subject<'a>) -> Option<BTreeMap<&'a str, AncestorProperty<'a>>> {
    let mut by_id: BTreeMap<&'a str, AncestorProperty<'a>> = BTreeMap::new();
    for (ancestor, parent) in subject.ancestors.iter().copied().enumerate() {
        if let Some(stored) = parent.pointer("/objectType/properties") {
            for field in stored.as_array()? {
                let id = field.get("id").and_then(Value::as_str)?;
                let entry = by_id.entry(id).or_default();
                entry.stored = match entry.stored {
                    StoredSlot::Missing => StoredSlot::Unique {
                        owner: ancestor,
                        field,
                    },
                    StoredSlot::Unique { .. } | StoredSlot::Duplicate => StoredSlot::Duplicate,
                };
            }
        }
        let object = at(at(parent, EXT), "/object");
        if !object.is_null()
            && let Some(props) = object.get("properties")
        {
            for (id, prop) in props.as_object()? {
                by_id
                    .entry(id.as_str())
                    .or_default()
                    .typed
                    .push(AncestorTyped {
                        ancestor,
                        object,
                        prop,
                    });
            }
        }
    }
    Some(by_id)
}

fn restates_legacy_field(
    subject: &Subject<'_>,
    ancestor: &AncestorProperty<'_>,
    stored: &Value,
) -> bool {
    let StoredSlot::Unique { owner: 0, field } = ancestor.stored else {
        return false;
    };
    ancestor.typed.is_empty()
        && field == stored
        && limited(stored, &["id", "type"]).is_ok()
        && subject.ancestors.first().is_some_and(|parent| {
            parent.get("extensions").is_none() && parent.pointer("/objectType/markings").is_none()
        })
}

fn resolve_inherited(
    object: &Value,
    name: &str,
    prop: &Value,
    ancestor: Option<&AncestorProperty<'_>>,
    property: &EffectiveProperty,
) -> Option<CoreType> {
    let ancestor = ancestor?;
    let StoredSlot::Unique {
        owner,
        field: stored_field,
    } = ancestor.stored
    else {
        return None;
    };
    if !ancestor.typed.iter().any(|decl| decl.ancestor == owner)
        || ancestor.typed.iter().any(|decl| decl.ancestor > owner)
    {
        return None;
    }
    let ty = named_core_type(object, name, prop, stored_field, property)?;
    let named_ref = prop.get("named").and_then(Value::as_str)?;
    let child_markings = marking_set(object, prop)?;
    ancestor
        .typed
        .iter()
        .all(|decl| matches_ancestor_typed(decl, named_ref, &ty, &child_markings))
        .then_some(ty)
}

fn matches_ancestor_typed(
    decl: &AncestorTyped<'_>,
    named_ref: &str,
    expected: &CoreType,
    child_markings: &BTreeSet<&str>,
) -> bool {
    if limited(decl.prop, &["named", "type", "markings"]).is_err()
        || decl.prop.get("named").and_then(Value::as_str) != Some(named_ref)
    {
        return false;
    }
    let Some(raw_type) = decl.prop.get("type") else {
        return false;
    };
    let Ok(ty) = serde_json::from_value::<CoreType>(raw_type.clone()) else {
        return false;
    };
    if ty != *expected {
        return false;
    }
    marking_set(decl.object, decl.prop).as_ref() == Some(child_markings)
}

fn marking_set<'a>(object: &'a Value, prop: &'a Value) -> Option<BTreeSet<&'a str>> {
    let mut set = BTreeSet::new();
    extend_markings(object, &mut set)?;
    extend_markings(prop, &mut set)?;
    Some(set)
}

fn extend_markings<'a>(value: &'a Value, out: &mut BTreeSet<&'a str>) -> Option<()> {
    let Some(ids) = value.get("markings") else {
        return Some(());
    };
    for entry in ids.as_array()? {
        out.insert(entry.as_str()?);
    }
    Some(())
}

fn local_stored_properties(object_type: &Value) -> Option<BTreeMap<&str, Option<&Value>>> {
    let stored = super::stored_fields(object_type).ok()?;
    let mut by_id: BTreeMap<&str, Option<&Value>> = BTreeMap::new();
    for field in stored {
        let id = field.get("id").and_then(Value::as_str)?;
        by_id
            .entry(id)
            .and_modify(|slot| *slot = None)
            .or_insert(Some(field));
    }
    Some(by_id)
}

pub(super) fn unique_effective_property<'a>(
    effective: &'a EffectiveObjectType,
    id: &str,
) -> Option<&'a EffectiveProperty> {
    let mut matches = effective.properties.iter().filter(|p| p.id.as_str() == id);
    let property = matches.next()?;
    matches.next().is_none().then_some(property)
}

fn valid_markings(value: &Value) -> bool {
    value.get("markings").is_none_or(|ids| {
        ids.as_array()
            .is_some_and(|list| list.iter().all(Value::is_string))
    })
}

fn has_marking(value: &Value, id: &str) -> bool {
    value
        .get("markings")
        .and_then(Value::as_array)
        .is_some_and(|ids| ids.iter().any(|entry| entry.as_str() == Some(id)))
}

fn named_core_type(
    object: &Value,
    name: &str,
    prop: &Value,
    stored_field: &Value,
    property: &EffectiveProperty,
) -> Option<CoreType> {
    if limited(prop, &["named", "type", "markings"]).is_err()
        || !valid_markings(prop)
        || limited(stored_field, &["id", "type", "constraints", "markings"]).is_err()
        || stored_field.get("id").and_then(Value::as_str) != Some(name)
        || !valid_markings(stored_field)
    {
        return None;
    }
    let named_ref = prop.get("named").and_then(Value::as_str)?;
    if named_ref.is_empty() {
        return None;
    }
    let PropertyType::Ref {
        name: ref_name,
        additivity,
        unit_source,
    } = serde_json::from_value::<PropertyType>(stored_field.get("type")?.clone()).ok()?
    else {
        return None;
    };
    if !unit_source.is_empty()
        || ref_name.as_str() != named_ref
        || property.id.as_str() != name
        || property.named_type.as_ref().map(PropertyTypeName::as_str) != Some(named_ref)
        || !matches!(
            property.property_kind,
            PropertyKind::Stored { default: None }
        )
        || property.protected()
        || property.origin().is_some()
        || property.immutable_after_create()
        || property
            .markings
            .iter()
            .any(|id| !has_marking(prop, id.as_str()) && !has_marking(object, id.as_str()))
    {
        return None;
    }
    let ty: CoreType = serde_json::from_value(prop.get("type")?.clone()).ok()?;
    let inner = ty.non_optional();
    let nullable = matches!(ty, CoreType::Option { .. });
    if nullable != property.nullable {
        return None;
    }
    let expected = expected_constraints(inner)?;
    if !matches_constraints(stored_field.get("constraints"), expected, nullable) {
        return None;
    }
    let EffectiveKind::Base(base) = &property.kind else {
        return None;
    };
    if !compatible(property, &ty) || !matches_effective(inner, base, property, &additivity) {
        return None;
    }
    Some(ty)
}

fn expected_constraints(inner: &CoreType) -> Option<Map<String, Value>> {
    match inner {
        CoreType::Bool
        | CoreType::Date
        | CoreType::Currency
        | CoreType::Text { .. }
        | CoreType::Enum { .. } => Some(Map::new()),
        CoreType::Int(range) => Some(Map::from_iter([
            ("min".to_owned(), json!(range.lo.to_string())),
            ("max".to_owned(), json!(range.hi.to_string())),
        ])),
        CoreType::Decimal(spec) => Some(Map::from_iter([
            ("min".to_owned(), json!(spec.lo)),
            ("max".to_owned(), json!(spec.hi)),
        ])),
        CoreType::Quantity(spec) => Some(Map::from_iter([
            ("min".to_owned(), json!(spec.amount.lo)),
            ("max".to_owned(), json!(spec.amount.hi)),
        ])),
        CoreType::Instant
        | CoreType::Duration
        | CoreType::Option { .. }
        | CoreType::List { .. }
        | CoreType::Record { .. }
        | CoreType::JsonExt => None,
    }
}

fn only_nullability(constraints: &[PropertyConstraints]) -> bool {
    constraints.iter().all(|set| {
        set.min.is_none()
            && set.max.is_none()
            && set.min_length.is_none()
            && set.max_length.is_none()
            && set.pattern.is_none()
    })
}

fn no_text_constraints(constraints: &[PropertyConstraints]) -> bool {
    constraints
        .iter()
        .all(|set| set.min_length.is_none() && set.max_length.is_none() && set.pattern.is_none())
}

fn no_numeric_constraints(constraints: &[PropertyConstraints]) -> bool {
    constraints
        .iter()
        .all(|set| set.min.is_none() && set.max.is_none())
}

fn text_within_effective_bounds(max_bytes: u32, constraints: &[PropertyConstraints]) -> bool {
    let limit = u64::from(max_bytes);
    no_numeric_constraints(constraints)
        && constraints.iter().all(|set| {
            set.max_length.is_none_or(|max| limit <= max.0)
                && set.min_length.is_none_or(|min| min.0 <= limit)
        })
}

fn exact_decimal(
    inner: &CoreType,
    spec: &DecimalTy,
    scale: u64,
    rounding: Option<Rounding>,
    property: &EffectiveProperty,
) -> bool {
    scale == u64::from(spec.scale)
        && spec.rounding.is_none()
        && Rounding::effective(rounding) == Rounding::Refuse
        && no_text_constraints(&property.constraints)
        && Abs::of(inner).is_ok()
}

fn matches_effective(
    inner: &CoreType,
    base: &PropertyType,
    property: &EffectiveProperty,
    additivity: &PropertyAdditivity,
) -> bool {
    match inner {
        CoreType::Bool => {
            matches!(base, PropertyType::Boolean {})
                && property.unsupported().is_none()
                && additivity.is_undeclared()
                && only_nullability(&property.constraints)
        }
        CoreType::Date => {
            matches!(base, PropertyType::Date {})
                && property.unsupported().is_none()
                && additivity.is_undeclared()
                && only_nullability(&property.constraints)
        }
        CoreType::Int(range) => {
            matches!(base, PropertyType::Integer { .. })
                && property.unsupported().is_none()
                && range.lo <= range.hi
                && no_text_constraints(&property.constraints)
                && Abs::of(inner).is_ok()
        }
        CoreType::Decimal(spec) => {
            matches!(
                base,
                PropertyType::Decimal {
                    scale,
                    rounding,
                    unit: None,
                    currency_source: None,
                    per_unit: None,
                    unit_source,
                    ..
                } if unit_source.is_empty() && exact_decimal(inner, spec, scale.0, *rounding, property)
            )
        }
        CoreType::Quantity(spec) => {
            matches!(
                base,
                PropertyType::Decimal {
                    scale,
                    rounding,
                    unit: Some(unit),
                    currency_source: None,
                    per_unit: None,
                    unit_source,
                    ..
                } if unit_source.is_empty() && &spec.unit == unit
                    && exact_decimal(inner, &spec.amount, scale.0, *rounding, property)
            )
        }
        CoreType::Text { max_bytes } => {
            matches!(base, PropertyType::Text { format: None })
                && property.unsupported().is_none()
                && additivity.is_undeclared()
                && plain_text_within_stored_ceiling(*max_bytes)
                && text_within_effective_bounds(*max_bytes, &property.constraints)
        }
        CoreType::Currency => matches_currency_base(base, property, additivity),
        CoreType::Enum { values } => matches_enum_base(values, base, property, additivity),
        CoreType::Instant
        | CoreType::Duration
        | CoreType::Option { .. }
        | CoreType::List { .. }
        | CoreType::Record { .. }
        | CoreType::JsonExt => false,
    }
}

fn matches_currency_base(
    base: &PropertyType,
    property: &EffectiveProperty,
    additivity: &PropertyAdditivity,
) -> bool {
    if property.unsupported().is_some() || !additivity.is_undeclared() {
        return false;
    }
    match base {
        PropertyType::Text { format: None } => {
            no_numeric_constraints(&property.constraints)
                && ISO_4217.iter().all(|code| {
                    property
                        .check_runtime_value(&RuntimeValue::from(*code))
                        .is_ok()
                })
        }
        PropertyType::Enum { .. } => only_nullability(&property.constraints),
        PropertyType::Text { format: Some(_) }
        | PropertyType::Integer { .. }
        | PropertyType::Decimal { .. }
        | PropertyType::DecimalBinding { .. }
        | PropertyType::Boolean {}
        | PropertyType::Timestamp { .. }
        | PropertyType::Date {}
        | PropertyType::Duration {}
        | PropertyType::Record { .. }
        | PropertyType::JsonExt { .. }
        | PropertyType::Ref { .. } => false,
    }
}

fn matches_enum_base(
    values: &BTreeSet<String>,
    base: &PropertyType,
    property: &EffectiveProperty,
    additivity: &PropertyAdditivity,
) -> bool {
    if values.is_empty() || property.unsupported().is_some() || !additivity.is_undeclared() {
        return false;
    }
    match base {
        PropertyType::Text { .. } => no_numeric_constraints(&property.constraints),
        PropertyType::Enum { .. } => only_nullability(&property.constraints),
        PropertyType::Integer { .. }
        | PropertyType::Decimal { .. }
        | PropertyType::DecimalBinding { .. }
        | PropertyType::Boolean {}
        | PropertyType::Timestamp { .. }
        | PropertyType::Date {}
        | PropertyType::Duration {}
        | PropertyType::Record { .. }
        | PropertyType::JsonExt { .. }
        | PropertyType::Ref { .. } => false,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};
    use std::error::Error;

    use norn_ir::v2::core::CoreProgram;
    use norn_ir::v2::ty::{CoreType, DecimalTy, QuantityTy};
    use norn_ir::{
        DecimalLiteral, DefaultValue, JsonValue, ObjectTypeDef, PropertyTypeDef, PropertyTypeName,
        Rounding, UnitRef, UnitSystem,
    };
    use serde_json::{Value, json};

    use super::{Shape, Subject, at, enrich};
    use crate::entity_instance::{EffectiveObjectType, PropertyKind};
    use crate::entity_model::{EntityContext, EntityModel, effective_object_types};

    pub(super) type TestResult<T = ()> = Result<T, Box<dyn Error>>;

    fn payload(name: &str, extends: Option<&str>, stored: Value, typed: Value) -> Value {
        let mut object_type = json!({ "name": name });
        object_type["properties"] = stored;
        let mut object = json!({ "name": name });
        object["properties"] = typed;
        if let Some(parent) = extends {
            object_type["extends"] = json!(parent);
            object["extends"] = json!(parent);
        }
        json!({
            "entityVersion": "2.0",
            "objectType": object_type,
            "extensions": { "norn.v2/1.0.0": { "object": object } },
        })
    }

    pub(super) fn resolve(
        objects: &[&Value],
        catalog_json: &[Value],
        registry_names: &[&str],
    ) -> TestResult<EffectiveObjectType> {
        let defs: Vec<ObjectTypeDef> = objects
            .iter()
            .map(|item| serde_json::from_value(at(item, "/objectType").clone()))
            .collect::<Result<_, _>>()?;
        let catalog: Vec<PropertyTypeDef> = catalog_json
            .iter()
            .cloned()
            .map(serde_json::from_value)
            .collect::<Result<_, _>>()?;
        let registry: BTreeSet<PropertyTypeName> = registry_names
            .iter()
            .map(|name| PropertyTypeName((*name).to_owned()))
            .collect();
        let model = EntityModel {
            interfaces: &[],
            object_types: &defs,
            extensions: &[],
        };
        let context = EntityContext {
            catalog: &catalog,
            registry: &registry,
            base: EntityModel::EMPTY,
            tenant: None,
        };
        effective_object_types(&model, &context)
            .map_err(|err| format!("effective view refused: {}", err.dimension))?
            .remove(&0)
            .map(|(ty, _)| ty)
            .ok_or_else(|| "missing effective object type".into())
    }

    pub(super) fn subject<'a>(
        name: &'a str,
        body: &'a Value,
        ancestors: Vec<&'a Value>,
    ) -> Subject<'a> {
        Subject {
            name,
            artifact: "demo.artifact",
            payload: body,
            ancestors,
            candidate: true,
            laws: BTreeMap::new(),
            inherited: BTreeMap::new(),
            writers: BTreeMap::new(),
            reads: BTreeSet::new(),
            boundaries: BTreeSet::new(),
        }
    }

    pub(super) fn run_enrich(
        name: &str,
        body: &Value,
        ancestors: Vec<&Value>,
        effective: &EffectiveObjectType,
        mut fields: Shape,
    ) -> Shape {
        enrich(&subject(name, body, ancestors), effective, &mut fields);
        fields
    }

    pub(super) fn decimal_ty(
        scale: u8,
        lo: &str,
        hi: &str,
        rounding: Option<Rounding>,
    ) -> CoreType {
        CoreType::Decimal(Box::new(DecimalTy {
            scale,
            lo: DecimalLiteral(lo.to_owned()),
            hi: DecimalLiteral(hi.to_owned()),
            rounding,
        }))
    }

    pub(super) fn foundation_catalog() -> Vec<Value> {
        vec![
            json!({ "name": "core.code", "type": { "kind": "text" }, "constraints": { "minLength": 1, "maxLength": 140 } }),
            json!({ "name": "core.quantity", "type": { "kind": "decimal", "scale": 6 } }),
            json!({ "name": "ucum.unit_code", "type": { "kind": "text" }, "constraints": { "minLength": 1, "maxLength": 64, "pattern": "^[!-~]+$" } }),
            json!({ "name": "demo.weight", "type": { "kind": "decimal", "scale": 2, "unit": { "system": "ucum", "code": "g" } }, "markings": ["demo.secret"] }),
        ]
    }

    #[test]
    fn enriches_foundation_named_fields_and_preserves_existing() -> TestResult {
        let resource_code = CoreType::Text { max_bytes: 36 };
        let quantity = decimal_ty(6, "0.000000", "100.000000", None);
        let unit = CoreType::Option {
            inner: Box::new(CoreType::Text { max_bytes: 16 }),
        };
        let currency = CoreType::Option {
            inner: Box::new(CoreType::Currency),
        };
        let mass = CoreType::Quantity(Box::new(QuantityTy {
            amount: DecimalTy {
                scale: 2,
                lo: DecimalLiteral("0.00".to_owned()),
                hi: DecimalLiteral("10.00".to_owned()),
                rounding: None,
            },
            unit: UnitRef {
                system: UnitSystem::Ucum,
                code: "g".to_owned(),
            },
        }));
        let body = payload(
            "synth.Asset",
            None,
            json!([
                { "id": "plain", "type": { "kind": "boolean" } },
                { "id": "resource_code", "type": { "kind": "ref", "name": "core.code" } },
                { "id": "quantity", "type": { "kind": "ref", "name": "core.quantity", "additivity": { "kind": "semi_additive" } }, "constraints": { "min": "0.000000", "max": "100.000000" } },
                { "id": "unit", "type": { "kind": "ref", "name": "ucum.unit_code" }, "constraints": { "nullable": true } },
                { "id": "currency", "type": { "kind": "ref", "name": "core.code" }, "constraints": { "nullable": true } },
                { "id": "mass", "type": { "kind": "ref", "name": "demo.weight" }, "constraints": { "min": "0.00", "max": "10.00" }, "markings": ["demo.secret"] },
            ]),
            json!({
                "plain": { "type": CoreType::Bool },
                "resource_code": { "named": "core.code", "type": resource_code },
                "quantity": { "named": "core.quantity", "type": quantity },
                "unit": { "named": "ucum.unit_code", "type": unit },
                "currency": { "named": "core.code", "type": currency },
                "mass": { "named": "demo.weight", "type": mass, "markings": ["demo.secret"] },
            }),
        );
        let effective = resolve(&[&body], &foundation_catalog(), &[])?;
        let base = Shape::from([("plain".to_owned(), CoreType::Bool)]);
        let got = run_enrich("synth.Asset", &body, Vec::new(), &effective, base);
        assert_eq!(
            got,
            Shape::from([
                ("plain".to_owned(), CoreType::Bool),
                ("resource_code".to_owned(), resource_code),
                ("quantity".to_owned(), quantity),
                ("unit".to_owned(), unit),
                ("currency".to_owned(), currency),
                ("mass".to_owned(), mass),
            ])
        );
        Ok(())
    }

    #[test]
    fn denies_rounding_scale_and_widenings() -> TestResult {
        let catalog = vec![
            json!({ "name": "demo.exact", "type": { "kind": "decimal", "scale": 6 } }),
            json!({ "name": "demo.refuse", "type": { "kind": "decimal", "scale": 6, "rounding": "refuse" } }),
            json!({ "name": "demo.rounded", "type": { "kind": "decimal", "scale": 6, "rounding": "half_even" } }),
            json!({ "name": "demo.narrow", "type": { "kind": "decimal", "scale": 6 }, "constraints": { "min": "0.000000", "max": "10.000000" } }),
            json!({ "name": "demo.short", "type": { "kind": "text" }, "constraints": { "minLength": 2, "maxLength": 8 } }),
            json!({ "name": "demo.digits", "type": { "kind": "text" }, "constraints": { "pattern": "^[0-9]+$" } }),
        ];
        let exact = decimal_ty(6, "0.000000", "10.000000", None);
        let body = payload(
            "demo.Item",
            None,
            json!([
                { "id": "dynamic", "type": { "kind": "ref", "name": "demo.exact", "unitSource": ["short_text"] }, "constraints": { "min": "0.000000", "max": "10.000000" } },
                { "id": "ok_refuse", "type": { "kind": "ref", "name": "demo.refuse" }, "constraints": { "min": "0.000000", "max": "10.000000" } },
                { "id": "round_match", "type": { "kind": "ref", "name": "demo.rounded" }, "constraints": { "min": "0.000000", "max": "10.000000" } },
                { "id": "round_hidden", "type": { "kind": "ref", "name": "demo.rounded" }, "constraints": { "min": "0.000000", "max": "10.000000" } },
                { "id": "core_round", "type": { "kind": "ref", "name": "demo.exact" }, "constraints": { "min": "0.000000", "max": "10.000000" } },
                { "id": "scale_diff", "type": { "kind": "ref", "name": "demo.exact" }, "constraints": { "min": "0.00", "max": "10.00" } },
                { "id": "wide_dec", "type": { "kind": "ref", "name": "demo.narrow" }, "constraints": { "min": "0.000000", "max": "20.000000" } },
                { "id": "stored_diff", "type": { "kind": "ref", "name": "demo.narrow" }, "constraints": { "min": "0.000000", "max": "10.000000" } },
                { "id": "wide_text", "type": { "kind": "ref", "name": "demo.short" } },
                { "id": "short_text", "type": { "kind": "ref", "name": "demo.short" } },
                { "id": "bad_currency", "type": { "kind": "ref", "name": "demo.digits" } },
            ]),
            json!({
                "dynamic": { "named": "demo.exact", "type": exact },
                "ok_refuse": { "named": "demo.refuse", "type": exact },
                "round_match": { "named": "demo.rounded", "type": decimal_ty(6, "0.000000", "10.000000", Some(Rounding::HalfEven)) },
                "round_hidden": { "named": "demo.rounded", "type": exact },
                "core_round": { "named": "demo.exact", "type": decimal_ty(6, "0.000000", "10.000000", Some(Rounding::Refuse)) },
                "scale_diff": { "named": "demo.exact", "type": decimal_ty(2, "0.00", "10.00", None) },
                "wide_dec": { "named": "demo.narrow", "type": decimal_ty(6, "0.000000", "20.000000", None) },
                "stored_diff": { "named": "demo.narrow", "type": decimal_ty(6, "0.000000", "5.000000", None) },
                "wide_text": { "named": "demo.short", "type": CoreType::Text { max_bytes: 16 } },
                "short_text": { "named": "demo.short", "type": CoreType::Text { max_bytes: 1 } },
                "bad_currency": { "named": "demo.digits", "type": CoreType::Currency },
            }),
        );
        let effective = resolve(&[&body], &catalog, &[])?;
        let got = run_enrich("demo.Item", &body, Vec::new(), &effective, Shape::new());
        assert_eq!(got, Shape::from([("ok_refuse".to_owned(), exact)]));
        Ok(())
    }

    #[test]
    fn denies_defaults_computed_registry_unresolved_nullable_and_metadata() -> TestResult {
        let catalog = vec![
            json!({ "name": "core.code", "type": { "kind": "text" }, "constraints": { "maxLength": 32 } }),
            json!({ "name": "demo.nullable", "type": { "kind": "text" }, "constraints": { "nullable": true, "maxLength": 32 } }),
            json!({ "name": "demo.instant", "type": { "kind": "timestamp", "timezone": "utc" } }),
            json!({ "name": "demo.secret", "type": { "kind": "text" }, "markings": ["demo.pii"] }),
        ];
        let text16 = CoreType::Text { max_bytes: 16 };
        let opt_text16 = CoreType::Option {
            inner: Box::new(text16.clone()),
        };
        let computed = CoreProgram::direct_read("self", "local_default", text16.clone());
        let body = payload(
            "demo.Item",
            None,
            json!([
                { "id": "local_default", "type": { "kind": "ref", "name": "core.code" }, "default": "x" },
                { "id": "eff_default", "type": { "kind": "ref", "name": "core.code" } },
                { "id": "computed_field", "type": { "kind": "ref", "name": "core.code" }, "computed": computed },
                { "id": "registry_only", "type": { "kind": "ref", "name": "ext.opaque" } },
                { "id": "unresolved", "type": { "kind": "ref", "name": "missing.type" } },
                { "id": "null_wide", "type": { "kind": "ref", "name": "core.code" } },
                { "id": "null_narrow", "type": { "kind": "ref", "name": "demo.nullable" } },
                { "id": "ref_diff", "type": { "kind": "ref", "name": "core.code" } },
                { "id": "unmarked", "type": { "kind": "ref", "name": "demo.secret" } },
                { "id": "protected", "type": { "kind": "ref", "name": "core.code" }, "protected": true },
                { "id": "instant", "type": { "kind": "ref", "name": "demo.instant" } },
            ]),
            json!({
                "local_default": { "named": "core.code", "type": text16 },
                "eff_default": { "named": "core.code", "type": text16 },
                "computed_field": { "named": "core.code", "type": text16 },
                "registry_only": { "named": "ext.opaque", "type": text16 },
                "unresolved": { "named": "missing.type", "type": text16 },
                "null_wide": { "named": "core.code", "type": opt_text16 },
                "null_narrow": { "named": "demo.nullable", "type": text16 },
                "ref_diff": { "named": "other.code", "type": text16 },
                "unmarked": { "named": "demo.secret", "type": text16 },
                "protected": { "named": "core.code", "type": text16 },
                "instant": { "named": "demo.instant", "type": CoreType::Instant },
            }),
        );
        let mut effective = resolve(&[&body], &catalog, &["ext.opaque"])?;
        if let Some(prop) = effective
            .properties
            .iter_mut()
            .find(|p| p.id.as_str() == "eff_default")
        {
            prop.property_kind = PropertyKind::Stored {
                default: Some(DefaultValue(JsonValue::String("x".to_owned()))),
            };
        }
        assert_eq!(
            run_enrich("demo.Item", &body, Vec::new(), &effective, Shape::new()),
            Shape::new()
        );
        Ok(())
    }

    #[test]
    fn denies_refinements_and_ambiguous_or_mismatched_lineage() -> TestResult {
        let catalog = foundation_catalog();
        let text16 = CoreType::Text { max_bytes: 16 };
        let parent = payload(
            "demo.Parent",
            None,
            json!([{ "id": "inherited", "type": { "kind": "ref", "name": "core.code" } }]),
            json!({ "inherited": { "named": "core.code", "type": text16 } }),
        );
        let child = payload(
            "demo.Child",
            Some("demo.Parent"),
            json!([
                { "id": "inherited", "type": { "kind": "ref", "name": "core.code" } },
                { "id": "local", "type": { "kind": "ref", "name": "core.code" } },
            ]),
            json!({
                "inherited": { "named": "core.code", "type": text16 },
                "local": { "named": "core.code", "type": text16 },
            }),
        );
        let effective = resolve(&[&child, &parent], &catalog, &[])?;
        assert_eq!(
            run_enrich(
                "demo.Child",
                &child,
                vec![&parent],
                &effective,
                Shape::new()
            ),
            Shape::from([("local".to_owned(), text16.clone())])
        );
        assert_eq!(
            run_enrich("demo.Child", &child, Vec::new(), &effective, Shape::new()),
            Shape::new()
        );
        let mut dup = effective;
        if let Some(local) = dup
            .properties
            .iter()
            .find(|p| p.id.as_str() == "local")
            .cloned()
        {
            dup.properties.push(local);
        }
        assert_eq!(
            run_enrich("demo.Child", &child, vec![&parent], &dup, Shape::new()),
            Shape::new()
        );
        let dup_stored = payload(
            "demo.Solo",
            None,
            json!([
                { "id": "code", "type": { "kind": "ref", "name": "core.code" } },
                { "id": "code", "type": { "kind": "ref", "name": "core.code" } },
            ]),
            json!({ "code": { "named": "core.code", "type": text16 } }),
        );
        let solo = resolve(&[&dup_stored], &catalog, &[])?;
        assert_eq!(
            run_enrich("demo.Solo", &dup_stored, Vec::new(), &solo, Shape::new()),
            Shape::new()
        );
        Ok(())
    }
}
