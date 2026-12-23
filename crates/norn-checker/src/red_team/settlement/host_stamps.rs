use std::collections::BTreeSet;

use norn_ir::{ArtifactEnvelope, ArtifactPayload, JsonValue, Property};

use super::super::sod::{audit_stamp_props, writes_host_stamp};
use super::super::{ExtractedSet, effective_object_properties, v2_json_get, v2_json_str};
use super::cancellation::lineage_names;

pub(super) struct StampedWrites<'a> {
    pub(super) decl: &'a JsonValue,
    pub(super) binding: &'a str,
    pub(super) kind: &'a str,
    pub(super) writes: Vec<&'a JsonValue>,
}

pub(super) fn check(
    set: &ExtractedSet,
    artifacts: &[ArtifactEnvelope],
    stamps: &StampedWrites<'_>,
) -> Result<(), String> {
    if stamps.writes.is_empty() {
        return Ok(());
    }
    let ty = set
        .object_types
        .get(stamps.kind)
        .ok_or_else(|| format!("`{}` is not declared", stamps.kind))?;
    let allowed = audit_stamp_props(set, ty);
    let related = related_names(set, stamps.kind);
    let mut fields = BTreeSet::new();
    for write in &stamps.writes {
        let field = v2_json_str(write, "property").ok_or("it holds a write without a field")?;
        if v2_json_str(write, "binding") != Some(stamps.binding)
            || v2_json_str(write, "objectType") != Some(stamps.kind)
        {
            return Err(format!("field `{field}` belongs to another record"));
        }
        if !fields.insert(field) {
            return Err(format!("field `{field}` is written twice"));
        }
        if !v2_json_get(write, "rule").is_some_and(|rule| writes_host_stamp(stamps.decl, rule)) {
            return Err(format!(
                "field `{field}` gets something other than the acting person or the current time"
            ));
        }
        if !allowed.contains(field) {
            return Err(format!(
                "field `{field}` is not a plain text, date or time, or it is a key, a status, protected or read by an access rule"
            ));
        }
        if !starts_empty(set, &related, field) {
            return Err(format!(
                "field `{field}` may hold a value before the stop; make it optional, without a default or a calculation"
            ));
        }
    }
    let users = Usage {
        set,
        related: &related,
        stamps: &stamps.writes,
    };
    for field in fields {
        if let Some(artifact) = artifacts.iter().find(|item| users.uses(item, field)) {
            return Err(format!(
                "field `{field}` is also used by `{}`",
                artifact.artifact_id
            ));
        }
    }
    Ok(())
}

fn related_names<'a>(set: &'a ExtractedSet, kind: &'a str) -> BTreeSet<&'a str> {
    let mut related = lineage_names(set, kind);
    for name in set.object_types.keys() {
        if lineage_names(set, name).contains(kind) {
            related.insert(name);
        }
    }
    let mut pending: Vec<&str> = related
        .iter()
        .filter_map(|name| set.object_types.get(*name))
        .flat_map(|def| def.implements.iter().map(norn_ir::InterfaceName::as_str))
        .collect();
    while let Some(name) = pending.pop() {
        if related.insert(name)
            && let Some(interface) = set.interfaces.get(name)
        {
            pending.extend(interface.extends.iter().map(norn_ir::InterfaceName::as_str));
        }
    }
    related
}

fn starts_empty(set: &ExtractedSet, related: &BTreeSet<&str>, field: &str) -> bool {
    let empty = |prop: &Property| {
        prop.constraints.nullable && prop.default.is_none() && prop.computed.is_none()
    };
    related
        .iter()
        .filter_map(|name| set.object_types.get(*name))
        .flat_map(|def| effective_object_properties(set, def))
        .filter(|prop| prop.id.as_str() == field)
        .all(empty)
}

struct Usage<'a> {
    set: &'a ExtractedSet,
    related: &'a BTreeSet<&'a str>,
    stamps: &'a [&'a JsonValue],
}

impl Usage<'_> {
    fn uses(&self, artifact: &ArtifactEnvelope, field: &str) -> bool {
        let payload = artifact.payload.to_json_value();
        match &artifact.payload {
            ArtifactPayload::Widget(_) | ArtifactPayload::Labels(_) => false,
            ArtifactPayload::Policy(_) => policy_entries(&payload)
                .into_iter()
                .any(|entry| self.concerns(entry, entry, field)),
            ArtifactPayload::Action(_) => {
                self.concerns(&payload, &self.without_stamps(&payload), field)
            }
            ArtifactPayload::Entity(_) => {
                self.concerns(&payload, &without_declaration(&payload, field), field)
            }
            ArtifactPayload::Relation(_)
            | ArtifactPayload::Rule(_)
            | ArtifactPayload::Connector(_)
            | ArtifactPayload::Customization(_)
            | ArtifactPayload::Setting(_)
            | ArtifactPayload::BusinessPack(_)
            | ArtifactPayload::Derived(_)
            | ArtifactPayload::SourceSchema(_)
            | ArtifactPayload::Mapping(_)
            | ArtifactPayload::Law(_)
            | ArtifactPayload::DefinedConcept(_)
            | ArtifactPayload::Model(_) => self.concerns(&payload, &payload, field),
        }
    }

    fn concerns(&self, whole: &JsonValue, searched: &JsonValue, field: &str) -> bool {
        mentions(searched, field)
            && (crosses_link(searched, field)
                || any_string(whole, &mut |text| {
                    text == "*" || self.related.iter().any(|name| text.contains(name))
                })
                || !any_string(whole, &mut |text| {
                    self.set.object_types.contains_key(text)
                        || self.set.interfaces.contains_key(text)
                }))
    }

    fn without_stamps(&self, value: &JsonValue) -> JsonValue {
        match value {
            JsonValue::Array(items) => JsonValue::Array(
                items
                    .iter()
                    .filter(|item| !self.stamps.contains(item))
                    .map(|item| self.without_stamps(item))
                    .collect(),
            ),
            JsonValue::Object(members) => JsonValue::Object(
                members
                    .iter()
                    .map(|(name, member)| (name.clone(), self.without_stamps(member)))
                    .collect(),
            ),
            JsonValue::Null | JsonValue::Bool(_) | JsonValue::Number(_) | JsonValue::String(_) => {
                value.clone()
            }
        }
    }
}

fn policy_entries(payload: &JsonValue) -> Vec<&JsonValue> {
    let Some(members) = payload.as_object() else {
        return vec![payload];
    };
    members
        .values()
        .flat_map(|member| match member {
            JsonValue::Array(entries) => entries.iter().collect(),
            JsonValue::Null
            | JsonValue::Bool(_)
            | JsonValue::Number(_)
            | JsonValue::String(_)
            | JsonValue::Object(_) => vec![member],
        })
        .collect()
}

fn without_declaration(payload: &JsonValue, field: &str) -> JsonValue {
    let Some(members) = payload.as_object() else {
        return payload.clone();
    };
    JsonValue::Object(
        members
            .iter()
            .filter(|(name, _)| name.as_str() != "views")
            .map(|(name, member)| {
                let kept = match (name.as_str(), member) {
                    ("properties", JsonValue::Array(items)) => JsonValue::Array(
                        items
                            .iter()
                            .filter(|item| v2_json_str(item, "id") != Some(field))
                            .cloned()
                            .collect(),
                    ),
                    ("properties", JsonValue::Object(items)) => JsonValue::Object(
                        items
                            .iter()
                            .filter(|(id, _)| id.as_str() != field)
                            .map(|(id, item)| (id.clone(), item.clone()))
                            .collect(),
                    ),
                    _ => without_declaration(member, field),
                };
                (name.clone(), kept)
            })
            .collect(),
    )
}

fn names_field(text: &str, field: &str) -> bool {
    text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .any(|part| part == field)
}

fn mentions(value: &JsonValue, field: &str) -> bool {
    any_string(value, &mut |text| names_field(text, field))
}

fn crosses_link(value: &JsonValue, field: &str) -> bool {
    match value {
        JsonValue::Array(items) => items.iter().any(|item| crosses_link(item, field)),
        JsonValue::Object(members) => {
            (matches!(members.get("hops"), Some(JsonValue::Array(hops)) if !hops.is_empty())
                && mentions(value, field))
                || members.values().any(|member| crosses_link(member, field))
        }
        JsonValue::Null | JsonValue::Bool(_) | JsonValue::Number(_) | JsonValue::String(_) => false,
    }
}

fn any_string(value: &JsonValue, found: &mut impl FnMut(&str) -> bool) -> bool {
    match value {
        JsonValue::String(text) => found(text),
        JsonValue::Array(items) => items.iter().any(|item| any_string(item, found)),
        JsonValue::Object(members) => members
            .iter()
            .any(|(name, member)| found(name) || any_string(member, found)),
        JsonValue::Null | JsonValue::Bool(_) | JsonValue::Number(_) => false,
    }
}
