//! Read-only fast-path checks for `RuleIR` v2 layout extraction and canonical byte reuse.

use std::borrow::Cow;
use std::collections::BTreeSet;

use norn_ir::{ArtifactEnvelope, Decimal, JsonValue, RULE_IR_V2_VERSION, RuntimeValue};

use crate::Diagnostic;

pub(crate) fn prepare_artifact_source_ref(
    source: &RuntimeValue,
) -> Result<(ArtifactEnvelope, Vec<u8>, bool), Vec<Diagnostic>> {
    let semantic_source = if has_rule_v2_graph(source) && runtime_rule_needs_extraction(source) {
        let mut owned = source.clone();
        let _layout =
            super::extract_inline_layout_in_place(&mut owned).map_err(|diag| vec![diag])?;
        Cow::Owned(owned)
    } else {
        Cow::Borrowed(source)
    };
    let (artifact, bytes) = decode_canonical_runtime_source(&semantic_source)?;
    let reusable = can_reuse_source_canonical_bytes(&semantic_source);
    Ok((artifact, bytes, reusable))
}

pub(super) fn decode_canonical_runtime_source(
    semantic_source: &RuntimeValue,
) -> Result<(ArtifactEnvelope, Vec<u8>), Vec<Diagnostic>> {
    let bytes = semantic_source.canonical_json().map_err(|error| {
        vec![super::invalid_source_diagnostic(
            None,
            &format!("normalized artifact source cannot be canonicalized: {error}"),
        )]
    })?;
    let document = serde_json::from_slice::<serde_json::Value>(&bytes).map_err(|error| {
        vec![super::invalid_source_diagnostic(
            None,
            &format!("normalized artifact source cannot be decoded: {error}"),
        )]
    })?;
    let artifact = crate::decode_artifact_json(&document).map_err(|legacy| {
        legacy
            .into_iter()
            .map(|diagnostic| Diagnostic::from_legacy_in(diagnostic, &document))
            .collect::<Vec<_>>()
    })?;
    Ok((artifact, bytes))
}

pub(super) trait GraphValue: Sized {
    fn as_str_val(&self) -> Option<&str>;
    fn as_array_val(&self) -> Option<&[Self]>;
    fn field(&self, key: &str) -> Option<&Self>;
    fn has_field(&self, key: &str) -> bool {
        self.field(key).is_some()
    }
    fn is_object_val(&self) -> bool;
}

impl GraphValue for RuntimeValue {
    fn as_str_val(&self) -> Option<&str> {
        self.as_str()
    }
    fn as_array_val(&self) -> Option<&[Self]> {
        match self {
            Self::Array(items) => Some(items),
            Self::Null | Self::Bool(_) | Self::Number(_) | Self::String(_) | Self::Object(_) => {
                None
            }
        }
    }
    fn field(&self, key: &str) -> Option<&Self> {
        self.as_object().and_then(|object| object.get(key))
    }
    fn is_object_val(&self) -> bool {
        self.as_object().is_some()
    }
}

impl GraphValue for JsonValue {
    fn as_str_val(&self) -> Option<&str> {
        self.as_string()
    }
    fn as_array_val(&self) -> Option<&[Self]> {
        self.as_array()
    }
    fn field(&self, key: &str) -> Option<&Self> {
        self.as_object().and_then(|object| object.get(key))
    }
    fn is_object_val(&self) -> bool {
        self.as_object().is_some()
    }
}

pub(super) fn has_rule_v2_graph(artifact: &RuntimeValue) -> bool {
    let Some(envelope) = artifact.as_object() else {
        return false;
    };
    envelope.get("kind").and_then(RuntimeValue::as_str) == Some("rule")
        && envelope
            .get("artifactId")
            .and_then(RuntimeValue::as_str)
            .is_some()
        && envelope
            .get("payload")
            .and_then(RuntimeValue::as_object)
            .is_some_and(|payload| {
                payload.get("ruleVersion").and_then(RuntimeValue::as_str)
                    == Some(RULE_IR_V2_VERSION)
                    && payload
                        .get("graph")
                        .and_then(RuntimeValue::as_object)
                        .is_some()
            })
}

pub(super) fn runtime_rule_needs_extraction(artifact: &RuntimeValue) -> bool {
    artifact
        .field("payload")
        .and_then(|payload| payload.field("graph"))
        .is_some_and(graph_needs_extraction)
}

pub(super) fn json_rule_graph_needs_extraction(graph: &JsonValue) -> bool {
    !json_numbers_representable(graph) || graph_needs_extraction(graph)
}

fn graph_needs_extraction<V: GraphValue>(graph: &V) -> bool {
    if !graph.is_object_val() {
        return false;
    }
    if graph.has_field("settings") || graph.has_field("viewport") {
        return true;
    }
    if let Some(nodes) = graph.field("nodes").and_then(V::as_array_val) {
        let mut seen_nodes = BTreeSet::new();
        for node in nodes {
            let Some(node_id) = node.field("id").and_then(V::as_str_val) else {
                continue;
            };
            if !seen_nodes.insert(node_id)
                || node.has_field("position")
                || node.has_field("description")
                || node.has_field("folded")
            {
                return true;
            }
            if let Some(content) = node.field("content")
                && content_needs_extraction(content)
            {
                return true;
            }
        }
    }
    if let Some(edges) = graph.field("edges").and_then(V::as_array_val) {
        let mut seen_edges = BTreeSet::new();
        for edge in edges {
            let Some(edge_id) = edge.field("id").and_then(V::as_str_val) else {
                continue;
            };
            if !seen_edges.insert(edge_id)
                || edge.has_field("name")
                || edge.has_field("targetHandle")
                || edge.has_field("type")
            {
                return true;
            }
        }
    }
    false
}

fn content_needs_extraction<V: GraphValue>(content: &V) -> bool {
    if let Some(rows) = content.field("rules").and_then(V::as_array_val) {
        let mut seen_rows = BTreeSet::new();
        for row in rows {
            if let Some(row_id) = row.field("_id").and_then(V::as_str_val)
                && !seen_rows.insert(row_id)
            {
                return true;
            }
        }
    }
    let mut seen_columns = BTreeSet::new();
    for collection in ["inputs", "outputs"] {
        if let Some(columns) = content.field(collection).and_then(V::as_array_val) {
            for column in columns {
                let Some(col_id) = column.field("id").and_then(V::as_str_val) else {
                    continue;
                };
                if !seen_columns.insert(col_id) || column.has_field("width") {
                    return true;
                }
            }
        }
    }
    false
}

fn json_numbers_representable(value: &JsonValue) -> bool {
    match value {
        JsonValue::Null | JsonValue::Bool(_) | JsonValue::String(_) => true,
        JsonValue::Number(number) => Decimal::from_f64_shortest(*number).is_ok(),
        JsonValue::Array(items) => items.iter().all(json_numbers_representable),
        JsonValue::Object(entries) => entries.values().all(json_numbers_representable),
    }
}

pub(super) fn can_reuse_source_canonical_bytes(source: &RuntimeValue) -> bool {
    const ENVELOPE_KEYS: [&str; 11] = [
        "irVersion",
        "artifactId",
        "kind",
        "namespace",
        "name",
        "version",
        "lifecycle",
        "scope",
        "dependencies",
        "provenance",
        "payload",
    ];
    const SCOPE_KEYS: [&str; 5] = [
        "orgId",
        "tenantId",
        "workspaceId",
        "environmentId",
        "businessUnitId",
    ];
    const PROVENANCE_OPTIONAL_KEYS: [&str; 3] = ["sourcePath", "actorId", "createdAt"];
    let Some(envelope) = source.as_object() else {
        return false;
    };
    if envelope.len() != ENVELOPE_KEYS.len()
        || !ENVELOPE_KEYS.iter().all(|key| envelope.contains_key(*key))
    {
        return false;
    }
    let Some(scope) = envelope.get("scope").and_then(RuntimeValue::as_object) else {
        return false;
    };
    if !scope
        .iter()
        .all(|(k, v)| SCOPE_KEYS.contains(&k.as_str()) && v.as_str().is_some())
    {
        return false;
    }
    let Some(provenance) = envelope.get("provenance").and_then(RuntimeValue::as_object) else {
        return false;
    };
    if provenance
        .get("source")
        .and_then(RuntimeValue::as_str)
        .is_none()
        || !provenance.iter().all(|(k, v)| {
            (k == "source" || PROVENANCE_OPTIONAL_KEYS.contains(&k.as_str()))
                && v.as_str().is_some()
        })
    {
        return false;
    }
    let Some(RuntimeValue::Array(dependencies)) = envelope.get("dependencies") else {
        return false;
    };
    if !dependencies.iter().all(|dep| {
        let Some(obj) = dep.as_object() else {
            return false;
        };
        obj.len() == 4
            && obj
                .get("artifactId")
                .and_then(RuntimeValue::as_str)
                .is_some()
            && obj.get("kind").and_then(RuntimeValue::as_str).is_some()
            && obj
                .get("version")
                .is_some_and(|v| v.is_null() || v.as_str().is_some())
            && obj
                .get("required")
                .and_then(RuntimeValue::as_bool)
                .is_some()
    }) {
        return false;
    }
    envelope.get("payload").is_some_and(|payload| {
        payload.as_object().is_some() && runtime_numbers_exact_in_f64(payload)
    })
}

fn runtime_numbers_exact_in_f64(value: &RuntimeValue) -> bool {
    const MAX_EXACT_F64_INT: u64 = 1_u64 << 53;
    match value {
        RuntimeValue::Null | RuntimeValue::Bool(_) | RuntimeValue::String(_) => true,
        RuntimeValue::Number(decimal) => {
            decimal.is_integer()
                && value
                    .as_i64()
                    .is_some_and(|n| n.unsigned_abs() < MAX_EXACT_F64_INT)
        }
        RuntimeValue::Array(items) => items.iter().all(runtime_numbers_exact_in_f64),
        RuntimeValue::Object(entries) => entries.values().all(runtime_numbers_exact_in_f64),
    }
}
