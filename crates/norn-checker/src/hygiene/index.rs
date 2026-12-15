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
        .map(|(k, v)| (k.as_str(), v))
}

pub(super) fn flag(value: &JsonValue, key: &str) -> bool {
    matches!(get(value, key), Some(JsonValue::Bool(true)))
}

pub(super) fn pointer(base: &str, key: &str) -> Span {
    Span::pointer(format!(
        "{base}/{}",
        key.replace('~', "~0").replace('/', "~1")
    ))
}

pub(super) fn visit(value: &JsonValue, f: &mut impl FnMut(&JsonValue)) {
    let mut pending = vec![value];
    while let Some(node) = pending.pop() {
        f(node);
        match node {
            JsonValue::Object(obj) => pending.extend(obj.values()),
            JsonValue::Array(arr) => pending.extend(arr),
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
            .map_or((&self.payload, "/payload", "objectKind"), |r| {
                (r, "/payload/objectType", "name")
            });
        let name = string(root, key)?;
        let properties = if key == "name" {
            items(root, "properties")
                .iter()
                .enumerate()
                .filter_map(|(i, p)| {
                    Some(Property {
                        id: string(p, "id")?,
                        declaration: p,
                        path: format!("{path}/properties/{i}"),
                    })
                })
                .collect()
        } else {
            get(root, "fields")
                .into_iter()
                .flat_map(members)
                .map(|(id, f)| Property {
                    id,
                    declaration: f,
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
            && (string(&self.payload, "ruleId")
                .is_some_and(|id| id.rsplit_once('.').is_some_and(|(_, s)| s == "flow"))
                || string(&self.payload, "kind") == Some("flow"))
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
            .map(|a| Document {
                id: &a.artifact_id,
                kind: a.kind(),
                artifact: a,
                payload: a.payload.to_json_value(),
            })
            .collect();
        documents.sort_unstable_by_key(|d| (d.id, &d.artifact.version));
        Self { documents }
    }
}

pub(super) fn references(value: &JsonValue) -> BTreeSet<&str> {
    let mut found = BTreeSet::new();
    let mut pending = vec![value];
    while let Some(node) = pending.pop() {
        match node {
            JsonValue::Object(_) => {
                for (key, val) in members(node) {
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
                            found.extend(val.as_string());
                            found.extend(
                                val.as_array()
                                    .into_iter()
                                    .flatten()
                                    .filter_map(JsonValue::as_string),
                            );
                        }
                        _ => {}
                    }
                    pending.push(val);
                }
            }
            JsonValue::Array(arr) => pending.extend(arr),
            JsonValue::Null | JsonValue::Bool(_) | JsonValue::Number(_) | JsonValue::String(_) => {}
        }
    }
    found
}

pub(super) fn table_rows(
    payload: &JsonValue,
) -> impl Iterator<Item = (usize, &JsonValue, usize, &JsonValue)> {
    get(payload, "graph").into_iter().flat_map(|g| {
        items(g, "nodes").iter().enumerate().flat_map(|(ni, node)| {
            get(node, "content").into_iter().flat_map(move |content| {
                items(content, "rules")
                    .iter()
                    .enumerate()
                    .map(move |(ri, row)| (ni, content, ri, row))
            })
        })
    })
}
