//! Canonical JSON Schema of a `norn test` scenario file (`norn test --schema`).

use serde_json::{Map, Value, json};

/// Canonical machine-readable JSON Schema describing a `norn test` scenario file.
pub(crate) fn scenario_json_schema() -> String {
    let schema = json!({
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "$id": "norn/test-scenario@1",
        "title": "Norn Test Scenario",
        "description": "Declarative scenario executed by `norn test` against an isolated in-memory LocalCell.",
        "type": "object",
        "additionalProperties": false,
        "required": ["name", "steps"],
        "properties": {
            "name": { "type": "string", "description": "Scenario display name." },
            "org": { "type": "string", "description": "Organization scope ID (or pass --org)." },
            "env": { "type": "string", "description": "Environment scope ID (or pass --env)." },
            "clockMs": { "type": "integer", "minimum": 0, "description": "Initial deterministic ManualClock timestamp in epoch milliseconds." },
            "pack": { "$ref": "#/$defs/pack" },
            "basePacks": {
                "type": "array",
                "items": { "type": "string" },
                "description": "Base pack paths (relative to scenario file) installed before the app pack."
            },
            "functionAuthorities": {
                "type": "array",
                "items": { "type": "string" },
                "description": "Service authorities whose Function results this test cell accepts (test mode only)."
            },
            "steps": {
                "type": "array",
                "items": { "oneOf": step_variants_schema() }
            }
        },
        "$defs": {
            "actor": {
                "type": "object",
                "additionalProperties": false,
                "required": ["userId", "roles"],
                "properties": {
                    "userId": { "type": "string" },
                    "roles": { "type": "array", "items": { "type": "string" } },
                    "represents": {
                        "type": "object", "additionalProperties": false,
                        "required": ["objectType", "key"],
                        "properties": {
                            "objectType": { "type": "string", "minLength": 1, "pattern": "\\S" },
                            "key": { "type": "string", "minLength": 1, "pattern": "\\S" }
                        }
                    },
                    "attributes": {
                        "type": "object",
                        "description": "Verified custom caller attributes (e.g. branch_code, party_id) for principalAttribute access rules.",
                        "additionalProperties": {
                            "oneOf": [
                                { "type": "string" },
                                { "type": "integer" },
                                { "type": "boolean" },
                                { "type": "array", "items": { "type": "string" } }
                            ]
                        }
                    }
                }
            },
            "pack": {
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "source": { "type": "string", "description": "Authoring .ts file or directory." },
                    "artifacts": { "type": "string", "description": "Compiled artifact JSON file or directory." }
                },
                "oneOf": one_pack_path()
            }
        }
    });
    serde_json::to_string_pretty(&schema).unwrap_or_else(|_err| "{}".to_owned())
}

fn step_variants_schema() -> Vec<Value> {
    let mut variants = definition_step_schemas();
    variants.extend(runtime_step_schemas());
    variants.push(json!({
        "type": "object", "additionalProperties": false,
        "required": ["op", "observed", "mapping"],
        "properties": {
            "op": {"const": "observation"},
            "observed": {"type": "object", "description": "Observed raw norn.raw_observation/v1 envelope; cell validates framing."},
            "mapping": {"type": "object", "additionalProperties": false,
                "required": ["mapping", "dataset", "connectorInstance", "partition", "recordedAt"],
                "properties": {"mapping": {"type":"string"}, "dataset": {"type":"string"},
                    "connectorInstance": {"type":"string"}, "partition": {"type":"string"}, "recordedAt": {"type":"string"}}},
            "replayed": {"type": "boolean"}
        }
    }));
    variants.push(json!({
        "type": "object", "additionalProperties": false,
        "required": ["op", "type", "id", "quarantined", "findingCount"],
        "properties": {"op": {"const": "assert_quarantine"}, "type": {"type":"string"},
            "id": {"type":"string"}, "actor": {"$ref": "#/$defs/actor"},
            "org": {"type":"string"}, "env": {"type":"string"},
            "quarantined": {"type":"boolean"}, "findingCount": {"type":"integer", "minimum":0}}
    }));
    variants.push(json!({
        "type":"object","additionalProperties":false,"required":["op","program","holds"],
        "properties":{"op":{"const":"assert_invariant"},"type":{"type":"string"},
            "program":crate::explore_mcp::predicate_schema(),"holds":{"type":"boolean"}}
    }));
    variants.push(connector_fault_step_schema());
    let question = step_schema(
        "question",
        &[(
            "question",
            json!({"oneOf":[{"type":"string"},{"type":"object"}]}),
        )],
        &["op", "question"],
        &[("outputContains", json!({"type":"object"}))],
    );
    let action = action_step_schema();
    variants.push(json!({"title":"fork","type":"object","additionalProperties":false,
        "required":["op","world","steps"],"properties":{"op":{"const":"fork"},"world":{"type":"string"},
        "atCommit":{"type":"integer","minimum":0},"steps":{"type":"array","minItems":1,"maxItems":256,"items":{"oneOf":[action,question]}}}}));
    variants.push(question);
    variants
}

/// Exactly one of `source` or `artifacts`, as the parser requires of `pack` and plan/apply steps.
fn one_pack_path() -> Value {
    json!([{ "required": ["source"] }, { "required": ["artifacts"] }])
}

/// A plan/apply step schema that, like the parser, takes exactly one pack path.
fn with_one_pack_path(mut step: Value) -> Value {
    if let Some(obj) = step.as_object_mut() {
        obj.insert("oneOf".to_owned(), one_pack_path());
    }
    step
}

fn definition_step_schemas() -> Vec<Value> {
    vec![
        json!({
            "title": "advance_clock",
            "type": "object",
            "additionalProperties": false,
            "required": ["op", "ms"],
            "properties": {
                "op": { "const": "advance_clock" },
                "ms": { "type": "integer", "minimum": 0 }
            }
        }),
        step_schema(
            "defs",
            &[("version", json!({ "type": "integer", "minimum": 0 }))],
            &["op"],
            &[
                ("minDefinitions", json!({ "type": "integer", "minimum": 0 })),
                ("version", json!({ "type": "integer", "minimum": 0 })),
            ],
        ),
        with_one_pack_path(step_schema(
            "plan",
            &[
                ("source", json!({ "type": "string" })),
                ("artifacts", json!({ "type": "string" })),
            ],
            &["op"],
            &[
                ("unchanged", json!({ "type": "boolean" })),
                ("baseVersion", json!({ "type": "integer", "minimum": 0 })),
                ("nextVersion", json!({ "type": "integer", "minimum": 0 })),
                (
                    "rippleIds",
                    json!({ "type": "array", "items": { "type": "string" } }),
                ),
            ],
        )),
        with_one_pack_path(step_schema(
            "apply",
            &[
                ("source", json!({ "type": "string" })),
                ("artifacts", json!({ "type": "string" })),
                (
                    "expectedVersion",
                    json!({ "type": "integer", "minimum": 0 }),
                ),
            ],
            &["op"],
            &[
                ("unchanged", json!({ "type": "boolean" })),
                (
                    "definitionsVersion",
                    json!({ "type": "integer", "minimum": 0 }),
                ),
            ],
        )),
    ]
}

fn action_step_schema() -> Value {
    step_schema(
        "action",
        &[
            ("actionId", json!({ "type": "string" })),
            ("idempotencyKey", json!({ "type": "string" })),
            ("version", json!({ "type": "integer", "minimum": 0 })),
            (
                "input",
                json!({ "description": "Action input JSON value." }),
            ),
            (
                "receiptInputs",
                json!({
                    "type": "object",
                    "additionalProperties": { "type": "string" },
                    "description": "Input field to the digest of a receipt bound by `as` in an earlier retain_function_receipt step."
                }),
            ),
            (
                "uploadInputs",
                json!({
                    "type": "object",
                    "additionalProperties": {
                        "type": "string", "pattern": "^.+\\.(uploadId|sha256|size)$"
                    },
                    "description": "Input field to an earlier upload's metadata, e.g. fixture.uploadId."
                }),
            ),
        ],
        &["op", "actionId", "idempotencyKey", "input"],
        &[
            ("assertReceipt", json!({ "type": "boolean" })),
            ("pending", json!({"type":"boolean"})),
            ("replayed", json!({ "type": "boolean" })),
            ("objectType", json!({ "type": "string" })),
            ("objectId", json!({ "type": "string" })),
            ("version", json!({ "type": "integer", "minimum": 0 })),
            ("outputContains", json!({ "type": "object" })),
            ("refusalPayload", json!({ "type": "object" })),
        ],
    )
}

fn runtime_step_schemas() -> Vec<Value> {
    vec![
        action_step_schema(),
        seed_step_schema(),
        step_schema(
            "get_object",
            &[
                ("type", json!({ "type": "string" })),
                ("id", json!({ "type": "string" })),
            ],
            &["op", "type", "id"],
            &[
                ("withheld", json!({ "type": "boolean" })),
                ("version", json!({ "type": "integer", "minimum": 0 })),
                ("fields", json!({ "type": "object" })),
            ],
        ),
        step_schema(
            "list_objects",
            &[
                ("type", json!({ "type": "string" })),
                ("limit", json!({ "type": ["integer", "string"] })),
                ("sort", json!({ "type": "string" })),
                ("filter", json!({ "type": ["string", "object"] })),
                ("after", json!({ "type": "string" })),
            ],
            &["op", "type"],
            &[
                ("count", json!({ "type": "integer", "minimum": 0 })),
                ("minCount", json!({ "type": "integer", "minimum": 0 })),
            ],
        ),
        retain_step_schema(),
        upload_step_schema(),
        reveal_step_schema(),
    ]
}

fn reveal_step_schema() -> Value {
    step_schema(
        "reveal",
        &[
            (
                "type",
                json!({ "type": "string", "description": "Qualified ObjectType name to reveal a property from." }),
            ),
            (
                "id",
                json!({ "type": "string", "description": "Primary key of the target object." }),
            ),
            (
                "property",
                json!({ "type": "string", "description": "Marked property name to reveal." }),
            ),
            (
                "purpose",
                json!({ "type": "string", "description": "Declared reveal purpose for audit logging and policy evaluation." }),
            ),
            (
                "idempotencyKey",
                json!({ "type": "string", "description": "Optional idempotency key for the reveal audit commit." }),
            ),
            (
                "expectStatus",
                json!({ "type": "integer", "minimum": 100, "maximum": 599, "description": "Expected HTTP status code (e.g. 200 or 403)." }),
            ),
            (
                "expectValue",
                json!({ "description": "Expected revealed property value when allowed." }),
            ),
            (
                "expectMarkings",
                json!({ "type": "array", "items": { "type": "string" }, "description": "Expected markings attached to the revealed property." }),
            ),
        ],
        &["op", "type", "id", "property"],
        &[],
    )
}

fn seed_step_schema() -> Value {
    let mut step = step_schema(
        "seed",
        &[
            (
                "type",
                json!({ "type": "string", "description": "Qualified ObjectType name to seed (e.g. org.OrgUnit, core.TaxonomyTerm, gov.Consent)." }),
            ),
            (
                "id",
                json!({ "type": "string", "description": "Primary key value for the seeded object (or supply it inside `values`)." }),
            ),
            (
                "idField",
                json!({ "type": "string", "description": "Optional primary key property name (defaults to the entity's declared primary key or `id`)." }),
            ),
            (
                "values",
                json!({ "type": "object", "description": "Property values written through the cell's governed upsert path." }),
            ),
            (
                "links",
                json!({
                    "description": "Optional typed links created atomically with the seeded object (array of link objects or shorthand { linkName: targetId | [targetId, ...] } map).",
                    "oneOf": [
                        {
                            "type": "array",
                            "items": {
                                "type": "object",
                                "additionalProperties": false,
                                "required": ["link", "targetId"],
                                "properties": {
                                    "link": { "type": "string" },
                                    "targetType": { "type": "string" },
                                    "targetId": { "type": "string" }
                                }
                            }
                        },
                        {
                            "type": "object",
                            "additionalProperties": {
                                "oneOf": [
                                    { "type": "string" },
                                    { "type": "array", "items": { "type": "string" } }
                                ]
                            }
                        }
                    ]
                }),
            ),
            (
                "idempotencyKey",
                json!({ "type": "string", "description": "Optional idempotency key for the governed seed commit." }),
            ),
        ],
        &["op", "type"],
        &[
            ("assertReceipt", json!({ "type": "boolean" })),
            ("replayed", json!({ "type": "boolean" })),
            ("objectType", json!({ "type": "string" })),
            ("objectId", json!({ "type": "string" })),
            ("version", json!({ "type": "integer", "minimum": 0 })),
            ("outputContains", json!({ "type": "object" })),
        ],
    );
    if let Some(props) = step.get_mut("properties").and_then(Value::as_object_mut) {
        props.remove("actor");
    }
    step
}

fn upload_step_schema() -> Value {
    let mut step = step_schema(
        "upload",
        &[
            ("fileName", json!({ "type": "string" })),
            ("contentType", json!({ "type": "string" })),
            (
                "sha256",
                json!({ "type": "string", "pattern": "^[0-9a-f]{64}$", "description": "Expected SHA-256 of the fixture bytes." }),
            ),
            (
                "text",
                json!({ "type": "string", "description": "Inline UTF-8 bytes." }),
            ),
            (
                "base64",
                json!({ "type": "string", "contentEncoding": "base64" }),
            ),
            (
                "file",
                json!({ "type": "string", "description": "Regular file relative to the scenario directory. Symlinks and parent traversal are refused." }),
            ),
            (
                "as",
                json!({ "type": "string", "minLength": 1, "description": "Bind uploadId, sha256 and size for later uploadInputs." }),
            ),
            (
                "mapping",
                json!({ "type": "string", "minLength": 1, "description": "Optional admitted Norn.mapping artifact id to ingest the verified upload bytes through." }),
            ),
            (
                "mappingSha256",
                json!({ "type": "string", "pattern": "^[0-9a-f]{64}$", "description": "Optional Norn1 semantic digest pin for `mapping`." }),
            ),
            (
                "dataset",
                json!({ "type": "string", "description": "Dataset id in the mapping's pinned source schema (required for CSV and JSON array uploads)." }),
            ),
            (
                "source",
                json!({ "type": "string", "description": "Optional source system override for upload mapping ingest." }),
            ),
            (
                "connectorInstance",
                json!({ "type": "string", "description": "Optional connector instance override for upload mapping ingest." }),
            ),
            (
                "sourceVersion",
                json!({ "type": "string", "description": "Optional source version override for upload mapping ingest." }),
            ),
            (
                "idColumn",
                json!({ "type": "string", "description": "Optional CSV column header or id supplying source_id." }),
            ),
        ],
        &["op", "fileName", "contentType", "sha256"],
        &[("outputContains", json!({ "type": "object" }))],
    );
    if let Some(obj) = step.as_object_mut() {
        obj.insert(
            "oneOf".to_owned(),
            json!([
                { "required": ["text"] }, { "required": ["base64"] }, { "required": ["file"] }
            ]),
        );
        obj.insert(
            "dependentRequired".to_owned(),
            json!({
                "mappingSha256": ["mapping"],
                "dataset": ["mapping"],
                "source": ["mapping"],
                "connectorInstance": ["mapping"],
                "sourceVersion": ["mapping"],
                "idColumn": ["mapping"],
            }),
        );
    }
    step
}

fn connector_fault_step_schema() -> Value {
    let mut step = step_schema(
        "connector_fault",
        &[
            ("commandId", json!({ "type": "string" })),
            (
                "fault",
                json!({ "enum": ["commitThenTimeout", "timeout_unknown", "duplicateDelivery", "reorder", "staleGenerationAck"] }),
            ),
            ("payload", json!({ "type": "object" })),
            ("result", json!({ "type": "object" })),
        ],
        &["op", "commandId", "fault"],
        &[
            ("remoteEffects", json!({ "type": "integer", "minimum": 0 })),
            (
                "localSettlements",
                json!({ "type": "integer", "minimum": 0 }),
            ),
        ],
    );
    if let Some(props) = step.get_mut("properties").and_then(Value::as_object_mut) {
        props.remove("actor");
        props.remove("org");
        props.remove("env");
        if let Some(exp) = props
            .get_mut("expect")
            .and_then(|v| v.get_mut("properties"))
            .and_then(Value::as_object_mut)
        {
            exp.remove("diagnosticCode");
        }
    }
    step
}

fn retain_step_schema() -> Value {
    let mut step = step_schema(
        "retain_function_receipt",
        &[
            (
                "as",
                json!({ "type": "string", "description": "Bind the retained receipt digest for later `receiptInputs`." }),
            ),
            ("commandId", json!({ "type": "string" })),
            ("runId", json!({ "type": "string" })),
            (
                "authority",
                json!({ "type": "string", "description": "Service authority the Function command runs under." }),
            ),
            (
                "manifest",
                json!({ "type": "string", "pattern": "^sha256:[0-9a-f]{64}$" }),
            ),
            ("inputs", json!({ "type": "object" })),
            (
                "pins",
                json!({
                    "type": "array",
                    "items": {
                        "type": "object",
                        "additionalProperties": false,
                        "required": ["type", "id"],
                        "properties": { "type": { "type": "string" }, "id": { "type": "string" } }
                    }
                }),
            ),
            ("deadlineMs", json!({ "type": "integer", "minimum": 0 })),
            (
                "result",
                json!({ "type": "object", "description": "Summary the test-mode fixture executor reports and signs." }),
            ),
            (
                "fault",
                json!({ "enum": ["tampered", "forged", "inputsDiffer", "otherDispatch"] }),
            ),
        ],
        &["op", "commandId", "authority", "manifest", "result"],
        &[],
    );
    if let Some(props) = step.get_mut("properties").and_then(Value::as_object_mut) {
        props.remove("actor");
        props.remove("org");
        props.remove("env");
    }
    step
}

fn step_schema(
    op: &str,
    extra_props: &[(&str, Value)],
    required: &[&str],
    extra_expect: &[(&str, Value)],
) -> Value {
    let mut expect_props = Map::new();
    expect_props.insert("ok".to_owned(), json!({ "type": "boolean" }));
    expect_props.insert("refusalCode".to_owned(), json!({ "type": "string" }));
    expect_props.insert("diagnosticCode".to_owned(), json!({ "type": "string" }));
    for (key, schema) in extra_expect {
        expect_props.insert((*key).to_owned(), schema.clone());
    }
    let mut props = Map::new();
    props.insert("op".to_owned(), json!({ "const": op }));
    props.insert("actor".to_owned(), json!({ "$ref": "#/$defs/actor" }));
    props.insert("org".to_owned(), json!({ "type": "string" }));
    props.insert("env".to_owned(), json!({ "type": "string" }));
    for (key, schema) in extra_props {
        props.insert((*key).to_owned(), schema.clone());
    }
    props.insert(
        "expect".to_owned(),
        json!({
            "type": "object",
            "additionalProperties": false,
            "properties": expect_props
        }),
    );
    json!({
        "title": op,
        "type": "object",
        "additionalProperties": false,
        "required": required,
        "properties": props
    })
}
