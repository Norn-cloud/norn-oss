//! PRINCIPAL-INPUT-1: a synthetic review pack, shared by the hosted
//! cell tests and the `norn dev` tests. A document is recorded, then approved
//! by an action whose pinned decision writes `confirmed = principal.isAdmin`.
use serde_json::{Value, json};

pub(crate) const DOCUMENT: &str = "review.Document";
pub(crate) const APPROVE: &str = "review.document.approve";

pub(crate) fn review_artifact(
    kind: &str,
    id: &str,
    version: &str,
    dependencies: &Value,
    payload: &Value,
) -> Value {
    json!({ "artifactId": id, "dependencies": dependencies, "irVersion": "0.1", "kind": kind,
        "lifecycle": "active", "name": id, "namespace": "review", "payload": payload,
        "provenance": { "source": "system", "sourcePath": "tests/support/review_pack.rs" },
        "scope": {}, "version": version })
}

/// The document type and the access policy, with `catalog` as its principal
/// attribute catalog, and the action that records a document.
pub(crate) fn review_base(catalog: &Value) -> Vec<Value> {
    let entity = json!({ "entityVersion": "2.0", "objectType": {
        "identity": [{ "name": "primary", "properties": ["id"] }],
        "name": DOCUMENT,
        "properties": [
            { "id": "id", "type": { "kind": "text" } },
            { "id": "owner", "type": { "kind": "text" } },
            { "id": "confirmed", "type": { "kind": "boolean" }, "default": false },
            { "id": "status", "type": { "kind": "enum",
                "values": [{ "value": "draft" }, { "value": "approved" }] }, "default": "draft" }
        ],
        "lifecycles": [{ "property": "status", "initial": ["draft"], "terminal": ["approved"],
            "transitions": [{ "id": "approve", "from": ["draft"], "to": "approved" }] }] } });
    let policy = json!({ "accessVersion": "0.1", "policyId": "review.access",
        "rules": [{ "ruleId": "staff", "actions": ["review.document.record", APPROVE, "norn.read"],
            "resourceType": DOCUMENT, "scope": { "dimensions": ["org", "environment"] },
            "allOf": [{ "role": { "anyOf": ["member", "admin", "owner"] } }] }],
        "principalCatalog": catalog });
    let record = json!({ "actionId": "review.document.record", "title": "Record a document",
        "description": "Record a document for review.",
        "scopeRequired": ["orgId", "environmentId"], "idempotent": true, "ledgered": true,
        "access": { "artifactId": "review.access.policy", "version": "0.1.0" },
        "inputSchema": { "type": "object", "additionalProperties": false,
            "required": ["id", "owner"],
            "properties": { "id": { "type": "string", "title": "Document number" },
                "owner": { "type": "string", "title": "Owner" } } },
        "outputSchema": { "type": "object", "additionalProperties": false, "required": ["id"],
            "properties": { "id": { "type": "string" } } },
        "effectProgram": { "kind": "upsert_input_object", "entityArtifactId": "review.Document.entity",
            "entityArtifactVersion": "0.1.0", "objectKind": DOCUMENT, "objectIdField": "id" },
        "writes": [{ "change": "created", "entityKind": DOCUMENT },
            { "change": "modified", "entityKind": DOCUMENT }] });
    vec![
        review_artifact(
            "entity",
            "review.Document.entity",
            "0.1.0",
            &json!([]),
            &entity,
        ),
        review_artifact(
            "policy",
            "review.access.policy",
            "0.1.0",
            &json!([]),
            &policy,
        ),
        review_artifact(
            "action",
            "review.document.record.action",
            "0.1.0",
            &json!([]),
            &record,
        ),
    ]
}

pub(crate) fn admin_role() -> Value {
    json!([{ "name": "admin", "type": "bool", "source": { "kind": "role" } }])
}

/// The approval action at `version`, pinning the decision at `rule` if any.
pub(crate) fn approve_action(version: &str, rule: Option<&str>) -> Value {
    let mut payload = json!({ "actionId": APPROVE, "title": "Approve a document",
        "description": "Approve a recorded document.",
        "scopeRequired": ["orgId", "environmentId"], "idempotent": true, "ledgered": true,
        "access": { "artifactId": "review.access.policy", "version": "0.1.0" },
        "inputSchema": { "type": "object", "additionalProperties": false, "required": ["id"],
            "properties": { "id": { "type": "string", "title": "Document number" } } },
        "outputSchema": { "type": "object", "additionalProperties": false, "required": ["id"],
            "properties": { "id": { "type": "string" } } },
        "effectProgram": { "kind": "fire_transition", "entityArtifactId": "review.Document.entity",
            "entityArtifactVersion": "0.1.0", "objectKind": DOCUMENT, "objectIdField": "id",
            "lifecycle": "status", "transition": "approve" },
        "writes": [{ "change": "modified", "entityKind": DOCUMENT }] });
    let mut dependencies = json!([]);
    if let Some(rule) = rule {
        payload["synchronousRule"] =
            json!({ "artifactId": "review.approval.decide.rule", "version": rule });
        dependencies = json!([{ "artifactId": "review.approval.decide.rule", "kind": "rule",
            "required": true, "version": rule }]);
    }
    review_artifact(
        "action",
        "review.document.approve.action",
        version,
        &dependencies,
        &payload,
    )
}
