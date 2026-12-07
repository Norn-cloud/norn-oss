//! Canonical keys and values of owned-row manifests.

use norn_ir::Decimal;

use super::{ActionRefusal, DecisionRefusal, FactKey, JsonObject, JsonValue};
use crate::action_commit::owned_rows_manifest_key;

pub(super) fn manifest_corrupt<X>(parent: &FactKey, collection_id: &str) -> ActionRefusal<X> {
    ActionRefusal::Decision(DecisionRefusal::InvalidOutput {
        reason: format!(
            "owned-row manifest for {parent} collection {collection_id:?} is malformed"
        ),
    })
}

pub(super) fn integer_equals(value: Option<&JsonValue>, expected: usize) -> bool {
    value
        .and_then(JsonValue::as_i64)
        .and_then(|integer| usize::try_from(integer).ok())
        == Some(expected)
}

pub(super) fn decimal_value(value: usize) -> Result<JsonValue, String> {
    let text = value.to_string();
    Decimal::parse(&text)
        .map(JsonValue::Number)
        .map_err(|error| error.to_string())
}

pub(super) fn owned_manifest_key<X>(
    parent: &FactKey,
    collection_id: &str,
) -> Result<FactKey, ActionRefusal<X>> {
    owned_rows_manifest_key(parent, collection_id).map_err(|error| {
        ActionRefusal::Decision(DecisionRefusal::InvalidOutput {
            reason: format!("owned-row manifest key could not be derived: {error}"),
        })
    })
}

pub(super) fn manifest_values(
    parent: &FactKey,
    collection_id: &str,
    row_ids: &[String],
) -> JsonObject {
    JsonObject::from([
        (
            "parentType".to_owned(),
            JsonValue::String(parent.object_type.as_str().to_owned()),
        ),
        (
            "parentKey".to_owned(),
            JsonValue::String(parent.key.clone()),
        ),
        (
            "collectionId".to_owned(),
            JsonValue::String(collection_id.to_owned()),
        ),
        (
            "rowIds".to_owned(),
            JsonValue::Array(row_ids.iter().cloned().map(JsonValue::String).collect()),
        ),
    ])
}
