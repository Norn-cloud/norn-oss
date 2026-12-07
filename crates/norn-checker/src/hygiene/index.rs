//! Shared declaration and reference indexes over the IR's canonical payload slots.

use std::borrow::Borrow;
use std::collections::BTreeSet;

use norn_ir::{ArtifactEnvelope, ArtifactKind, JsonValue};

use crate::Span;

pub(super) fn has<T: Ord + Borrow<Q>, Q: Ord + ?Sized>(set: &BTreeSet<T>, key: &Q) -> bool {
    set.contains(key)
}

pub(super) fn get<'a>(value: &'a JsonValue, key: &str) -> Option<&'a JsonValue> {
    value.as_object()?.get(key)
}

pub(super) fn string<'a>(value: &'a JsonValue, key: &str) -> Option<&'a str> {
    get(value, key)?.as_string()
}

pub(super) fn items<'a>(value: &'a JsonValue, key: &str) -> &'a [JsonValue] {
    get(value, key)
        .and_then(JsonValue::as_array)
        .unwrap_or_default()
}

pub(super) fn members(value: &JsonValue) -> impl Iterator<Item = (&str, &JsonValue)> {
    value
        .as_object()
        .into_iter()
        .flatten()
        .map(|(key, value)| (key.as_str(), value))
}

pub(super) fn flag(value: &JsonValue, key: &str) -> bool {
    matches!(get(value, key), Some(JsonValue::Bool(true)))
}

pub(super) fn pointer(base: &str, key: &str) -> Span {
    let escaped = key.replace('~', "~0").replace('/', "~1");
    Span::pointer(format!("{base}/{escaped}"))
}

pub(super) fn visit(value: &JsonValue, f: &mut impl FnMut(&JsonValue)) {
    let mut pending = vec![value];
    while let Some(node) = pending.pop() {
        f(node);
        match node {
            JsonValue::Object(object) => pending.extend(object.values()),
            JsonValue::Array(array) => pending.extend(array),
            JsonValue::Null | JsonValue::Bool(_) | JsonValue::Number(_) | JsonValue::String(_) => {}
        }
    }
}

pub(super) struct Document<'a> {
    pub id: &'a str,
    pub kind: ArtifactKind,
    pub artifact: &'a ArtifactEnvelope,
    pub payload: JsonValue,
}

impl Document<'_> {
    pub(super) fn object(&self) -> Option<Object<'_>> {
        if self.kind != ArtifactKind::Entity {
            return None;
        }
        let (root, path, key) = get(&self.payload, "objectType")
            .map_or((&self.payload, "/payload", "objectKind"), |root| {
                (root, "/payload/objectType", "name")
            });
        let name = string(root, key)?;
        let properties = if key == "name" {
            items(root, "properties")
                .iter()
                .enumerate()
                .filter_map(|(index, property)| {
                    Some(Property {
                        id: string(property, "id")?,
                        declaration: property,
                        path: format!("{path}/properties/{index}"),
                    })
                })
                .collect()
        } else {
            get(root, "fields")
                .into_iter()
                .flat_map(members)
                .map(|(id, field)| Property {
                    id,
                    declaration: field,
                    path: pointer("/payload/fields", id).pointer,
                })
                .collect()
        };
        Some(Object {
            name,
            root,
            path,
            properties,
        })
    }

    pub(super) fn action_id(&self) -> Option<&str> {
        (self.kind == ArtifactKind::Action)
            .then(|| string(&self.payload, "actionId"))
            .flatten()
    }

    pub(super) fn flow(&self) -> bool {
        self.kind == ArtifactKind::Rule
            && (string(&self.payload, "ruleId").is_some_and(|id| {
                id.rsplit_once('.')
                    .is_some_and(|(_, suffix)| suffix == "flow")
            }) || string(&self.payload, "kind") == Some("flow"))
    }
}

pub(super) struct Object<'a> {
    pub name: &'a str,
    pub root: &'a JsonValue,
    pub path: &'static str,
    pub properties: Vec<Property<'a>>,
}

pub(super) struct Property<'a> {
    pub id: &'a str,
    pub declaration: &'a JsonValue,
    pub path: String,
}

pub(super) struct Bundle<'a> {
    pub documents: Vec<Document<'a>>,
}

impl<'a> Bundle<'a> {
    pub(super) fn new(artifacts: &'a [ArtifactEnvelope]) -> Self {
        let mut documents: Vec<_> = artifacts
            .iter()
            .map(|artifact| Document {
                id: &artifact.artifact_id,
                kind: artifact.kind(),
                artifact,
                payload: artifact.payload.to_json_value(),
            })
            .collect();
        documents.sort_unstable_by_key(|document| (document.id, &document.artifact.version));
        Self { documents }
    }
}

/// Semantic references by slot, excluding schema, descriptions and pack membership.
/// The envelope's dependency list is handled separately by the relevant passes.
pub(super) fn references(value: &JsonValue) -> BTreeSet<&str> {
    let mut found = BTreeSet::new();
    let mut pending = vec![value];
    while let Some(node) = pending.pop() {
        match node {
            JsonValue::Object(_) => {
                for (key, value) in members(node) {
                    match key {
                        "inputSchema" | "outputSchema" | "schema" | "artifacts"
                        | "distinctFrom" | "default" | "examples" | "description" => continue,
                        "artifactId" | "entityArtifactId" | "objectType" | "objectKind"
                        | "entityKind" | "sourceType" | "targetType" | "targetObjectKind"
                        | "resourceType" | "subject" | "extends" | "implements" | "target"
                        | "connector" | "connectorId" | "toolPort" | "toolPortId" | "actionId"
                        | "action" | "actions" | "rule" | "law" | "function" | "operationId"
                        | "linkId" | "relationId" | "relation" | "flow" | "decision"
                        | "question" | "calls" => {
                            found.extend(value.as_string());
                            found.extend(
                                value
                                    .as_array()
                                    .into_iter()
                                    .flatten()
                                    .filter_map(JsonValue::as_string),
                            );
                        }
                        _ => {}
                    }
                    pending.push(value);
                }
            }
            JsonValue::Array(array) => pending.extend(array),
            JsonValue::Null | JsonValue::Bool(_) | JsonValue::Number(_) | JsonValue::String(_) => {}
        }
    }
    found
}

pub(super) fn table_rows(
    payload: &JsonValue,
) -> impl Iterator<Item = (usize, &JsonValue, usize, &JsonValue)> {
    get(payload, "graph").into_iter().flat_map(|graph| {
        items(graph, "nodes")
            .iter()
            .enumerate()
            .flat_map(|(node_index, node)| {
                get(node, "content").into_iter().flat_map(move |content| {
                    items(content, "rules")
                        .iter()
                        .enumerate()
                        .map(move |(row_index, row)| (node_index, content, row_index, row))
                })
            })
    })
}
