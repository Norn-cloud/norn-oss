mod identity;

use std::collections::BTreeSet;

use norn_ir::{EntityRootV2, ObjectTypeDef, Property, PropertyType};
use serde_json::{Value, json};

use super::{Graph, Shape, lifecycle};

pub(super) fn nontrivial(object: &ObjectTypeDef) -> bool {
    object.properties.len() > 2
        || !object.links.is_empty()
        || !object.owned_collections.is_empty()
        || !object.lifecycles.is_empty()
        || !object.invariants.is_empty()
        || object.properties.iter().any(|field| {
            matches!(
                field.property_type,
                PropertyType::Record { .. } | PropertyType::JsonExt { .. }
            )
        })
}

fn remove(data: &mut Value, fields: &[&str]) {
    if let Some(record) = data.as_object_mut() {
        for field in fields {
            record.remove(*field);
        }
    }
}

fn property(object: &ObjectTypeDef, name: &str) -> Option<usize> {
    object
        .properties
        .iter()
        .position(|field| field.id.as_str() == name)
}

fn field_ref(
    graph: &mut Graph,
    object: &ObjectTypeDef,
    source: usize,
    field: &mut Value,
    slot: &str,
) -> Result<(), String> {
    if let Some(target) = field.as_str().and_then(|name| property(object, name)) {
        graph.edge(source, target, slot)?;
        *field = Value::Null;
    }
    Ok(())
}

fn reference(
    graph: &mut Graph,
    object: &ObjectTypeDef,
    source: usize,
    path: &mut Value,
    slot: &str,
) -> Result<(), String> {
    if path.get("alias").is_some_and(|alias| alias != "self") {
        return Ok(());
    }
    let links = if path.get("hops").is_some() {
        "hops"
    } else {
        "links"
    };
    if let Some(hops) = path.get_mut(links).and_then(Value::as_array_mut) {
        for (position, hop) in hops.iter_mut().enumerate() {
            let Some((index, link)) = object
                .links
                .iter()
                .enumerate()
                .find(|(_, link)| Some(link.id.as_str()) == hop.as_str())
            else {
                return Ok(());
            };
            graph.edge(
                source,
                object.properties.len().saturating_add(index),
                format!("link:{slot}:{position}"),
            )?;
            *hop = Value::Null;
            if link.target != object.name {
                return Ok(());
            }
        }
    }
    if let Some(field) = path.get_mut("property") {
        field_ref(graph, object, source, field, slot)?;
    }
    Ok(())
}

pub(super) fn program(
    graph: &mut Graph,
    object: &ObjectTypeDef,
    data: &mut Value,
    from: usize,
) -> Result<(), String> {
    fn visit(
        graph: &mut Graph,
        object: &ObjectTypeDef,
        data: &mut Value,
        from: usize,
        reads: &mut usize,
    ) -> Result<(), String> {
        if data.get("kind").and_then(Value::as_str) == Some("const") {
            return Ok(());
        }
        if matches!(
            data.get("kind").and_then(Value::as_str),
            Some("read" | "exists")
        ) && let Some(path) = data.get_mut("path")
        {
            reference(graph, object, from, path, &format!("read:{reads}"))?;
            *reads = reads.saturating_add(1);
        }
        if let Some(record) = data.as_object_mut() {
            if let Some(ty) = record.get_mut("objectType")
                && ty.as_str() == Some(object.name.as_str())
            {
                *ty = json!("$self");
            }
            for child in record.values_mut() {
                visit(graph, object, child, from, reads)?;
            }
        } else if let Some(values) = data.as_array_mut() {
            for child in values {
                visit(graph, object, child, from, reads)?;
            }
        }
        Ok(())
    }
    visit(graph, object, data, from, &mut 0)
}

fn normalize_sets(data: &mut Value) {
    for pointer in [
        "/markings",
        "/type/values",
        "/type/members",
        "/type/inner/values",
    ] {
        if let Some(rows) = data.pointer_mut(pointer).and_then(Value::as_array_mut) {
            rows.sort_by_cached_key(|row| {
                row.get("value")
                    .or_else(|| row.get("id"))
                    .unwrap_or(row)
                    .to_string()
            });
        }
    }
}

fn column(field: &Property, state: bool) -> Value {
    let mut column = json!(field);
    remove(&mut column, &["id", "description"]);
    if column
        .get("origin")
        .is_some_and(|origin| origin == "caller")
    {
        remove(&mut column, &["origin"]);
    }
    normalize_sets(&mut column);
    if state {
        state_type(&mut column);
    }
    column
}

fn state_type(column: &mut Value) {
    if let Some(values) = column.pointer_mut("/type/values")
        && let Some(count) = values.as_array().map(Vec::len)
    {
        *values = json!({"arity":count});
    }
    if let Some(value) = column.get_mut("default") {
        *value = json!(true);
    }
}

fn add_columns(graph: &mut Graph, object: &ObjectTypeDef, typed: &Value) -> Result<(), String> {
    for (index, field) in object.properties.iter().enumerate() {
        let state = object
            .lifecycles
            .iter()
            .any(|machine| machine.property == field.id);
        let mut legacy = column(field, state);
        let mut extension = typed
            .get("properties")
            .and_then(|members| members.get(field.id.as_str()))
            .cloned()
            .unwrap_or_default();
        normalize_sets(&mut extension);
        if state {
            state_type(&mut extension);
        }
        if let Some(computed) = legacy.get_mut("computed") {
            program(graph, object, computed, index)?;
        }
        for data in [&mut legacy, &mut extension] {
            for pointer in [
                "/currencyField",
                "/type/additivity/numerator",
                "/type/additivity/denominator",
                "/type/inner/additivity/numerator",
                "/type/inner/additivity/denominator",
            ] {
                if let Some(field) = data.pointer_mut(pointer) {
                    field_ref(graph, object, index, field, pointer)?;
                }
            }
            if let Some(sources) = data
                .pointer_mut("/type/unitSource")
                .and_then(Value::as_array_mut)
            {
                for (offset, field) in sources.iter_mut().enumerate() {
                    field_ref(graph, object, index, field, &format!("unit:{offset}"))?;
                }
            }
            for pointer in [
                "/currencySource",
                "/type/currencySource",
                "/type/inner/currencySource",
            ] {
                if let Some(path) = data.pointer_mut(pointer) {
                    reference(graph, object, index, path, "currency")?;
                }
            }
        }
        graph.replace(index, &json!(["column", legacy, extension]))?;
    }
    Ok(())
}

fn add_links(graph: &mut Graph, object: &ObjectTypeDef, typed: &Value) -> Result<(), String> {
    for (position, link) in object.links.iter().enumerate() {
        let node = object.properties.len().saturating_add(position);
        let mut main = json!(link);
        let mut extension = typed
            .get("links")
            .and_then(|links| links.get(link.id.as_str()))
            .cloned()
            .unwrap_or_default();
        for entry in [&mut main, &mut extension] {
            remove(entry, &["id", "description", "inverse", "properties"]);
            if let Some(target) = entry.get_mut("target")
                && target.as_str() == Some(object.name.as_str())
            {
                *target = json!("$self");
            }
        }
        graph.replace(node, &json!(["link", main, extension]))?;
        for field in &link.properties {
            let item = graph.node(&json!(["edgeColumn", column(field, false)]));
            graph.edge(node, item, "edgeColumn")?;
        }
    }
    for collection in &object.owned_collections {
        let mut data = json!(collection);
        let owner = object
            .links
            .iter()
            .position(|link| link.id == collection.id);
        if owner.is_some() {
            remove(&mut data, &["id"]);
        }
        let node = graph.node(&Value::Null);
        if let Some(index) = owner {
            graph.edge(node, object.properties.len().saturating_add(index), "owner")?;
        }
        if collection.child_type == object.name {
            if let Some(child) = data.get_mut("childType") {
                *child = json!("$self");
            }
            for slot in ["rowIdProperty", "orderingKey"] {
                if let Some(field) = data.get_mut(slot) {
                    field_ref(graph, object, node, field, slot)?;
                }
            }
        }
        graph.replace(node, &json!(["owned", data]))?;
    }
    Ok(())
}

pub(super) struct Refinement {
    pub(super) shape: Shape,
    pub(super) missing: usize,
}

pub(super) fn shapes(root: &EntityRootV2) -> Result<(Shape, Option<Refinement>), String> {
    let typed = root
        .extensions
        .as_ref()
        .and_then(|extensions| extensions.get(crate::v2_ext::EXTENSION_KEY))
        .and_then(norn_ir::JsonValue::as_object)
        .and_then(|extension| extension.get("object"))
        .map(norn_ir::JsonValue::decode::<Value>)
        .transpose()?;
    let entity = build(root, &Value::Null)?;
    let Some(data) = typed.as_ref().filter(|data| data.is_object()) else {
        return Ok((entity, None));
    };
    let obj = &root.object_type;
    let mut shape = build(root, data)?;
    let fields = obj
        .properties
        .iter()
        .map(|field| ("properties", field.id.as_str()));
    let links = obj.links.iter().map(|link| ("links", link.id.as_str()));
    let mut missing = 0_usize;
    for (node, (section, id)) in fields.chain(links).enumerate() {
        if !data
            .get(section)
            .and_then(|values| values.get(id))
            .is_some_and(Value::is_object)
        {
            shape.remove_untyped(node)?;
            missing = missing.saturating_add(1);
        }
    }
    Ok((entity, Some(Refinement { shape, missing })))
}

fn build(root: &EntityRootV2, typed: &Value) -> Result<Shape, String> {
    let object = &root.object_type;
    let mut graph = Graph::with_fields(object.properties.len().saturating_add(object.links.len()));
    let implements: BTreeSet<_> = object
        .implements
        .iter()
        .map(norn_ir::InterfaceName::as_str)
        .collect();
    let markings: BTreeSet<_> = object
        .markings
        .iter()
        .map(norn_ir::MarkingId::as_str)
        .collect();
    let header = graph.node(&Value::Null);
    let mut leg = json!(object.accounting_leg);
    for slot in ["journalIdProperty", "legProperty"] {
        if let Some(field) = leg.get_mut(slot) {
            field_ref(&mut graph, object, header, field, slot)?;
        }
    }
    graph.replace(
        header,
        &json!([
            "object",
            object.extends,
            object.immutable,
            object.role.unwrap_or(norn_ir::ConceptRole::Thing),
            implements,
            markings,
            object.consumption,
            leg,
            root.mutation_authority
                .as_ref()
                .unwrap_or(&norn_ir::EntityMutationAuthority::GenericAction {})
        ]),
    )?;
    add_columns(&mut graph, object, typed)?;
    add_links(&mut graph, object, typed)?;
    identity::add_keys(&mut graph, object)?;
    for invariant in &object.invariants {
        let node = graph.node(&Value::Null);
        let mut rule = json!(invariant.rule);
        remove(&mut rule, &["ruleId", "description"]);
        program(&mut graph, object, &mut rule, node)?;
        graph.replace(node, &json!(["invariant", invariant.classification, rule]))?;
    }
    for machine in &object.lifecycles {
        let slot = property(object, machine.property.as_str())
            .unwrap_or_else(|| graph.node(&json!(["inherited", machine.property])));
        lifecycle::attach(&mut graph, machine, slot, object)?;
    }
    graph.finish()
}
