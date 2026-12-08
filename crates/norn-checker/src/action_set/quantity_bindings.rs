//! Resolve posting templates and their action input bindings.
use super::{ActionRoot, ArtifactEnvelope, Diagnostic, JsonObject, JsonValue, codes, finding};

pub(super) fn input_schema_field_required(schema: &JsonObject, field: &str) -> bool {
    schema
        .get("required")
        .and_then(JsonValue::as_array)
        .is_some_and(|required| {
            required
                .iter()
                .any(|required| required.as_string() == Some(field))
        })
}

pub(super) fn input_schema_field_is_string(schema: &JsonObject, field: &str) -> bool {
    schema
        .get("properties")
        .and_then(JsonValue::as_object)
        .and_then(|properties| properties.get(field))
        .and_then(JsonValue::as_object)
        .and_then(|property| property.get("type"))
        .and_then(JsonValue::as_string)
        == Some("string")
}

pub(super) fn input_schema_field_is_string_array(schema: &JsonObject, field: &str) -> bool {
    let Some(property) = schema
        .get("properties")
        .and_then(JsonValue::as_object)
        .and_then(|properties| properties.get(field))
        .and_then(JsonValue::as_object)
    else {
        return false;
    };
    property.get("type").and_then(JsonValue::as_string) == Some("array")
        && property
            .get("items")
            .and_then(JsonValue::as_object)
            .and_then(|items| items.get("type"))
            .and_then(JsonValue::as_string)
            == Some("string")
}

pub(super) fn posting_template_finding(
    artifact: &ArtifactEnvelope,
    root: &ActionRoot,
    artifacts: &[ArtifactEnvelope],
    base: &[ArtifactEnvelope],
) -> Option<Diagnostic> {
    let effect = root.quantity_effect.as_ref()?;
    let norn_ir::ActionQuantityOperation::Post {
        template_id,
        parameters,
        ..
    } = &effect.operation
    else {
        return None;
    };
    let declaration = artifacts.iter().chain(base).find(|a| {
        a.artifact_id == effect.ledger_id
            && crate::scope_conflict(&artifact.scope, &a.scope).is_none()
    });
    let matches = declaration
        .and_then(|a| {
            crate::quantity_ledger::bound_declaration(a, artifacts, base)
                .ok()
                .flatten()
        })
        .is_some_and(|root| {
            root.ledger
                .templates
                .iter()
                .find(|t| t.template_id == *template_id)
                .is_some_and(|t| {
                    t.parameters.len() == parameters.len()
                        && t.parameters.iter().all(|p| {
                            parameters
                                .get(&p.parameter_id)
                                .is_some_and(|b| b.scale.0 == u64::from(p.scale))
                        })
                })
        });
    (!matches).then(|| {
        finding(
            codes::QUANTITY_EFFECT,
            "direct posting must bind every parameter at the scale of the visible ledger template"
                .to_owned(),
            artifact,
            "/payload/quantityEffect/operation",
        )
    })
}
