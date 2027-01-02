use std::collections::{BTreeMap, BTreeSet};

use norn_checker::v2_ext::EXTENSION_KEY;
use norn_checker::{DiagnosticSeverity, EntityArtifactSetContext, check_artifact_set};
use norn_ir::{
    ArtifactEnvelope, ArtifactKind, ArtifactLifecycle, ArtifactPayload, ArtifactProvenance,
    ProvenanceSource, ScopeRef,
};
use norn_testkit::finite::check_property;
use serde_json::{Value, json};

fn env(kind: &ArtifactKind, id: &str, name: &str, payload: Value) -> ArtifactEnvelope {
    let json_payload: norn_ir::JsonValue =
        serde_json::from_value(payload).unwrap_or(norn_ir::JsonValue::Null);
    let artifact_payload = ArtifactPayload::from_kind_json(kind, json_payload)
        .unwrap_or_else(|_| ArtifactPayload::from_kind_object(kind, BTreeMap::new()));
    let namespace = id.split('.').next().unwrap_or("acme").to_owned();
    ArtifactEnvelope {
        ir_version: norn_ir::SUPPORTED_IR_VERSION.to_owned(),
        artifact_id: id.to_owned(),
        namespace,
        name: name.to_owned(),
        version: "1.0.0".to_owned(),
        lifecycle: ArtifactLifecycle::Draft,
        scope: ScopeRef {
            org_id: Some("acme".to_owned()),
            environment_id: Some("dev".to_owned()),
            ..ScopeRef::default()
        },
        dependencies: Vec::new(),
        provenance: ArtifactProvenance {
            source: ProvenanceSource::AuthoringSdk,
            source_path: Some("fixture.ts".to_owned()),
            actor_id: None,
            created_at: None,
        },
        payload: artifact_payload,
    }
}

fn core_entity_interface() -> ArtifactEnvelope {
    env(
        &ArtifactKind::Entity,
        "core.Entity.entity",
        "Entity",
        json!({
            "entityVersion": "2.0",
            "interface": { "name": "core.Entity" }
        }),
    )
}

fn marking_artifact(id: &str, name: &str) -> ArtifactEnvelope {
    env(
        &ArtifactKind::Entity,
        &format!("{id}.markings"),
        name,
        json!({
            "entityVersion": "2.0",
            "markings": [{
                "id": id,
                "label": name,
                "severity": "high",
                "category": "confidential",
                "mask": { "kind": "redacted" }
            }]
        }),
    )
}

fn ops_policy(readable_types: &[&str]) -> ArtifactEnvelope {
    let read_rules: Vec<Value> = readable_types
        .iter()
        .map(|ty| {
            json!({
                "ruleId": format!("read_{ty}"),
                "actions": ["norn.read"],
                "resourceType": ty,
                "allOf": [{ "role": { "anyOf": ["clerk"] } }],
                "scope": { "dimensions": ["org", "environment"] }
            })
        })
        .collect();
    env(
        &ArtifactKind::Policy,
        "acme.ops.policy",
        "ops",
        json!({
            "accessVersion": "0.1",
            "policyId": "acme.ops",
            "rules": read_rules,
            "extensions": {
                (EXTENSION_KEY): {
                    "access": {
                        "policyId": "acme.ops",
                        "roles": ["clerk"],
                        "version": "1.0.0"
                    },
                    "declared": true,
                    "domain": {
                        "access": "acme.ops",
                        "namespace": "acme",
                        "scope": ["org", "environment"],
                        "timezone": "UTC",
                        "version": "1.0.0"
                    }
                }
            }
        }),
    )
}

fn extra_read_policy(policy_id: &str, readable_types: &[&str]) -> ArtifactEnvelope {
    let read_rules: Vec<Value> = readable_types
        .iter()
        .map(|ty| {
            json!({
                "ruleId": format!("read_{ty}"),
                "actions": ["norn.read"],
                "resourceType": ty,
                "allOf": [{ "role": { "anyOf": ["clerk"] } }],
                "scope": { "dimensions": ["org", "environment"] }
            })
        })
        .collect();
    env(
        &ArtifactKind::Policy,
        &format!("{policy_id}.policy"),
        policy_id,
        json!({
            "accessVersion": "0.1",
            "policyId": policy_id,
            "rules": read_rules,
            "extensions": {
                (EXTENSION_KEY): {
                    "access": {
                        "policyId": policy_id,
                        "roles": ["clerk"],
                        "version": "1.0.0"
                    },
                    "declared": true
                }
            }
        }),
    )
}

fn check_set(
    candidates: &[ArtifactEnvelope],
    base: &[ArtifactEnvelope],
) -> Vec<norn_checker::Diagnostic> {
    let registry = BTreeSet::new();
    let ctx = EntityArtifactSetContext {
        registry: &registry,
        base,
        tenant: None,
    };
    check_artifact_set(candidates, &ctx)
        .into_iter()
        .filter(|d| d.severity == DiagnosticSeverity::Error)
        .collect()
}

fn base_bucket_and_line(
    parent_markings: &[&str],
    line_currency_links: &[&str],
    line_additivity: Option<&str>,
    filter: Option<Value>,
) -> Vec<ArtifactEnvelope> {
    let mut line_amount = json!({
        "id": "amount",
        "type": {
            "kind": "decimal",
            "scale": 2,
            "currencySource": { "links": line_currency_links, "property": "currency" }
        }
    });
    if let Some(add) = line_additivity
        && let Some(ty) = line_amount.get_mut("type").and_then(Value::as_object_mut)
    {
        ty.insert("additivity".to_owned(), json!({ "kind": add }));
    }
    let mut agg = json!({
        "parent": "acme.Bucket",
        "property": "total",
        "from": "acme.Line",
        "via": "bucket",
        "op": { "kind": "sum", "field": "amount" }
    });
    if let Some(f) = filter
        && let Some(map) = agg.as_object_mut()
    {
        map.insert("filter".to_owned(), f);
    }
    let bucket = env(
        &ArtifactKind::Entity,
        "acme.Bucket.entity",
        "Bucket",
        json!({
            "entityVersion": "2.0",
            "objectType": {
                "name": "acme.Bucket",
                "implements": ["core.Entity"],
                "properties": [
                    { "id": "currency", "type": { "kind": "enum", "values": [{ "value": "USD" }, { "value": "EUR" }] } },
                    {
                        "id": "total",
                        "markings": parent_markings,
                        "type": {
                            "kind": "decimal",
                            "scale": 2,
                            "currencySource": { "links": [], "property": "currency" },
                            "additivity": { "kind": "additive" }
                        }
                    }
                ]
            },
            "extensions": {
                (EXTENSION_KEY): {
                    "derivedAggregates": [agg]
                }
            }
        }),
    );
    let mut line_props = vec![line_amount];
    if line_currency_links.is_empty() {
        line_props.push(json!({
            "id": "currency",
            "type": { "kind": "enum", "values": [{ "value": "USD" }, { "value": "EUR" }] }
        }));
    }
    let line = env(
        &ArtifactKind::Entity,
        "acme.Line.entity",
        "Line",
        json!({
            "entityVersion": "2.0",
            "objectType": {
                "name": "acme.Line",
                "implements": ["core.Entity"],
                "properties": line_props,
                "links": [{
                    "id": "bucket",
                    "target": "acme.Bucket",
                    "cardinality": { "from": "many", "to": "one", "required": true }
                }]
            }
        }),
    );
    vec![
        core_entity_interface(),
        marking_artifact("acme.secret", "Secret"),
        ops_policy(&["acme.Bucket", "acme.Line"]),
        bucket,
        line,
    ]
}

fn secret_subline() -> ArtifactEnvelope {
    env(
        &ArtifactKind::Entity,
        "acme.SecretLine.entity",
        "SecretLine",
        json!({
            "entityVersion": "2.0",
            "objectType": {
                "name": "acme.SecretLine",
                "extends": "acme.Line",
                "markings": ["acme.secret"],
                "properties": []
            }
        }),
    )
}

fn base_reversible_latest_first(rev_prop_markings: &[&str]) -> Vec<ArtifactEnvelope> {
    let parent = env(
        &ArtifactKind::Entity,
        "acme.Account.entity",
        "Account",
        json!({
            "entityVersion": "2.0",
            "objectType": {
                "name": "acme.Account",
                "implements": ["core.Entity"],
                "properties": [
                    {
                        "id": "rev_entry",
                        "markings": rev_prop_markings,
                        "type": { "kind": "integer" }
                    }
                ],
                "links": [{
                    "id": "latest_entry",
                    "target": "acme.Entry",
                    "cardinality": { "from": "many", "to": "one" }
                }]
            }
        }),
    );
    let event = env(
        &ArtifactKind::Entity,
        "acme.Entry.entity",
        "Entry",
        json!({
            "entityVersion": "2.0",
            "objectType": {
                "name": "acme.Entry",
                "implements": ["core.Entity"],
                "markings": ["acme.audit"],
                "properties": [
                    { "id": "qty", "type": { "kind": "integer" } },
                    { "id": "reversed", "type": { "kind": "boolean" } },
                    { "id": "is_reversal", "type": { "kind": "boolean" } }
                ],
                "links": [
                    {
                        "id": "account",
                        "target": "acme.Account",
                        "cardinality": { "from": "many", "to": "one", "required": true }
                    },
                    {
                        "id": "reverses",
                        "target": "acme.Entry",
                        "cardinality": { "from": "one", "to": "one" }
                    },
                    {
                        "id": "prev_entry",
                        "target": "acme.Entry",
                        "cardinality": { "from": "many", "to": "one" }
                    }
                ]
            },
            "extensions": {
                (EXTENSION_KEY): {
                    "reversal": {
                        "event": "acme.Entry",
                        "link": "reverses",
                        "reversedProperty": "reversed",
                        "isReversalProperty": "is_reversal",
                        "order": "latest_first",
                        "chain": {
                            "parent": "acme.Account",
                            "parentLink": "account",
                            "previousLink": "prev_entry",
                            "latestLink": "latest_entry",
                            "revisionProperty": "rev_entry"
                        }
                    }
                }
            }
        }),
    );
    vec![
        core_entity_interface(),
        marking_artifact("acme.audit", "Audit"),
        ops_policy(&["acme.Account", "acme.Entry"]),
        parent,
        event,
    ]
}

fn v2_action(action_id: &str, name: &str, bindings: &Value, extra: &Value) -> ArtifactEnvelope {
    let mut action_ext = json!({
        "access": "acme.ops",
        "contract": {
            "actionId": action_id,
            "actionVersion": "2",
            "bindings": bindings
        },
        "inputSchema": {},
        "writes": []
    });
    if let (Some(dst), Some(src)) = (action_ext.as_object_mut(), extra.as_object()) {
        for (k, v) in src {
            dst.insert(k.clone(), v.clone());
        }
    }
    env(
        &ArtifactKind::Action,
        &format!("{action_id}.action"),
        name,
        json!({
            "actionId": action_id,
            "access": { "artifactId": "acme.ops.policy", "version": "1.0.0" },
            "idempotent": true,
            "ledgered": true,
            "scopeRequired": ["org", "environment"],
            "inputSchema": {},
            "outputSchema": {},
            "writes": [],
            "extensions": {
                (EXTENSION_KEY): {
                    "action": action_ext
                }
            }
        }),
    )
}

#[test]
fn derived_aggregate_checker_enforces_soundness_markings_currency_and_boundaries() {
    check_property([0_u8, 1, 2, 3, 4, 5, 6, 7], |case| match case {
        0 => {
            let set = base_bucket_and_line(&[], &["bucket"], Some("additive"), None);
            let errors = check_set(&set, &[]);
            assert!(errors.is_empty(), "valid sum refused: {errors:?}");
        }
        1 => {
            let base = base_bucket_and_line(&[], &["bucket"], Some("additive"), None);
            let sub_policy = extra_read_policy("acme.sub_read", &["acme.SecretLine"]);
            let errors = check_set(&[secret_subline(), sub_policy.clone()], &base);
            assert!(
                errors.iter().any(|d| {
                    d.code.as_str() == "v2.ifc.flow" && d.message.contains("missing child markings")
                }),
                "unmarked parent must be refused with v2.ifc.flow: {errors:?}"
            );
            let marked_base =
                base_bucket_and_line(&["acme.secret"], &["bucket"], Some("additive"), None);
            let ok = check_set(&[secret_subline(), sub_policy], &marked_base);
            assert!(ok.is_empty(), "marked parent should admit subtype: {ok:?}");
        }
        2 => {
            let set = base_bucket_and_line(&[], &[], Some("additive"), None);
            let errors = check_set(&set, &[]);
            assert!(
                errors.iter().any(|d| {
                    d.code.as_str() == "v2.core.admit" && d.message.contains("currency")
                }),
                "local child currency path must be refused: {errors:?}"
            );
        }
        3 => {
            let set = base_bucket_and_line(&[], &["bucket"], None, None);
            let errors = check_set(&set, &[]);
            assert!(
                errors.iter().any(|d| {
                    d.code.as_str() == "v2.core.admit" && d.message.contains("additive")
                }),
                "currency-bearing decimal without additive additivity must be refused: {errors:?}"
            );
            let non_add = base_bucket_and_line(&[], &["bucket"], Some("non_additive"), None);
            let errors_non_add = check_set(&non_add, &[]);
            assert!(
                errors_non_add.iter().any(|d| {
                    d.code.as_str() == "v2.core.admit" && d.message.contains("additive")
                }),
                "non_additive decimal must be refused: {errors_non_add:?}"
            );
        }
        4 => {
            let read_setting_filter = json!({
                "params": [],
                "body": {
                    "result": 0,
                    "lets": [{
                        "id": 0,
                        "ty": { "kind": "bool" },
                        "op": { "kind": "read-setting", "key": "acme.flag" }
                    }]
                }
            });
            let set = base_bucket_and_line(
                &[],
                &["bucket"],
                Some("additive"),
                Some(read_setting_filter),
            );
            let errors = check_set(&set, &[]);
            assert!(
                errors.iter().any(|d| {
                    d.code.as_str() == "v2.core.admit" && d.message.contains("read settings")
                }),
                "ReadSetting inside aggregate filter must be refused: {errors:?}"
            );
        }
        5 => {
            let base = base_bucket_and_line(&[], &["bucket"], Some("additive"), None);
            let action = v2_action(
                "acme.tamper_alias",
                "tamper_alias",
                &json!([{ "name": "b", "mode": "pin", "objectType": "acme.Bucket" }]),
                &json!({
                    "writes": [{
                        "binding": "b",
                        "property": "total",
                        "rule": {
                            "ruleId": "r",
                            "ruleVersion": "3",
                            "params": {},
                            "output": { "kind": "decimal", "scale": 2, "lo": "0.00", "hi": "10.00" },
                            "slice": [],
                            "program": {
                                "params": [],
                                "body": {
                                    "result": 0,
                                    "lets": [{
                                        "id": 0,
                                        "ty": { "kind": "decimal", "scale": 2, "lo": "0.00", "hi": "10.00" },
                                        "op": { "kind": "const", "value": { "kind": "decimal", "value": "1.00" } }
                                    }]
                                }
                            }
                        }
                    }]
                }),
            );
            let errors = check_set(&[action], &base);
            assert!(
                errors.iter().any(|d| {
                    d.code.as_str() == "v2.core.admit"
                        && (d.message.contains("derived") || d.message.contains("kernel"))
                }),
                "direct write to derived aggregate must be refused: {errors:?}"
            );
        }
        6 => {
            let base = base_bucket_and_line(&[], &["bucket"], Some("additive"), None);
            let action = v2_action(
                "acme.secret_outcome",
                "secret_outcome",
                &json!([
                    { "name": "b", "mode": "pin", "objectType": "acme.Bucket" },
                    { "name": "l", "mode": "produce", "objectType": "acme.Line" }
                ]),
                &json!({ "confidentialOutcome": ["acme.secret"] }),
            );
            let errors = check_set(&[action], &base);
            assert!(
                errors.iter().any(|d| {
                    d.code.as_str() == "v2.ifc.flow" && d.message.contains("confidentialOutcome")
                }),
                "confidentialOutcome on aggregate-active action must be refused: {errors:?}"
            );
        }
        _ => {
            let base = base_bucket_and_line(&[], &["bucket"], Some("additive"), None);
            let action = v2_action(
                "acme.count_basis",
                "count_basis",
                &json!([{ "name": "b", "mode": "pin", "objectType": "acme.Bucket" }]),
                &json!({ "decisionBasis": "count" }),
            );
            let errors = check_set(&[action], &base);
            assert!(
                errors
                    .iter()
                    .any(|d| { d.code.as_str() == "v2.core.admit" && d.message.contains("count") }),
                "DecisionBasis::Count on aggregate-active parent must be refused: {errors:?}"
            );
        }
    });
}

#[test]
fn reversal_checker_enforces_catalog_markings_sealed_links_and_reverses() {
    check_property([0_u8, 1, 2, 3, 4], |case| match case {
        0 => {
            let set = base_reversible_latest_first(&["acme.audit"]);
            let errors = check_set(&set, &[]);
            assert!(errors.is_empty(), "valid latest_first refused: {errors:?}");
        }
        1 => {
            let set = base_reversible_latest_first(&[]);
            let errors = check_set(&set, &[]);
            assert!(
                errors.iter().any(|d| {
                    d.code.as_str() == "v2.ifc.flow"
                        && d.message.contains("missing event lineage markings")
                }),
                "missing event markings on revision property must be refused: {errors:?}"
            );
        }
        2 => {
            let plain = env(
                &ArtifactKind::Entity,
                "acme.Plain.entity",
                "Plain",
                json!({
                    "entityVersion": "2.0",
                    "objectType": {
                        "name": "acme.Plain",
                        "implements": ["core.Entity"],
                        "properties": [{ "id": "qty", "type": { "kind": "integer" } }]
                    }
                }),
            );
            let bad_action = v2_action(
                "acme.undo_plain",
                "undo_plain",
                &json!([
                    { "name": "orig", "mode": "pin", "objectType": "acme.Plain" },
                    { "name": "rev", "mode": "produce", "objectType": "acme.Plain" }
                ]),
                &json!({ "reverses": { "target": "orig", "produced": "rev" } }),
            );
            let errors = check_set(
                &[
                    core_entity_interface(),
                    ops_policy(&["acme.Plain"]),
                    plain,
                    bad_action,
                ],
                &[],
            );
            assert!(
                errors.iter().any(|d| {
                    d.code.as_str() == "v2.core.admit" && d.message.contains("reversible")
                }),
                "reverses with empty reversal catalog must be refused: {errors:?}"
            );
        }
        3 => {
            let base = base_reversible_latest_first(&["acme.audit"]);
            let bad_link = v2_action(
                "acme.write_latest",
                "write_latest",
                &json!([
                    { "name": "acct", "mode": "pin", "objectType": "acme.Account" },
                    { "name": "entry", "mode": "pin", "objectType": "acme.Entry" }
                ]),
                &json!({
                    "linkWrites": [{
                        "alias": "acct",
                        "link": "latest_entry",
                        "target": "entry"
                    }]
                }),
            );
            let errors = check_set(&[bad_link], &base);
            assert!(
                errors.iter().any(|d| {
                    d.code.as_str() == "v2.core.admit" && d.message.contains("latest_entry")
                }),
                "direct linkWrite to sealed latest_entry must be refused: {errors:?}"
            );
        }
        _ => {
            let base = base_reversible_latest_first(&["acme.audit"]);
            let bad_undo = v2_action(
                "acme.undo_without_parent",
                "undo_without_parent",
                &json!([
                    { "name": "orig", "mode": "pin", "objectType": "acme.Entry" },
                    { "name": "rev", "mode": "produce", "objectType": "acme.Entry" }
                ]),
                &json!({ "reverses": { "target": "orig", "produced": "rev" } }),
            );
            let errors = check_set(&[bad_undo], &base);
            assert!(
                errors.iter().any(|d| {
                    d.code.as_str() == "v2.core.admit" && d.message.contains("parent")
                }),
                "latest_first reversal action without bound parent must be refused: {errors:?}"
            );
        }
    });
}
