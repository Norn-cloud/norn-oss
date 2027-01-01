use std::collections::{BTreeMap, BTreeSet};

use norn_ir::marking_wire::{EntityLinks, EntityMarkings, LinkWire, MARKED_LINK};
use norn_ir::{ArtifactEnvelope, ArtifactKind, Property, PropertyTypeDef};
use serde_json::Value;

use super::{Site, array, at, codes, payload_json};
use crate::carried_markings::SharedTypes;
use crate::{Diagnostic, EffectiveKind, EffectiveProperty, InstanceError};

fn entities(artifacts: &[ArtifactEnvelope]) -> impl Iterator<Item = &ArtifactEnvelope> {
    artifacts
        .iter()
        .filter(|artifact| artifact.kind() == ArtifactKind::Entity)
}

fn linked(entity: &EntityLinks) -> impl Iterator<Item = (&'static str, usize, &LinkWire)> {
    [
        ("objectType", &entity.object_type),
        ("objectTypeExtension", &entity.object_type_extension),
    ]
    .into_iter()
    .flat_map(|(form, declared)| {
        let links = declared.iter().flat_map(|declared| &declared.links);
        links
            .enumerate()
            .map(move |(index, link)| (form, index, link))
    })
    .filter(|(_, _, link)| !link.properties.is_empty())
}

fn needs_value(field: &Value, shared: &BTreeMap<&str, &Value>) -> bool {
    if ["default", "computed"].map(|part| at(field, &format!("/{part}")).is_null()) != [true; 2] {
        return false;
    }
    let mut seen = BTreeSet::new();
    let mut stated = field;
    while at(stated, "/constraints/nullable") != &Value::Bool(true) {
        if at(stated, "/type/kind").as_str() != Some("ref") {
            return true;
        }
        let Some(name) = at(stated, "/type/name").as_str() else {
            return false;
        };
        if !seen.insert(name) {
            return false;
        }
        let Some(next) = shared.get(name) else {
            return true;
        };
        stated = next;
    }
    false
}

fn default_fits(field: &Value, shared: &[PropertyTypeDef]) -> bool {
    let Ok(field) = serde_json::from_value::<Property>(field.clone()) else {
        return true;
    };
    let Some(default) = &field.default else {
        return true;
    };
    let field = EffectiveProperty::from_declared_property(&field, shared);
    let EffectiveKind::Base(stored) = &field.kind else {
        return true;
    };
    field
        .runtime_default_literal(&default.0)
        .is_ok_and(|value| {
            let value = field.canonical_runtime_value(&value);
            crate::property_codec::encode(stored.kind(), &value).is_ok()
                && matches!(
                    field.check_runtime_value(&value),
                    Ok(()) | Err(InstanceError::Unsupported(_))
                )
        })
}

fn empty_links_holder(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => true,
        Some(Value::Object(map)) => match map.get("links") {
            None => true,
            Some(Value::Array(items)) => items.is_empty(),
            Some(
                Value::Null
                | Value::Bool(_)
                | Value::Number(_)
                | Value::String(_)
                | Value::Object(_),
            ) => false,
        },
        Some(Value::Bool(_) | Value::Number(_) | Value::String(_) | Value::Array(_)) => false,
    }
}

fn has_no_links(payload: &Value) -> bool {
    let Some(obj) = payload.as_object() else {
        return false;
    };
    empty_links_holder(obj.get("objectType")) && empty_links_holder(obj.get("objectTypeExtension"))
}

fn check_own<'a>(
    own: &[(&'a str, &EntityLinks, &'a Value)],
    entity_payloads: &[&Value],
    out: &mut Vec<Diagnostic>,
) {
    let named: BTreeMap<&str, &Value> = entity_payloads
        .iter()
        .flat_map(|payload| array(at(payload, "/propertyTypes")))
        .filter_map(|shared| Some((at(shared, "/name").as_str()?, shared)))
        .collect();
    let stated: Vec<PropertyTypeDef> = named
        .values()
        .filter_map(|shared| serde_json::from_value((*shared).clone()).ok())
        .collect();
    let types: Vec<EntityMarkings> = entity_payloads
        .iter()
        .filter_map(|payload| serde_json::from_value((*payload).clone()).ok())
        .collect();
    let shared = SharedTypes::of(&types);
    for (artifact, entity, payload) in own {
        let mut site = Site { artifact, out };
        for (form, link, declared) in linked(entity) {
            for (index, field) in declared.properties.iter().enumerate() {
                let place = format!("/{form}/links/{link}/properties/{index}");
                let given = at(payload, &place);
                if needs_value(given, &named) || !default_fits(given, &stated) {
                    let name = at(payload, &format!("/{form}/links/{link}/id"));
                    let (name, field) = (name.as_str().unwrap_or_default(), &field.id);
                    site.push(
                        crate::object_types::codes::LINK_PROPERTY_NEEDS_DEFAULT,
                        &format!("/payload{place}"),
                        format!("field {field} of link {name} needs a value, and nothing gives a link field a value; make it nullable or give it a default of its type"),
                    );
                }
                if !field.markings.is_empty() {
                    site.push(
                        codes::DEFINITION_UNREADABLE,
                        &format!("/payload{place}/markings"),
                        format!("{place}/markings: {artifact} {MARKED_LINK}"),
                    );
                }
                let place = format!("{place}/type");
                for (shared, marking) in shared.marked(field.shape.shared_types()) {
                    let marking = marking.as_str();
                    let advice = "Use a type without a marking for this field";
                    site.push(
                        codes::DEFINITION_UNREADABLE,
                        &format!("/payload{place}"),
                        format!("{place}: {artifact} {MARKED_LINK}. The type {shared} used here has the marking {marking}. {advice}"),
                    );
                }
            }
        }
    }
}

fn collect_own<'a>(
    candidates: &'a [(&'a ArtifactEnvelope, Value)],
    out: &mut Vec<Diagnostic>,
) -> Vec<(&'a str, EntityLinks, &'a Value)> {
    let mut own = Vec::new();
    for (artifact, payload) in candidates {
        if artifact.kind() != ArtifactKind::Entity || has_no_links(payload) {
            continue;
        }
        let id = artifact.artifact_id.as_str();
        match serde_json::from_value::<EntityLinks>(payload.clone()) {
            Ok(entity) => {
                if linked(&entity).next().is_some() {
                    own.push((id, entity, payload));
                }
            }
            Err(error) => {
                let mut site = Site { artifact: id, out };
                site.push(
                    codes::DEFINITION_UNREADABLE,
                    "/payload",
                    format!("{id}: the links of this definition can't be read: {error}"),
                );
            }
        }
    }
    own
}

pub(crate) fn check_declared(
    declared: &[(&ArtifactEnvelope, Value)],
    candidate_start: usize,
) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    let submitted = declared.get(candidate_start..).unwrap_or(&[]);
    let own = collect_own(submitted, &mut out);
    if own.is_empty() {
        return out;
    }
    let entity_payloads: Vec<&Value> = declared
        .iter()
        .filter(|(artifact, _)| artifact.kind() == ArtifactKind::Entity)
        .map(|(_, payload)| payload)
        .collect();
    let own_refs: Vec<(&str, &EntityLinks, &Value)> = own
        .iter()
        .map(|(id, entity, payload)| (*id, entity, *payload))
        .collect();
    check_own(&own_refs, &entity_payloads, &mut out);
    out
}

pub(crate) fn check_with_candidates(
    candidates: &[(&ArtifactEnvelope, Value)],
    base: &[ArtifactEnvelope],
) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    let own = collect_own(candidates, &mut out);
    if own.is_empty() {
        return out;
    }
    let base_payloads: Vec<Value> = entities(base).map(payload_json).collect();
    let entity_payloads: Vec<&Value> = candidates
        .iter()
        .filter(|(artifact, _)| artifact.kind() == ArtifactKind::Entity)
        .map(|(_, payload)| payload)
        .chain(&base_payloads)
        .collect();
    let own_refs: Vec<(&str, &EntityLinks, &Value)> = own
        .iter()
        .map(|(id, entity, payload)| (*id, entity, *payload))
        .collect();
    check_own(&own_refs, &entity_payloads, &mut out);
    out
}

#[must_use]
pub fn check(artifacts: &[ArtifactEnvelope], base: &[ArtifactEnvelope]) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    let mut own = Vec::new();
    for artifact in entities(artifacts) {
        let id = artifact.artifact_id.as_str();
        let payload = payload_json(artifact);
        if has_no_links(&payload) {
            continue;
        }
        match serde_json::from_value::<EntityLinks>(payload.clone()) {
            Ok(entity) => {
                if linked(&entity).next().is_some() {
                    own.push((id, entity, payload));
                }
            }
            Err(error) => {
                let mut site = Site {
                    artifact: id,
                    out: &mut out,
                };
                site.push(
                    codes::DEFINITION_UNREADABLE,
                    "/payload",
                    format!("{id}: the links of this definition can't be read: {error}"),
                );
            }
        }
    }
    if own.is_empty() {
        return out;
    }
    let payloads: Vec<Value> = entities(artifacts)
        .chain(entities(base))
        .map(payload_json)
        .collect();
    let entity_payloads: Vec<&Value> = payloads.iter().collect();
    let own_refs: Vec<(&str, &EntityLinks, &Value)> = own
        .iter()
        .map(|(id, entity, payload)| (*id, entity, payload))
        .collect();
    check_own(&own_refs, &entity_payloads, &mut out);
    out
}
