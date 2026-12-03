//! Security regression suite: extension, supertype, interface, and shared
//! property-type scope isolation across every admission consumer.

use crate::checker_fixture::check_set;
use crate::ir_fixture as ir;
use std::collections::BTreeSet;

use norn_checker::artifact_set::codes::INCOMPATIBLE_SCOPE;
use norn_checker::{Diagnostic, EntityArtifactSetContext, check_artifact_set_entity_model};
use norn_ir::{ArtifactEnvelope, PropertyTypeName};
use serde_json::{Value, json};

pub(crate) type TestResult = Result<(), Box<dyn std::error::Error>>;

pub(crate) const SCOPE_DIMENSIONS: [&str; 5] = [
    "orgId",
    "tenantId",
    "workspaceId",
    "environmentId",
    "businessUnitId",
];

pub(crate) fn decode(value: Value) -> Result<ArtifactEnvelope, Box<dyn std::error::Error>> {
    Ok(serde_json::from_value(value)?)
}

pub(crate) fn envelope(
    id: &str,
    kind: &str,
    scope: &Value,
    dependencies: &Value,
    payload: &Value,
) -> Result<ArtifactEnvelope, Box<dyn std::error::Error>> {
    let namespace = id.split('.').next().unwrap_or("shop");
    decode(
        ir::Envelope::draft(id, kind, namespace, id, "1.0.0")
            .scoped(json!(scope))
            .authored(None)
            .depending_on(json!(dependencies))
            .payload(json!(payload)),
    )
}

pub(crate) fn base_sku(scope: &Value) -> Result<ArtifactEnvelope, Box<dyn std::error::Error>> {
    envelope(
        "retail.Sku.entity",
        "entity",
        scope,
        &json!([]),
        &ir::entity(json!({
            "name": "retail.Sku",
            "properties": [
                ir::primitive_property("sku_code", "text"),
                ir::primitive_property("title", "text"),
                ir::property("unit_price", json!({
                        "kind": "decimal",
                        "scale": 2,
                        "additivity": { "kind": "additive" }
                    })),
                {
                    "id": "status",
                    "type": ir::enum_type(&["draft", "active"]),
                    "default": "draft"
                }
            ],
            "identity": [ir::object_type("primary", json!(["sku_code"]))],
            "lifecycles": [ir::lifecycle("status", &["draft"], &["active"], json!([ir::transition("activate", &["draft"], "active")]))]
        })),
    )
}

pub(crate) fn partner_entity(
    scope: &Value,
) -> Result<ArtifactEnvelope, Box<dyn std::error::Error>> {
    envelope(
        "retail.Partner.entity",
        "entity",
        scope,
        &json!([]),
        &ir::entity(json!({
            "name": "retail.Partner",
            "properties": [ir::primitive_property("code", "text")],
            "identity": [ir::object_type("primary", json!(["code"]))]
        })),
    )
}

pub(crate) fn sku_extension(
    id: &str,
    scope: &Value,
) -> Result<ArtifactEnvelope, Box<dyn std::error::Error>> {
    envelope(
        id,
        "entity",
        scope,
        &json!([]),
        &ir::entity_extension(json!({
            "namespace": "acme",
            "target": "retail.Sku",
            "properties": [
                {
                    "id": "acme__secret_tag",
                    "type": { "kind": "text" },
                    "constraints": { "nullable": true }
                },
                {
                    "id": "acme__secret_amount",
                    "type": {
                        "kind": "decimal",
                        "scale": 2,
                        "additivity": { "kind": "additive" }
                    },
                    "constraints": { "nullable": false },
                    "default": "0.00"
                },
                {
                    "id": "acme__secret_tier",
                    "type": ir::enum_type(&["gold", "silver"]),
                    "default": "silver"
                }
            ],
            "links": [ir::link("acme__secret_partner", "retail.Partner", "one", "many")]
        })),
    )
}

pub(crate) fn check_entities(
    candidates: &[ArtifactEnvelope],
    base: &[ArtifactEnvelope],
) -> Vec<Diagnostic> {
    let registry = BTreeSet::<PropertyTypeName>::new();
    check_artifact_set_entity_model(
        candidates,
        &EntityArtifactSetContext {
            registry: &registry,
            base,
            tenant: None,
        },
    )
}

pub(crate) fn errors_for<'a>(findings: &'a [Diagnostic], artifact_id: &str) -> Vec<&'a Diagnostic> {
    findings
        .iter()
        .filter(|d| d.is_error() && d.artifact_id.as_deref() == Some(artifact_id))
        .collect()
}

pub(crate) fn assert_refused(findings: &[Diagnostic], artifact_id: &str, context: &str) {
    let errors = errors_for(findings, artifact_id);
    assert!(
        !errors.is_empty(),
        "{context}: expected refusal for {artifact_id}, got: {findings:#?}"
    );
}

pub(crate) fn assert_admitted(findings: &[Diagnostic], artifact_id: &str, context: &str) {
    let errors = errors_for(findings, artifact_id);
    assert!(
        errors.is_empty(),
        "{context}: expected clean admission for {artifact_id}, got: {errors:#?}"
    );
}

pub(crate) fn has_scope_error(findings: &[Diagnostic], artifact_id: &str) -> bool {
    errors_for(findings, artifact_id)
        .iter()
        .any(|d| d.code.as_str() == INCOMPATIBLE_SCOPE)
}

pub(crate) fn scope_with(dim: &str, value: &str) -> Value {
    let mut map = serde_json::Map::new();
    map.insert(dim.to_owned(), json!(value));
    Value::Object(map)
}

fn subtype(
    id: &str,
    name: &str,
    scope: &Value,
) -> Result<ArtifactEnvelope, Box<dyn std::error::Error>> {
    envelope(
        id,
        "entity",
        scope,
        &json!([]),
        &ir::entity(json!({ "name": name, "extends": "retail.Sku", "properties": [] })),
    )
}

fn reader_action(id: &str, scope: &Value) -> Result<ArtifactEnvelope, Box<dyn std::error::Error>> {
    envelope(
        id,
        "action",
        scope,
        &json!([]),
        &json!({
            "actionId": id,
            "scopeRequired": ["orgId", "environmentId"],
            "idempotent": true,
            "ledgered": true,
            "inputSchema": ir::closed_schema(json!({
                    "sku_code": { "type": "string" },
                    "partner_id": { "type": "string" }
                }), &["sku_code", "partner_id"]),
            "outputSchema": ir::empty_schema(),
            "effectProgram": {
                "kind": "upsert_input_object",
                "objectKind": "retail.Sku",
                "objectIdField": "sku_code",
                "entityArtifactId": "retail.Sku.entity",
                "entityArtifactVersion": "1.0.0",
                "writeMode": { "kind": "create_only" }
            },
            "writes": [
                { "entityKind": "retail.Sku", "change": "created" }
            ],
            "slice": [
                {
                    "name": "sku",
                    "objectType": "retail.Sku",
                    "key": { "property": { "from": "input", "property": "sku_code" } }
                },
                {
                    "name": "partner",
                    "objectType": "retail.Partner",
                    "key": { "link": { "from": "sku", "link": "acme__secret_partner" } }
                },
                {
                    "name": "partner_target",
                    "objectType": "retail.Partner",
                    "key": { "property": { "from": "input", "property": "partner_id" } }
                }
            ],
            "aggregates": [{
                "name": "secret_total",
                "objectType": "retail.Sku",
                "aggregate": { "kind": "sum", "property": "acme__secret_amount" },
                "maxItems": 100
            }],
            "createLinks": [{
                "link": "acme__secret_partner",
                "targetType": "retail.Partner",
                "targetIdField": "partner_id"
            }],
            "preconditions": [
                "slice.sku.acme__secret_amount >= 0 and aggregates.secret_total >= 0"
            ]
        }),
    )
}

fn writer_action(id: &str, scope: &Value) -> Result<ArtifactEnvelope, Box<dyn std::error::Error>> {
    envelope(
        id,
        "action",
        scope,
        &json!([]),
        &json!({
            "actionId": id,
            "scopeRequired": ["orgId", "environmentId"],
            "idempotent": true,
            "ledgered": true,
            "inputSchema": ir::closed_schema(json!({
                    "sku_code": { "type": "string" },
                    "acme__secret_tag": { "type": "string" }
                }), &["sku_code"]),
            "outputSchema": ir::empty_schema(),
            "effectProgram": {
                "kind": "upsert_input_object",
                "objectKind": "retail.Sku",
                "objectIdField": "sku_code",
                "entityArtifactId": "retail.Sku.entity",
                "entityArtifactVersion": "1.0.0"
            },
            "writes": [
                { "entityKind": "retail.Sku", "change": "created" },
                { "entityKind": "retail.Sku", "change": "modified" }
            ]
        }),
    )
}

fn decide_output_schema() -> Value {
    ir::closed_schema(
        json!({
            "facts": {
                "type": "array",
                "items": ir::closed_schema(json!({
                        "op": { "type": "string", "enum": ["set"] },
                        "objectType": { "type": "string", "enum": ["retail.Sku"] },
                        "key": { "type": "string" },
                        "property": { "type": "string", "enum": ["acme__secret_tag"] },
                        "value": { "type": "string" }
                    }), &["op", "objectType", "key", "property", "value"])
            },
            "commands": {
                "type": "array",
                "items": ir::closed_schema(json!({ "actionId": { "type": "string" } }), &["actionId"])
            },
            "timers": {
                "type": "array",
                "items": ir::closed_schema(json!({
                        "timerId": { "type": "string" },
                        "dueIn": { "type": "string" }
                    }), &["timerId", "dueIn"])
            }
        }),
        &["facts", "commands", "timers"],
    )
}

fn decide_rule(id: &str, scope: &Value) -> Result<ArtifactEnvelope, Box<dyn std::error::Error>> {
    envelope(
        id,
        "rule",
        scope,
        &json!([]),
        &json!({
            "ruleId": id,
            "ruleVersion": "2.0",
            "contract": "decide",
            "scopeRequired": ["orgId", "environmentId"],
            "triggers": [{
                "on": "modified",
                "objectType": "retail.Sku",
                "changedProperties": ["acme__secret_tag"]
            }],
            "slice": [
                {
                    "name": "sku",
                    "objectType": "retail.Sku",
                    "key": "triggerObject"
                },
                {
                    "name": "partner",
                    "objectType": "retail.Partner",
                    "key": { "link": { "from": "sku", "link": "acme__secret_partner" } }
                }
            ],
            "inputSchema": ir::closed_schema(json!({
                    "slice": ir::closed_schema(json!({
                            "sku": ir::closed_schema(json!({ "sku_code": { "type": "string" } }), &["sku_code"]),
                            "partner": {
                                "type": "array",
                                "items": ir::closed_schema(json!({ "code": { "type": "string" } }), &["code"])
                            }
                        }), &["sku", "partner"]),
                    "event": ir::closed_schema(json!({ "kind": { "type": "string" } }), &["kind"])
                }), &["slice", "event"]),
            "outputSchema": decide_output_schema(),
            "graph": {
                "nodes": [
                    { "id": "in", "type": "inputNode", "name": "input" },
                    {
                        "id": "expr",
                        "type": "expressionNode",
                        "name": "emit",
                        "content": {
                            "expressions": [{
                                "id": "e1",
                                "key": "facts",
                                "value": "[{\"op\":\"set\",\"objectType\":\"retail.Sku\",\"key\":\"sku-1\",\"property\":\"acme__secret_tag\",\"value\":\"ok\"}]"
                            }]
                        }
                    },
                    { "id": "out", "type": "outputNode", "name": "output" }
                ],
                "edges": [
                    { "id": "e1", "sourceId": "in", "targetId": "expr" },
                    { "id": "e2", "sourceId": "expr", "targetId": "out" }
                ]
            }
        }),
    )
}

#[test]
fn entity_model_refuses_cross_scope_supertypes_across_all_dimensions() -> TestResult {
    let global = json!({});
    for dim in SCOPE_DIMENSIONS {
        let narrow_a = scope_with(dim, "alpha");
        let narrow_b = scope_with(dim, "beta");
        let super_a = base_sku(&narrow_a)?;
        let sub_global = subtype("retail.GlobalSub.entity", "retail.GlobalSub", &global)?;
        let sub_sibling = subtype("retail.BetaSub.entity", "retail.BetaSub", &narrow_b)?;
        let sub_same = subtype("retail.AlphaSub.entity", "retail.AlphaSub", &narrow_a)?;

        for in_base in [false, true] {
            let run = |sub: &ArtifactEnvelope| {
                if in_base {
                    check_entities(std::slice::from_ref(sub), std::slice::from_ref(&super_a))
                } else {
                    check_entities(&[super_a.clone(), sub.clone()], &[])
                }
            };
            assert!(has_scope_error(
                &run(&sub_global),
                "retail.GlobalSub.entity"
            ));
            assert!(has_scope_error(&run(&sub_sibling), "retail.BetaSub.entity"));
            assert!(!has_scope_error(&run(&sub_same), "retail.AlphaSub.entity"));
        }
    }
    Ok(())
}

#[test]
fn entity_model_refuses_cross_scope_interfaces_extensions_and_refs_across_all_dimensions()
-> TestResult {
    let global = json!({});
    for dim in SCOPE_DIMENSIONS {
        let narrow_a = scope_with(dim, "alpha");
        let super_a = base_sku(&narrow_a)?;
        let iface_a = envelope(
            "retail.Auditable.interface",
            "entity",
            &narrow_a,
            &json!([]),
            &ir::interface(ir::object_type(
                "retail.Auditable",
                json!([ir::primitive_property("code", "text")]),
            )),
        )?;
        let impl_global = envelope(
            "retail.GlobalImpl.entity",
            "entity",
            &global,
            &json!([]),
            &ir::entity(json!({
                "name": "retail.GlobalImpl",
                "implements": ["retail.Auditable"],
                "properties": [ir::primitive_property("code", "text")]
            })),
        )?;
        assert!(has_scope_error(
            &check_entities(&[impl_global], &[iface_a]),
            "retail.GlobalImpl.entity"
        ));

        let ext_global = sku_extension("acme.GlobalExt.entity", &global)?;
        assert!(has_scope_error(
            &check_entities(&[ext_global], &[super_a, partner_entity(&global)?]),
            "acme.GlobalExt.entity"
        ));

        let shared_a = envelope(
            "retail.Shared.types",
            "entity",
            &narrow_a,
            &json!([]),
            &json!({
                "entityVersion": "2.0",
                "propertyTypes": [
                    { "name": "retail.secret_code", "type": { "kind": "text" } }
                ]
            }),
        )?;
        let ref_global = envelope(
            "retail.GlobalRef.entity",
            "entity",
            &global,
            &json!([]),
            &ir::entity(ir::object_type(
                "retail.GlobalRef",
                json!([
                    { "id": "code", "type": { "kind": "ref", "name": "retail.secret_code" } }
                ]),
            )),
        )?;
        assert!(has_scope_error(
            &check_entities(&[ref_global], &[shared_a]),
            "retail.GlobalRef.entity"
        ));
    }
    Ok(())
}

/// A `retail.Sku` subtype whose invariant reads the `acme` extension property.
fn invariant_subtype(
    id: &str,
    scope: &Value,
) -> Result<ArtifactEnvelope, Box<dyn std::error::Error>> {
    envelope(
        id,
        "entity",
        scope,
        &json!([]),
        &ir::entity(json!({
            "name": id,
            "extends": "retail.Sku",
            "properties": [],
            "invariants": [ir::invariant("reads_ext", "self.acme__secret_amount >= 0", "secret amount must be non-negative")]
        })),
    )
}

type Build = fn(&str, &Value) -> Result<ArtifactEnvelope, Box<dyn std::error::Error>>;
type Check = fn(&[ArtifactEnvelope], &[ArtifactEnvelope]) -> Vec<Diagnostic>;
/// Label, own scope, sibling scope, `[global, sibling, own]` ids, builder, check.
type ScopeCase<'a> = (&'a str, &'a Value, &'a Value, [&'a str; 3], Build, Check);

/// Invariants, decide rules (lifecycle writes and rule bindings) and decision
/// links that reach the `acme` extension: global and sibling-scoped consumers
/// are refused, same-scope ones admitted, with the extension a candidate or
/// installed.
#[test]
fn invariants_rules_and_decision_links_cannot_target_out_of_scope_extensions() -> TestResult {
    let global = json!({});
    let org_alpha = json!({ "orgId": "org_alpha" });
    let org_beta = json!({ "orgId": "org_beta" });
    let tenant_a = json!({ "tenantId": "tenant_a" });
    let tenant_b = json!({ "tenantId": "tenant_b" });
    let cases: [ScopeCase<'_>; 3] = [
        (
            "subtype invariant",
            &org_alpha,
            &org_beta,
            ["retail.GlobalSub", "retail.BetaSub", "retail.AlphaSub"],
            invariant_subtype,
            check_entities,
        ),
        (
            "decide rule",
            &tenant_a,
            &tenant_b,
            ["retail.rule_global", "retail.rule_b", "retail.rule_a"],
            decide_rule,
            check_set,
        ),
        (
            "decision link over extension",
            &tenant_a,
            &tenant_b,
            [
                "retail.link_global",
                "retail.link_beta",
                "retail.link_alpha",
            ],
            decide_link_rule,
            check_set,
        ),
    ];
    let sku = base_sku(&global)?;
    let partner = partner_entity(&global)?;
    for (label, own, sibling, [global_id, sibling_id, own_id], build, check) in cases {
        let ext = sku_extension("acme.SkuExt.entity", own)?;
        for in_base in [false, true] {
            let base = if in_base {
                vec![sku.clone(), partner.clone(), ext.clone()]
            } else {
                vec![sku.clone(), partner.clone()]
            };
            let run = |candidate: ArtifactEnvelope| {
                let cands = if in_base {
                    vec![candidate]
                } else {
                    vec![ext.clone(), candidate]
                };
                check(&cands, &base)
            };
            assert_refused(
                &run(build(global_id, &global)?),
                global_id,
                &format!("in_base={in_base} global {label}"),
            );
            assert_refused(
                &run(build(sibling_id, sibling)?),
                sibling_id,
                &format!("in_base={in_base} sibling {label}"),
            );
            assert_admitted(
                &run(build(own_id, own)?),
                own_id,
                &format!("in_base={in_base} same-scope {label}"),
            );
        }
    }
    Ok(())
}

#[test]
fn actions_cannot_read_aggregate_link_or_write_out_of_scope_extensions_across_all_dimensions()
-> TestResult {
    let global = json!({});
    for dim in SCOPE_DIMENSIONS {
        let narrow_a = scope_with(dim, "alpha");
        let narrow_b = scope_with(dim, "beta");
        let sku = base_sku(&global)?;
        let partner = partner_entity(&global)?;
        let ext_a = sku_extension("acme.SkuExt.entity", &narrow_a)?;

        for in_base in [false, true] {
            let base = if in_base {
                vec![sku.clone(), partner.clone(), ext_a.clone()]
            } else {
                vec![sku.clone(), partner.clone()]
            };
            let run = |action: ArtifactEnvelope| {
                let cands = if in_base {
                    vec![action]
                } else {
                    vec![ext_a.clone(), action]
                };
                check_set(&cands, &base)
            };

            assert_refused(
                &run(reader_action("retail.read_global", &global)?),
                "retail.read_global",
                &format!("dim={dim} in_base={in_base} global reader action"),
            );
            assert_refused(
                &run(reader_action("retail.read_beta", &narrow_b)?),
                "retail.read_beta",
                &format!("dim={dim} in_base={in_base} sibling reader action"),
            );
            assert_admitted(
                &run(reader_action("retail.read_alpha", &narrow_a)?),
                "retail.read_alpha",
                &format!("dim={dim} in_base={in_base} same-scope reader action"),
            );

            assert!(has_scope_error(
                &run(writer_action("retail.write_global", &global)?),
                "retail.write_global"
            ));
            assert!(has_scope_error(
                &run(writer_action("retail.write_beta", &narrow_b)?),
                "retail.write_beta"
            ));
            assert_admitted(
                &run(writer_action("retail.write_alpha", &narrow_a)?),
                "retail.write_alpha",
                &format!("dim={dim} in_base={in_base} same-scope writer action"),
            );
        }
    }
    Ok(())
}

/// A decide rule whose output adds the `acme__secret_partner` extension link.
fn decide_link_rule(
    id: &str,
    scope: &Value,
) -> Result<ArtifactEnvelope, Box<dyn std::error::Error>> {
    let mut output_schema = decide_output_schema();
    if let Some(props) = output_schema
        .get_mut("properties")
        .and_then(Value::as_object_mut)
    {
        props.insert(
            "links".to_owned(),
            json!({
                "type": "array",
                "items": ir::closed_schema(json!({
                        "op": { "type": "string", "enum": ["add"] },
                        "sourceType": { "type": "string", "enum": ["retail.Sku"] },
                        "sourceKey": { "type": "string" },
                        "link": { "type": "string", "enum": ["acme__secret_partner"] },
                        "targetType": { "type": "string", "enum": ["retail.Partner"] },
                        "targetKey": { "type": "string" }
                    }), &["op", "sourceType", "sourceKey", "link", "targetType", "targetKey"])
            }),
        );
    }
    if let Some(req) = output_schema
        .get_mut("required")
        .and_then(Value::as_array_mut)
    {
        req.push(json!("links"));
    }
    envelope(
        id,
        "rule",
        scope,
        &json!([]),
        &json!({
            "ruleId": id,
            "ruleVersion": "2.0",
            "contract": "decide",
            "scopeRequired": ["orgId", "environmentId"],
            "triggers": [{ "on": "modified", "objectType": "retail.Sku" }],
            "slice": [{ "name": "sku", "objectType": "retail.Sku", "key": "triggerObject" }],
            "inputSchema": ir::closed_schema(json!({
                    "slice": ir::closed_schema(json!({
                            "sku": ir::closed_schema(json!({ "sku_code": { "type": "string" } }), &["sku_code"])
                        }), &["sku"]),
                    "event": ir::closed_schema(json!({ "kind": { "type": "string" } }), &["kind"])
                }), &["slice", "event"]),
            "outputSchema": output_schema,
            "graph": {
                "nodes": [
                    { "id": "in", "type": "inputNode", "name": "input" },
                    { "id": "out", "type": "outputNode", "name": "output" }
                ],
                "edges": [{ "id": "e1", "sourceId": "in", "targetId": "out" }]
            }
        }),
    )
}

#[test]
fn installed_base_extension_or_subtype_targeting_narrower_candidate_is_refused() -> TestResult {
    let global = json!({});
    let tenant_a = json!({ "tenantId": "tenant_a" });
    let partner = partner_entity(&global)?;
    let base_global_ext = sku_extension("acme.BaseGlobalExt.entity", &global)?;
    let cand_alpha_sku = base_sku(&tenant_a)?;
    let ext_findings = check_entities(
        std::slice::from_ref(&cand_alpha_sku),
        &[partner, base_global_ext],
    );
    assert!(
        ext_findings
            .iter()
            .any(|d| d.is_error() && d.code.as_str() == INCOMPATIBLE_SCOPE),
        "installed-base global extension targeting narrower candidate must be refused: {ext_findings:#?}"
    );

    let base_global_sub = subtype(
        "retail.BaseGlobalSub.entity",
        "retail.BaseGlobalSub",
        &global,
    )?;
    let sub_findings = check_entities(&[cand_alpha_sku], &[base_global_sub]);
    assert!(
        sub_findings
            .iter()
            .any(|d| d.is_error() && d.code.as_str() == INCOMPATIBLE_SCOPE),
        "installed-base global subtype extending narrower candidate must be refused: {sub_findings:#?}"
    );
    Ok(())
}
