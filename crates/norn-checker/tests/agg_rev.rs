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

fn check_all_diagnostics(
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
}

fn check_set(
    candidates: &[ArtifactEnvelope],
    base: &[ArtifactEnvelope],
) -> Vec<norn_checker::Diagnostic> {
    check_all_diagnostics(candidates, base)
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

fn event_with_any_reversal(
    name: &str,
    extends: Option<&str>,
    declare_rev: bool,
) -> ArtifactEnvelope {
    let short = name.rsplit('.').next().unwrap_or(name);
    let mut obj = json!({
        "name": name,
        "properties": if extends.is_none() {
            json!([
                { "id": "qty", "type": { "kind": "integer" } },
                { "id": "reversed", "type": { "kind": "boolean" } },
                { "id": "is_reversal", "type": { "kind": "boolean" } }
            ])
        } else {
            json!([])
        },
        "links": [{
            "id": "reverses",
            "target": name,
            "cardinality": { "from": "one", "to": "one" }
        }]
    });
    if let Some(map) = obj.as_object_mut() {
        if let Some(parent) = extends {
            map.insert("extends".to_owned(), json!(parent));
            if !declare_rev {
                map.remove("links");
            }
        } else {
            map.insert("implements".to_owned(), json!(["core.Entity"]));
        }
    }
    let mut payload = json!({
        "entityVersion": "2.0",
        "objectType": obj
    });
    if declare_rev && let Some(map) = payload.as_object_mut() {
        map.insert(
            "extensions".to_owned(),
            json!({
                (EXTENSION_KEY): {
                    "reversal": {
                        "event": name,
                        "link": "reverses",
                        "reversedProperty": "reversed",
                        "isReversalProperty": "is_reversal",
                        "order": "any"
                    }
                }
            }),
        );
    }
    env(
        &ArtifactKind::Entity,
        &format!("{name}.entity"),
        short,
        payload,
    )
}

fn event_sub_with_latest_first(
    name: &str,
    extends: &str,
    parent_type: &str,
    latest_link: &str,
    rev_prop: &str,
) -> ArtifactEnvelope {
    let short = name.rsplit('.').next().unwrap_or(name);
    env(
        &ArtifactKind::Entity,
        &format!("{name}.entity"),
        short,
        json!({
            "entityVersion": "2.0",
            "objectType": {
                "name": name,
                "extends": extends,
                "properties": [],
                "links": [
                    {
                        "id": "account",
                        "target": parent_type,
                        "cardinality": { "from": "many", "to": "one", "required": true }
                    },
                    {
                        "id": "reverses_sub",
                        "target": name,
                        "cardinality": { "from": "one", "to": "one" }
                    },
                    {
                        "id": "prev_sub",
                        "target": name,
                        "cardinality": { "from": "many", "to": "one" }
                    }
                ]
            },
            "extensions": {
                (EXTENSION_KEY): {
                    "reversal": {
                        "event": name,
                        "link": "reverses_sub",
                        "reversedProperty": "reversed",
                        "isReversalProperty": "is_reversal",
                        "order": "latest_first",
                        "chain": {
                            "parent": parent_type,
                            "parentLink": "account",
                            "previousLink": "prev_sub",
                            "latestLink": latest_link,
                            "revisionProperty": rev_prop
                        }
                    }
                }
            }
        }),
    )
}

fn lineage_account_for_sub(latest_links: &[(&str, &str)], rev_props: &[&str]) -> ArtifactEnvelope {
    let props: Vec<Value> = rev_props
        .iter()
        .map(|p| json!({ "id": p, "type": { "kind": "integer" } }))
        .collect();
    let links: Vec<Value> = latest_links
        .iter()
        .map(|(id, target)| {
            json!({
                "id": id,
                "target": target,
                "cardinality": { "from": "many", "to": "one" }
            })
        })
        .collect();
    env(
        &ArtifactKind::Entity,
        "acme.Account.entity",
        "Account",
        json!({
            "entityVersion": "2.0",
            "objectType": {
                "name": "acme.Account",
                "implements": ["core.Entity"],
                "properties": props,
                "links": links
            }
        }),
    )
}

fn check_rev_lineage_case(case: u8) {
    match case {
        0 => check_rev_lineage_both_candidates(),
        1 => check_rev_lineage_candidate_sub(),
        2 => check_rev_lineage_multilevel(),
        3 => check_rev_lineage_siblings_ok(),
        4 => check_agg_lineage_collision(),
        5 => check_chain_rev_collides_agg(),
        _ => check_two_chains_colliding(),
    }
}

fn check_rev_lineage_both_candidates() {
    let rev_slot = "/payload/extensions/norn.v2~11.0.0/reversal";
    let acct = lineage_account_for_sub(&[("latest_sub", "acme.SubEvent")], &["rev_sub"]);
    let base_ev = event_with_any_reversal("acme.BaseEvent", None, true);
    let sub_ev = event_sub_with_latest_first(
        "acme.SubEvent",
        "acme.BaseEvent",
        "acme.Account",
        "latest_sub",
        "rev_sub",
    );
    let errors = check_set(
        &[
            core_entity_interface(),
            ops_policy(&["acme.Account", "acme.BaseEvent", "acme.SubEvent"]),
            acct,
            base_ev,
            sub_ev,
        ],
        &[],
    );
    assert!(
        errors.iter().any(|d| {
            d.code.as_str() == "v2.core.admit"
                && d.span.as_ref().is_some_and(|s| s.pointer == rev_slot)
                && d.message.contains("collides with ancestor reversal")
        }),
        "ancestor+descendant reversal must be refused: {errors:?}"
    );
}

fn check_rev_lineage_candidate_sub() {
    let rev_slot = "/payload/extensions/norn.v2~11.0.0/reversal";
    let base = vec![
        core_entity_interface(),
        ops_policy(&["acme.BaseEvent"]),
        event_with_any_reversal("acme.BaseEvent", None, true),
    ];
    let sub_ev = event_with_any_reversal("acme.SubEvent", Some("acme.BaseEvent"), true);
    let pol = extra_read_policy("acme.sub_ev", &["acme.SubEvent"]);
    let errors = check_set(&[sub_ev, pol], &base);
    assert!(
        errors.iter().any(|d| {
            d.code.as_str() == "v2.core.admit"
                && d.artifact_id.as_deref() == Some("acme.SubEvent.entity")
                && d.span.as_ref().is_some_and(|s| s.pointer == rev_slot)
        }),
        "candidate subtype colliding with base ancestor reversal must fail on candidate: {errors:?}"
    );
}

fn check_rev_lineage_multilevel() {
    let rev_slot = "/payload/extensions/norn.v2~11.0.0/reversal";
    let base_ev = event_with_any_reversal("acme.BaseEvent", None, true);
    let mid_ev = event_with_any_reversal("acme.MidEvent", Some("acme.BaseEvent"), false);
    let grand_ev = event_with_any_reversal("acme.GrandEvent", Some("acme.MidEvent"), true);
    let errors = check_set(
        &[
            core_entity_interface(),
            ops_policy(&["acme.BaseEvent", "acme.MidEvent", "acme.GrandEvent"]),
            base_ev,
            mid_ev,
            grand_ev,
        ],
        &[],
    );
    assert!(
        errors.iter().any(|d| {
            d.code.as_str() == "v2.core.admit"
                && d.artifact_id.as_deref() == Some("acme.GrandEvent.entity")
                && d.span.as_ref().is_some_and(|s| s.pointer == rev_slot)
        }),
        "multi-level ancestor/descendant reversal must be refused: {errors:?}"
    );
}

fn check_rev_lineage_siblings_ok() {
    let base_ev = event_with_any_reversal("acme.BaseEvent", None, false);
    let sib_a = event_with_any_reversal("acme.EventA", Some("acme.BaseEvent"), true);
    let sib_b = event_with_any_reversal("acme.EventB", Some("acme.BaseEvent"), true);
    let errors = check_set(
        &[
            core_entity_interface(),
            ops_policy(&["acme.BaseEvent", "acme.EventA", "acme.EventB"]),
            base_ev,
            sib_a,
            sib_b,
        ],
        &[],
    );
    assert!(
        errors.is_empty(),
        "sibling subtypes with independent reversals should be admitted: {errors:?}"
    );
}

fn check_agg_lineage_collision() {
    let base = base_bucket_and_line(&[], &["bucket"], Some("additive"), None);
    let sub_bucket = env(
        &ArtifactKind::Entity,
        "acme.SubBucket.entity",
        "SubBucket",
        json!({
            "entityVersion": "2.0",
            "objectType": {
                "name": "acme.SubBucket",
                "extends": "acme.Bucket",
                "properties": []
            },
            "extensions": {
                (EXTENSION_KEY): {
                    "derivedAggregates": [{
                        "parent": "acme.SubBucket",
                        "property": "total",
                        "from": "acme.Line",
                        "via": "bucket",
                        "op": { "kind": "sum", "field": "amount" }
                    }]
                }
            }
        }),
    );
    let pol = extra_read_policy("acme.sub_b", &["acme.SubBucket"]);
    let errors = check_set(&[sub_bucket, pol], &base);
    assert!(
        errors.iter().any(|d| {
            d.code.as_str() == "v2.core.admit"
                && d.artifact_id.as_deref() == Some("acme.SubBucket.entity")
                && d.message.contains("ancestor derived aggregate")
        }),
        "descendant derived aggregate colliding on property must be refused: {errors:?}"
    );
}

fn check_chain_rev_collides_agg() {
    let acct = env(
        &ArtifactKind::Entity,
        "acme.Account.entity",
        "Account",
        json!({
            "entityVersion": "2.0",
            "objectType": {
                "name": "acme.Account",
                "implements": ["core.Entity"],
                "properties": [{ "id": "count", "type": { "kind": "integer" } }],
                "links": [{
                    "id": "latest_entry",
                    "target": "acme.Entry",
                    "cardinality": { "from": "many", "to": "one" }
                }]
            },
            "extensions": {
                (EXTENSION_KEY): {
                    "derivedAggregates": [{
                        "parent": "acme.Account",
                        "property": "count",
                        "from": "acme.Entry",
                        "via": "account",
                        "op": { "kind": "count" }
                    }]
                }
            }
        }),
    );
    let entry = env(
        &ArtifactKind::Entity,
        "acme.Entry.entity",
        "Entry",
        json!({
            "entityVersion": "2.0",
            "objectType": {
                "name": "acme.Entry",
                "implements": ["core.Entity"],
                "properties": [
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
                            "revisionProperty": "count"
                        }
                    }
                }
            }
        }),
    );
    let errors = check_set(
        &[
            core_entity_interface(),
            ops_policy(&["acme.Account", "acme.Entry"]),
            acct,
            entry,
        ],
        &[],
    );
    assert!(
        errors.iter().any(|d| {
            d.code.as_str() == "v2.core.admit"
                && d.message.contains("derived aggregate")
                && d.message.contains("revision")
        }),
        "chain revisionProperty colliding with derived aggregate must be refused: {errors:?}"
    );
}

fn check_two_chains_colliding() {
    let acct = lineage_account_for_sub(
        &[("latest_a", "acme.EventA"), ("latest_b", "acme.EventB")],
        &["shared_rev"],
    );
    let base_ev = event_with_any_reversal("acme.BaseEvent", None, false);
    let ev_a = event_sub_with_latest_first(
        "acme.EventA",
        "acme.BaseEvent",
        "acme.Account",
        "latest_a",
        "shared_rev",
    );
    let ev_b = event_sub_with_latest_first(
        "acme.EventB",
        "acme.BaseEvent",
        "acme.Account",
        "latest_b",
        "shared_rev",
    );
    let errors = check_set(
        &[
            core_entity_interface(),
            ops_policy(&[
                "acme.Account",
                "acme.BaseEvent",
                "acme.EventA",
                "acme.EventB",
            ]),
            acct,
            base_ev,
            ev_a,
            ev_b,
        ],
        &[],
    );
    assert!(
        errors.iter().any(|d| {
            d.code.as_str() == "v2.core.admit"
                && d.message.contains("collides with another reversal chain")
        }),
        "two chains sharing revisionProperty must be refused: {errors:?}"
    );
}

#[test]
fn reversal_and_aggregate_lineage_collisions_are_refused() {
    check_property([0_u8, 1, 2, 3, 4, 5, 6], check_rev_lineage_case);
}

fn valid_begin_count_action(action_id: &str, subject_type: &str) -> ArtifactEnvelope {
    let short = action_id.rsplit('.').next().unwrap_or(action_id);
    v2_action(
        action_id,
        short,
        &json!([
            { "name": "sub", "mode": "pin", "objectType": subject_type },
            { "name": "auth", "mode": "pin", "objectType": "acme.CountAuthority" }
        ]),
        &json!({
            "decisionBasis": "beginCount",
            "systemParams": {
                "__norn_decision_basis_v1": { "kind": "bool" },
                "__norn_actor_id": { "kind": "text", "maxBytes": 128 }
            },
            "countBinding": {
                "subject": "sub",
                "actorField": "counted_by",
                "authority": "auth",
                "principalField": "principal_id",
                "issuerField": "issuer_id",
                "activeField": "grant_state",
                "scopeField": "scope_id",
                "authorityScopeField": "auth_scope_id"
            },
            "writes": [
                {
                    "binding": "sub",
                    "objectType": subject_type,
                    "property": "status",
                    "rule": {
                        "ruleId": "w_status",
                        "ruleVersion": "3",
                        "params": {},
                        "output": { "kind": "enum", "values": ["open", "counting", "closed"] },
                        "slice": [],
                        "program": {
                            "params": [],
                            "body": {
                                "result": 0,
                                "lets": [{
                                    "id": 0,
                                    "ty": { "kind": "enum", "values": ["open", "counting", "closed"] },
                                    "op": { "kind": "const", "value": { "kind": "enum", "value": "counting" } }
                                }]
                            }
                        }
                    }
                },
                {
                    "binding": "sub",
                    "objectType": subject_type,
                    "property": "counted_by",
                    "rule": {
                        "ruleId": "w_actor",
                        "ruleVersion": "3",
                        "params": { "__norn_actor_id": { "kind": "text", "maxBytes": 128 } },
                        "output": { "kind": "text", "maxBytes": 128 },
                        "slice": [],
                        "program": {
                            "params": [{ "name": "__norn_actor_id", "ty": { "kind": "text", "maxBytes": 128 } }],
                            "body": {
                                "result": 0,
                                "lets": [{
                                    "id": 0,
                                    "ty": { "kind": "text", "maxBytes": 128 },
                                    "op": { "kind": "param", "param": 0 }
                                }]
                            }
                        }
                    }
                }
            ]
        }),
    )
}

fn count_authority_entity() -> ArtifactEnvelope {
    env(
        &ArtifactKind::Entity,
        "acme.CountAuthority.entity",
        "CountAuthority",
        json!({
            "entityVersion": "2.0",
            "objectType": {
                "name": "acme.CountAuthority",
                "implements": ["core.Entity"],
                "properties": [
                    { "id": "principal_id", "type": { "kind": "text" } },
                    { "id": "issuer_id", "type": { "kind": "text" } },
                    { "id": "auth_scope_id", "type": { "kind": "text" } },
                    { "id": "grant_state", "type": { "kind": "enum", "values": [{ "value": "active" }, { "value": "revoked" }] } }
                ]
            },
            "extensions": {
                (EXTENSION_KEY): {
                    "object": {
                        "name": "acme.CountAuthority",
                        "properties": {
                            "principal_id": { "type": { "kind": "text", "maxBytes": 128 } },
                            "issuer_id": { "type": { "kind": "text", "maxBytes": 128 } },
                            "auth_scope_id": { "type": { "kind": "text", "maxBytes": 128 } },
                            "grant_state": { "type": { "kind": "enum", "values": ["active", "revoked"] } }
                        }
                    }
                }
            }
        }),
    )
}

fn polymorphic_line_subtypes() -> (ArtifactEnvelope, ArtifactEnvelope, ArtifactEnvelope) {
    let v2_line_props = json!({
        "flag": { "type": { "kind": "bool" } },
        "status": { "type": { "kind": "enum", "values": ["open", "counting", "closed"] } },
        "counted_by": { "type": { "kind": "text", "maxBytes": 128 } },
        "scope_id": { "type": { "kind": "text", "maxBytes": 128 } }
    });
    let base_line = env(
        &ArtifactKind::Entity,
        "acme.BaseLine.entity",
        "BaseLine",
        json!({
            "entityVersion": "2.0",
            "objectType": {
                "name": "acme.BaseLine",
                "implements": ["acme.Trackable"],
                "properties": [
                    { "id": "flag", "type": { "kind": "boolean" } },
                    { "id": "status", "type": { "kind": "enum", "values": [{ "value": "open" }, { "value": "counting" }, { "value": "closed" }] } },
                    { "id": "counted_by", "type": { "kind": "text" } },
                    { "id": "scope_id", "type": { "kind": "text" } }
                ],
                "links": [{
                    "id": "bucket",
                    "target": "acme.Bucket",
                    "cardinality": { "from": "many", "to": "one", "required": true }
                }]
            },
            "extensions": {
                (EXTENSION_KEY): {
                    "object": { "name": "acme.BaseLine", "properties": v2_line_props }
                }
            }
        }),
    );
    let tracked = env(
        &ArtifactKind::Entity,
        "acme.TrackedLine.entity",
        "TrackedLine",
        json!({
            "entityVersion": "2.0",
            "objectType": { "name": "acme.TrackedLine", "extends": "acme.BaseLine", "properties": [] }
        }),
    );
    let plain = env(
        &ArtifactKind::Entity,
        "acme.PlainLine.entity",
        "PlainLine",
        json!({
            "entityVersion": "2.0",
            "objectType": { "name": "acme.PlainLine", "extends": "acme.BaseLine", "properties": [] },
            "extensions": {
                (EXTENSION_KEY): {
                    "object": {
                        "name": "acme.PlainLine",
                        "extends": "acme.BaseLine",
                        "properties": v2_line_props
                    }
                }
            }
        }),
    );
    (base_line, tracked, plain)
}

fn polymorphic_line_world() -> Vec<ArtifactEnvelope> {
    let iface = env(
        &ArtifactKind::Entity,
        "acme.Trackable.entity",
        "Trackable",
        json!({
            "entityVersion": "2.0",
            "interface": { "name": "acme.Trackable", "extends": ["core.Entity"] }
        }),
    );
    let bucket = env(
        &ArtifactKind::Entity,
        "acme.Bucket.entity",
        "Bucket",
        json!({
            "entityVersion": "2.0",
            "objectType": {
                "name": "acme.Bucket",
                "implements": ["core.Entity"],
                "properties": [{ "id": "item_count", "type": { "kind": "integer" } }]
            },
            "extensions": {
                (EXTENSION_KEY): {
                    "derivedAggregates": [{
                        "parent": "acme.Bucket",
                        "property": "item_count",
                        "from": "acme.TrackedLine",
                        "via": "bucket",
                        "op": { "kind": "count" }
                    }]
                }
            }
        }),
    );
    let (base_line, tracked, plain) = polymorphic_line_subtypes();
    vec![
        core_entity_interface(),
        iface,
        marking_artifact("acme.secret", "Secret"),
        ops_policy(&[
            "acme.Bucket",
            "acme.BaseLine",
            "acme.TrackedLine",
            "acme.PlainLine",
            "acme.CountAuthority",
        ]),
        count_authority_entity(),
        bucket,
        base_line,
        tracked,
        plain,
    ]
}

fn check_supertype_guard_case(case: u8) {
    let base = polymorphic_line_world();
    match case {
        0 => check_supertype_confidential(&base, "acme.BaseLine"),
        1 => check_supertype_confidential(&base, "acme.Trackable"),
        2 => check_supertype_begin_count(&base),
        3 => check_supertype_owned_rows(&base),
        4 => check_supertype_sealed_write(),
        5 => check_candidate_subtype_vs_base_action(),
        _ => check_benign_supertype_and_sibling_controls(&base),
    }
}

fn check_supertype_confidential(base: &[ArtifactEnvelope], bound_type: &str) {
    let action = v2_action(
        "acme.secret_super",
        "secret_super",
        &json!([{ "name": "l", "mode": "pin", "objectType": bound_type }]),
        &json!({ "confidentialOutcome": ["acme.secret"] }),
    );
    let errors = check_set(&[action], base);
    assert!(
        errors.iter().any(|d| {
            d.code.as_str() == "v2.ifc.flow"
                && d.message.contains(
                    "confidentialOutcome cannot be used on actions touching derived aggregates or reversible events",
                )
        }),
        "confidentialOutcome on {bound_type} must be refused by agg_rev: {errors:?}"
    );
}

fn check_supertype_begin_count(base: &[ArtifactEnvelope]) {
    let action = valid_begin_count_action("acme.count_base", "acme.BaseLine");
    let errors = check_set(&[action], base);
    assert!(
        errors.iter().any(|d| {
            d.code.as_str() == "v2.core.admit"
                && d.message.contains("count decisionBasis cannot be used")
        }),
        "beginCount on ancestor of kernel-active type must be refused by agg_rev: {errors:?}"
    );
}

fn check_supertype_owned_rows(base: &[ArtifactEnvelope]) {
    let holder = env(
        &ArtifactKind::Entity,
        "acme.Holder.entity",
        "Holder",
        json!({
            "entityVersion": "2.0",
            "objectType": {
                "name": "acme.Holder",
                "implements": ["core.Entity"],
                "properties": []
            },
            "extensions": {
                (EXTENSION_KEY): {
                    "object": {
                        "name": "acme.Holder",
                        "ownedRows": {
                            "lines": { "childType": "acme.BaseLine" }
                        }
                    }
                }
            }
        }),
    );
    let action = v2_action(
        "acme.replace_base_rows",
        "replace_base_rows",
        &json!([{ "name": "h", "mode": "pin", "objectType": "acme.Holder" }]),
        &json!({
            "ownedRows": [{
                "binding": "h",
                "collection": "lines",
                "childType": "acme.BaseLine",
                "input": "rows"
            }]
        }),
    );
    let pol = extra_read_policy("acme.holder", &["acme.Holder"]);
    let errors = check_set(&[holder, action, pol], base);
    assert!(
        errors.iter().any(|d| {
            d.code.as_str() == "v2.core.admit"
                && d.artifact_id.as_deref() == Some("acme.Holder.entity")
                && d.message.contains("ownedRows child acme.BaseLine")
        }),
        "entity ownedRows targeting ancestor must be refused: {errors:?}"
    );
    assert!(
        errors.iter().any(|d| {
            d.code.as_str() == "v2.core.admit"
                && d.artifact_id.as_deref() == Some("acme.replace_base_rows.action")
                && d.message
                    .contains("ownedRows write cannot target acme.BaseLine")
        }),
        "action ownedRows targeting ancestor must be refused: {errors:?}"
    );
}

fn int_const_rule(rule_id: &str, value: i64) -> Value {
    json!({
        "ruleId": rule_id,
        "ruleVersion": "3",
        "params": {},
        "output": { "kind": "int", "lo": 0, "hi": 10 },
        "slice": [],
        "program": {
            "params": [],
            "body": {
                "result": 0,
                "lets": [{
                    "id": 0,
                    "ty": { "kind": "int", "lo": 0, "hi": 10 },
                    "op": { "kind": "const", "value": { "kind": "int", "value": value } }
                }]
            }
        }
    })
}

fn check_supertype_sealed_write() {
    let base_bucket = env(
        &ArtifactKind::Entity,
        "acme.BaseBucket.entity",
        "BaseBucket",
        json!({
            "entityVersion": "2.0",
            "objectType": {
                "name": "acme.BaseBucket",
                "implements": ["core.Entity"],
                "properties": [{ "id": "item_count", "type": { "kind": "integer" } }]
            }
        }),
    );
    let sub_bucket = env(
        &ArtifactKind::Entity,
        "acme.SubBucket.entity",
        "SubBucket",
        json!({
            "entityVersion": "2.0",
            "objectType": { "name": "acme.SubBucket", "extends": "acme.BaseBucket", "properties": [] },
            "extensions": {
                (EXTENSION_KEY): {
                    "derivedAggregates": [{
                        "parent": "acme.SubBucket",
                        "property": "item_count",
                        "from": "acme.Line",
                        "via": "bucket",
                        "op": { "kind": "count" }
                    }]
                }
            }
        }),
    );
    let line = env(
        &ArtifactKind::Entity,
        "acme.Line.entity",
        "Line",
        json!({
            "entityVersion": "2.0",
            "objectType": {
                "name": "acme.Line",
                "implements": ["core.Entity"],
                "properties": [],
                "links": [{
                    "id": "bucket",
                    "target": "acme.SubBucket",
                    "cardinality": { "from": "many", "to": "one", "required": true }
                }]
            }
        }),
    );
    let tamper = v2_action(
        "acme.tamper_base_bucket",
        "tamper_base_bucket",
        &json!([{ "name": "b", "mode": "pin", "objectType": "acme.BaseBucket" }]),
        &json!({
            "writes": [{ "binding": "b", "property": "item_count", "rule": int_const_rule("w_cnt", 5) }]
        }),
    );
    let errors = check_set(
        &[
            core_entity_interface(),
            ops_policy(&["acme.BaseBucket", "acme.SubBucket", "acme.Line"]),
            base_bucket,
            sub_bucket,
            line,
            tamper,
        ],
        &[],
    );
    assert!(
        errors.iter().any(|d| {
            d.code.as_str() == "v2.core.admit"
                && d.message.contains("kernel-managed property `item_count`")
        }),
        "writing subtype-sealed property through ancestor binding must be refused: {errors:?}"
    );
    check_supertype_sealed_link_write();
}

fn check_supertype_sealed_link_write() {
    let base_ev = event_with_any_reversal("acme.BaseEvent", None, false);
    let sub_ev = event_with_any_reversal("acme.SubEvent", Some("acme.BaseEvent"), true);
    let tamper_link = v2_action(
        "acme.tamper_base_reverses",
        "tamper_base_reverses",
        &json!([
            { "name": "a", "mode": "pin", "objectType": "acme.BaseEvent" },
            { "name": "b", "mode": "pin", "objectType": "acme.BaseEvent" }
        ]),
        &json!({
            "linkWrites": [{ "alias": "a", "link": "reverses", "target": "b" }]
        }),
    );
    let errors = check_set(
        &[
            core_entity_interface(),
            ops_policy(&["acme.BaseEvent", "acme.SubEvent"]),
            base_ev,
            sub_ev,
            tamper_link,
        ],
        &[],
    );
    assert!(
        errors.iter().any(|d| {
            d.code.as_str() == "v2.core.admit"
                && d.message.contains("kernel-managed link `reverses`")
        }),
        "writing subtype-sealed link through ancestor binding must be refused: {errors:?}"
    );
}

fn check_candidate_subtype_vs_base_action() {
    let base_line = env(
        &ArtifactKind::Entity,
        "acme.BaseLine.entity",
        "BaseLine",
        json!({
            "entityVersion": "2.0",
            "objectType": {
                "name": "acme.BaseLine",
                "implements": ["core.Entity"],
                "properties": [{ "id": "flag", "type": { "kind": "boolean" } }]
            }
        }),
    );
    let existing_secret = v2_action(
        "acme.existing_secret",
        "existing_secret",
        &json!([{ "name": "l", "mode": "pin", "objectType": "acme.BaseLine" }]),
        &json!({ "confidentialOutcome": ["acme.secret"] }),
    );
    let initial_base = vec![
        core_entity_interface(),
        marking_artifact("acme.secret", "Secret"),
        ops_policy(&["acme.BaseLine"]),
        base_line,
        existing_secret,
    ];
    let cand_bucket = env(
        &ArtifactKind::Entity,
        "acme.NewBucket.entity",
        "NewBucket",
        json!({
            "entityVersion": "2.0",
            "objectType": {
                "name": "acme.NewBucket",
                "implements": ["core.Entity"],
                "properties": [{ "id": "item_count", "type": { "kind": "integer" } }]
            },
            "extensions": {
                (EXTENSION_KEY): {
                    "derivedAggregates": [{
                        "parent": "acme.NewBucket",
                        "property": "item_count",
                        "from": "acme.TrackedLine",
                        "via": "bucket",
                        "op": { "kind": "count" }
                    }]
                }
            }
        }),
    );
    let cand_tracked = env(
        &ArtifactKind::Entity,
        "acme.TrackedLine.entity",
        "TrackedLine",
        json!({
            "entityVersion": "2.0",
            "objectType": {
                "name": "acme.TrackedLine",
                "extends": "acme.BaseLine",
                "properties": [],
                "links": [{
                    "id": "bucket",
                    "target": "acme.NewBucket",
                    "cardinality": { "from": "many", "to": "one", "required": true }
                }]
            }
        }),
    );
    let pol = extra_read_policy("acme.tracked", &["acme.NewBucket", "acme.TrackedLine"]);
    let errors = check_set(&[cand_bucket, cand_tracked, pol], &initial_base);
    assert!(
        errors.iter().any(|d| {
            d.code.as_str() == "v2.ifc.flow"
                && d.message.contains("confidentialOutcome cannot be used")
        }),
        "candidate subtype must trigger refusal against pre-existing base confidentialOutcome action: {errors:?}"
    );
}

fn check_benign_supertype_and_sibling_controls(base: &[ArtifactEnvelope]) {
    let benign_base_action = v2_action(
        "acme.benign_base",
        "benign_base",
        &json!([{ "name": "l", "mode": "pin", "objectType": "acme.BaseLine" }]),
        &json!({}),
    );
    let sibling_secret = v2_action(
        "acme.sibling_secret",
        "sibling_secret",
        &json!([{ "name": "l", "mode": "pin", "objectType": "acme.PlainLine" }]),
        &json!({ "confidentialOutcome": ["acme.secret"] }),
    );
    let sibling_holder = env(
        &ArtifactKind::Entity,
        "acme.SibHolder.entity",
        "SibHolder",
        json!({
            "entityVersion": "2.0",
            "objectType": {
                "name": "acme.SibHolder",
                "implements": ["core.Entity"],
                "properties": []
            },
            "extensions": {
                (EXTENSION_KEY): {
                    "object": {
                        "name": "acme.SibHolder",
                        "ownedRows": {
                            "plain_lines": { "childType": "acme.PlainLine" }
                        }
                    }
                }
            }
        }),
    );
    let pol = extra_read_policy("acme.sib_holder", &["acme.SibHolder"]);
    let errors = check_set(
        &[benign_base_action, sibling_secret, sibling_holder, pol],
        base,
    );
    assert!(
        errors.is_empty(),
        "benign base action and non-active sibling subtype must be admitted cleanly: {errors:?}"
    );
    let sibling_count = valid_begin_count_action("acme.count_plain", "acme.PlainLine");
    let count_errors = check_set(&[sibling_count], base);
    assert!(
        !count_errors.iter().any(|d| {
            d.message.contains("count decisionBasis cannot be used")
                || d.span
                    .as_ref()
                    .is_some_and(|s| s.pointer.ends_with("/decisionBasis"))
        }),
        "non-active sibling beginCount must not trigger agg_rev refusal: {count_errors:?}"
    );
}

#[test]
fn kernel_active_supertypes_and_interfaces_enforce_guards_without_false_positives() {
    check_property([0_u8, 1, 2, 3, 4, 5, 6], check_supertype_guard_case);
}

fn check_catalog_case(case: u8) {
    match case {
        0 => check_catalog_direct_aggregate(),
        1 => check_catalog_inherited_aggregate(),
        2 => check_catalog_reversal_field(),
        _ => check_catalog_non_sealed_ok(),
    }
}

fn check_catalog_direct_aggregate() {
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
                    { "id": "code", "type": { "kind": "text" } },
                    { "id": "item_count", "type": { "kind": "integer" } }
                ]
            },
            "extensions": {
                (EXTENSION_KEY): {
                    "object": {
                        "name": "acme.Bucket",
                        "catalog": {
                            "seed_1": {
                                "tier": "config",
                                "action": "acme.upsert_bucket",
                                "fields": { "code": "MAIN", "item_count": 7 }
                            }
                        }
                    },
                    "derivedAggregates": [{
                        "parent": "acme.Bucket",
                        "property": "item_count",
                        "from": "acme.Line",
                        "via": "bucket",
                        "op": { "kind": "count" }
                    }]
                }
            }
        }),
    );
    let line = env(
        &ArtifactKind::Entity,
        "acme.Line.entity",
        "Line",
        json!({
            "entityVersion": "2.0",
            "objectType": {
                "name": "acme.Line",
                "implements": ["core.Entity"],
                "properties": [],
                "links": [{
                    "id": "bucket",
                    "target": "acme.Bucket",
                    "cardinality": { "from": "many", "to": "one", "required": true }
                }]
            }
        }),
    );
    let errors = check_set(
        &[
            core_entity_interface(),
            ops_policy(&["acme.Bucket", "acme.Line"]),
            bucket,
            line,
        ],
        &[],
    );
    assert!(
        errors.iter().any(|d| {
            d.code.as_str() == "v2.core.admit"
                && d.message.contains("catalog row `seed_1`")
                && d.message.contains("item_count")
        }),
        "catalog row setting derived aggregate must be refused: {errors:?}"
    );
}

fn check_catalog_inherited_aggregate() {
    let base = base_bucket_and_line(&[], &["bucket"], Some("additive"), None);
    let sub_bucket = env(
        &ArtifactKind::Entity,
        "acme.SubBucket.entity",
        "SubBucket",
        json!({
            "entityVersion": "2.0",
            "objectType": {
                "name": "acme.SubBucket",
                "extends": "acme.Bucket",
                "properties": []
            },
            "extensions": {
                (EXTENSION_KEY): {
                    "object": {
                        "name": "acme.SubBucket",
                        "catalog": {
                            "sub_seed": {
                                "tier": "master",
                                "action": "acme.upsert_sub",
                                "fields": { "total": 10 }
                            }
                        }
                    }
                }
            }
        }),
    );
    let pol = extra_read_policy("acme.sub_cat", &["acme.SubBucket"]);
    let errors = check_set(&[sub_bucket, pol], &base);
    assert!(
        errors.iter().any(|d| {
            d.code.as_str() == "v2.core.admit"
                && d.message.contains("catalog row `sub_seed`")
                && d.message.contains("total")
        }),
        "subtype catalog row setting inherited derived aggregate must be refused: {errors:?}"
    );
}

fn check_catalog_reversal_field() {
    let base = base_reversible_latest_first(&["acme.audit"]);
    let sub_entry = env(
        &ArtifactKind::Entity,
        "acme.SubEntry.entity",
        "SubEntry",
        json!({
            "entityVersion": "2.0",
            "objectType": {
                "name": "acme.SubEntry",
                "extends": "acme.Entry",
                "properties": []
            },
            "extensions": {
                (EXTENSION_KEY): {
                    "object": {
                        "name": "acme.SubEntry",
                        "catalog": {
                            "bad_ev": {
                                "tier": "config",
                                "action": "acme.upsert_entry",
                                "fields": { "reversed": true }
                            }
                        }
                    }
                }
            }
        }),
    );
    let pol = extra_read_policy("acme.sub_entry_cat", &["acme.SubEntry"]);
    let errors = check_set(&[sub_entry, pol], &base);
    assert!(
        errors.iter().any(|d| {
            d.code.as_str() == "v2.core.admit"
                && d.message.contains("catalog row `bad_ev`")
                && d.message.contains("reversed")
        }),
        "catalog row setting sealed reversal field must be refused: {errors:?}"
    );
}

fn check_catalog_non_sealed_ok() {
    let base = base_bucket_and_line(&[], &["bucket"], Some("additive"), None);
    let sub_bucket = env(
        &ArtifactKind::Entity,
        "acme.SubBucket.entity",
        "SubBucket",
        json!({
            "entityVersion": "2.0",
            "objectType": {
                "name": "acme.SubBucket",
                "extends": "acme.Bucket",
                "properties": []
            },
            "extensions": {
                (EXTENSION_KEY): {
                    "object": {
                        "name": "acme.SubBucket",
                        "catalog": {
                            "ok_seed": {
                                "tier": "config",
                                "action": "acme.upsert_sub",
                                "fields": { "currency": "USD" }
                            }
                        }
                    }
                }
            }
        }),
    );
    let pol = extra_read_policy("acme.sub_cat_ok", &["acme.SubBucket"]);
    let errors = check_set(&[sub_bucket, pol], &base);
    assert!(
        errors.is_empty(),
        "catalog row setting non-sealed field should be admitted: {errors:?}"
    );
}

#[test]
fn catalog_rows_cannot_set_sealed_aggregate_or_reversal_fields() {
    check_property([0_u8, 1, 2, 3], check_catalog_case);
}

fn mc_agg_bucket_law() -> Value {
    json!({
        "ruleId": "acme.bucket.max_items",
        "ruleVersion": "3",
        "params": {},
        "output": { "kind": "bool" },
        "slice": [{ "name": "b", "objectType": "acme.Bucket", "key": "triggerObject" }],
        "program": {
            "params": [],
            "body": {
                "result": 2,
                "lets": [
                    {
                        "id": 0,
                        "ty": { "kind": "int", "lo": 0, "hi": 10 },
                        "op": { "kind": "read", "path": { "alias": "b", "hops": [], "property": "item_count" } }
                    },
                    {
                        "id": 1,
                        "ty": { "kind": "int", "lo": 2, "hi": 2 },
                        "op": { "kind": "const", "value": { "kind": "int", "value": 2 } }
                    },
                    {
                        "id": 2,
                        "ty": { "kind": "bool" },
                        "op": { "kind": "bin", "fun": "le", "lhs": 0, "rhs": 1 }
                    }
                ]
            }
        }
    })
}

fn mc_agg_set_diags() -> Vec<norn_checker::Diagnostic> {
    let bucket = env(
        &ArtifactKind::Entity,
        "acme.Bucket.entity",
        "Bucket",
        json!({
            "entityVersion": "2.0",
            "objectType": {
                "name": "acme.Bucket",
                "implements": ["core.Entity"],
                "properties": [{ "id": "item_count", "type": { "kind": "integer" } }]
            },
            "extensions": {
                (EXTENSION_KEY): {
                    "object": {
                        "name": "acme.Bucket",
                        "properties": {
                            "item_count": { "type": { "kind": "int", "lo": 0, "hi": 10 } }
                        }
                    },
                    "derivedAggregates": [{
                        "parent": "acme.Bucket",
                        "property": "item_count",
                        "from": "acme.Line",
                        "via": "bucket",
                        "op": { "kind": "count" }
                    }],
                    "laws": [mc_agg_bucket_law()]
                }
            }
        }),
    );
    let line = env(
        &ArtifactKind::Entity,
        "acme.Line.entity",
        "Line",
        json!({
            "entityVersion": "2.0",
            "objectType": {
                "name": "acme.Line",
                "implements": ["core.Entity"],
                "properties": [{ "id": "flag", "type": { "kind": "boolean" } }],
                "links": [{
                    "id": "bucket",
                    "target": "acme.Bucket",
                    "cardinality": { "from": "many", "to": "one", "required": true }
                }]
            },
            "extensions": {
                (EXTENSION_KEY): {
                    "object": {
                        "name": "acme.Line",
                        "properties": { "flag": { "type": { "kind": "bool" } } }
                    }
                }
            }
        }),
    );
    let add_line = v2_action(
        "acme.add_line",
        "add_line",
        &json!([
            { "name": "b", "mode": "pin", "objectType": "acme.Bucket" },
            { "name": "l", "mode": "produce", "objectType": "acme.Line" }
        ]),
        &json!({}),
    );
    check_all_diagnostics(
        &[
            core_entity_interface(),
            ops_policy(&["acme.Bucket", "acme.Line"]),
            bucket,
            line,
            add_line,
        ],
        &[],
    )
}

fn mc_rev_set_diags() -> Vec<norn_checker::Diagnostic> {
    let entry = env(
        &ArtifactKind::Entity,
        "acme.Entry.entity",
        "Entry",
        json!({
            "entityVersion": "2.0",
            "objectType": {
                "name": "acme.Entry",
                "implements": ["core.Entity"],
                "properties": [
                    { "id": "reversed", "type": { "kind": "boolean" } },
                    { "id": "is_reversal", "type": { "kind": "boolean" } }
                ],
                "links": [{
                    "id": "reverses",
                    "target": "acme.Entry",
                    "cardinality": { "from": "one", "to": "one" }
                }]
            },
            "extensions": {
                (EXTENSION_KEY): {
                    "object": {
                        "name": "acme.Entry",
                        "properties": {
                            "reversed": { "type": { "kind": "bool" } },
                            "is_reversal": { "type": { "kind": "bool" } }
                        }
                    },
                    "reversal": {
                        "event": "acme.Entry",
                        "link": "reverses",
                        "reversedProperty": "reversed",
                        "isReversalProperty": "is_reversal",
                        "order": "any"
                    },
                    "laws": [{
                        "ruleId": "acme.entry.never_reversed",
                        "ruleVersion": "3",
                        "params": {},
                        "output": { "kind": "bool" },
                        "slice": [{ "name": "e", "objectType": "acme.Entry", "key": "triggerObject" }],
                        "program": {
                            "params": [],
                            "body": {
                                "result": 1,
                                "lets": [
                                    {
                                        "id": 0,
                                        "ty": { "kind": "bool" },
                                        "op": { "kind": "read", "path": { "alias": "e", "hops": [], "property": "reversed" } }
                                    },
                                    {
                                        "id": 1,
                                        "ty": { "kind": "bool" },
                                        "op": { "kind": "un", "fun": "not", "arg": 0 }
                                    }
                                ]
                            }
                        }
                    }]
                }
            }
        }),
    );
    let undo = v2_action(
        "acme.undo_entry",
        "undo_entry",
        &json!([
            { "name": "orig", "mode": "pin", "objectType": "acme.Entry" },
            { "name": "rev", "mode": "produce", "objectType": "acme.Entry" }
        ]),
        &json!({ "reverses": { "target": "orig", "produced": "rev" } }),
    );
    check_all_diagnostics(
        &[
            core_entity_interface(),
            ops_policy(&["acme.Entry"]),
            entry,
            undo,
        ],
        &[],
    )
}

#[test]
fn check_artifact_set_v2_mc_marks_aggregate_and_reversal_laws_bounded_incomplete() {
    check_property([0_u8, 1], |case| {
        let (diags, expected_law) = if case == 0 {
            (mc_agg_set_diags(), "acme.bucket.max_items")
        } else {
            (mc_rev_set_diags(), "acme.entry.never_reversed")
        };
        let errors: Vec<_> = diags
            .iter()
            .filter(|d| d.severity == DiagnosticSeverity::Error)
            .collect();
        assert!(errors.is_empty(), "fixture should be valid: {errors:?}");
        assert!(
            diags.iter().any(|d| {
                d.severity == DiagnosticSeverity::Warning
                    && d.witness
                        .as_ref()
                        .and_then(|w| w.bounded.as_ref())
                        .is_some_and(|b| {
                            b.reason == "unsupported_rule_shape"
                                && b.law_id.as_deref() == Some(expected_law)
                        })
            }),
            "check_artifact_set must emit BoundedIncomplete for {expected_law}: {diags:?}"
        );
    });
}

fn receipt_bucket_world() -> Vec<ArtifactEnvelope> {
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
                    { "id": "item_count", "type": { "kind": "integer" } },
                    { "id": "note", "type": { "kind": "text" } },
                    { "id": "receipt_digest", "type": { "kind": "text" } }
                ]
            },
            "extensions": {
                (EXTENSION_KEY): {
                    "object": {
                        "name": "acme.Bucket",
                        "properties": {
                            "item_count": { "type": { "kind": "int", "lo": 0, "hi": 100 } },
                            "note": { "type": { "kind": "text", "maxBytes": 128 } },
                            "receipt_digest": { "type": { "kind": "text", "maxBytes": 128 } }
                        }
                    },
                    "derivedAggregates": [{
                        "parent": "acme.Bucket",
                        "property": "item_count",
                        "from": "acme.Line",
                        "via": "bucket",
                        "op": { "kind": "count" }
                    }]
                }
            }
        }),
    );
    let line = env(
        &ArtifactKind::Entity,
        "acme.Line.entity",
        "Line",
        json!({
            "entityVersion": "2.0",
            "objectType": {
                "name": "acme.Line",
                "implements": ["core.Entity"],
                "properties": [],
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
        ops_policy(&["acme.Bucket", "acme.Line"]),
        bucket,
        line,
    ]
}

fn check_accept_receipt_case(case: u8) {
    let base = receipt_bucket_world();
    let digest = "sha256:0000000000000000000000000000000000000000000000000000000000000000";
    let (action_id, bindings, receipt) = match case {
        0 => (
            "acme.receipt_sealed_key",
            json!([{ "name": "b", "mode": "pin", "objectType": "acme.Bucket" }]),
            json!({
                "binding": "b",
                "referenceField": "receipt",
                "manifestDigest": digest,
                "digestProperty": "receipt_digest",
                "resultBindings": { "item_count": "ext_total" }
            }),
        ),
        1 => (
            "acme.receipt_benign_key",
            json!([{ "name": "b", "mode": "pin", "objectType": "acme.Bucket" }]),
            json!({
                "binding": "b",
                "referenceField": "receipt",
                "manifestDigest": digest,
                "digestProperty": "receipt_digest",
                "resultBindings": { "note": "item_count" }
            }),
        ),
        2 => (
            "acme.receipt_produce_result",
            json!([{ "name": "b", "mode": "produce", "objectType": "acme.Bucket" }]),
            json!({
                "referenceField": "receipt",
                "manifestDigest": digest,
                "digestProperty": "receipt_digest",
                "resultBindings": { "item_count": "ext_total" }
            }),
        ),
        _ => (
            "acme.receipt_produce_digest",
            json!([{ "name": "b", "mode": "produce", "objectType": "acme.Bucket" }]),
            json!({
                "referenceField": "receipt",
                "manifestDigest": digest,
                "digestProperty": "item_count",
                "resultBindings": {}
            }),
        ),
    };
    let short = action_id.rsplit('.').next().unwrap_or(action_id);
    let action = v2_action(
        action_id,
        short,
        &bindings,
        &json!({
            "inputSchema": { "receipt": { "kind": "text", "maxBytes": 128 } },
            "acceptReceipt": receipt
        }),
    );
    let errors = check_set(&[action], &base);
    if case == 1 {
        assert!(
            !errors
                .iter()
                .any(|d| d.message.contains("kernel-managed property")),
            "benign resultBindings key mapping from member named like sealed field must not be rejected: {errors:?}"
        );
    } else {
        assert!(
            errors.iter().any(|d| {
                d.code.as_str() == "v2.core.admit"
                    && d.message
                        .contains("acceptReceipt cannot write kernel-managed property `item_count`")
            }),
            "case {case} must refuse sealed acceptReceipt write: {errors:?}"
        );
    }
}

#[test]
fn accept_receipt_result_bindings_keys_and_produce_fallback_enforced() {
    check_property([0_u8, 1, 2, 3], check_accept_receipt_case);
}

fn descendant_iface_bucket_world() -> Vec<ArtifactEnvelope> {
    let parent_iface = env(
        &ArtifactKind::Entity,
        "acme.IParentSub.entity",
        "IParentSub",
        json!({
            "entityVersion": "2.0",
            "interface": { "name": "acme.IParentSub", "extends": ["core.Entity"] }
        }),
    );
    let sub_iface = env(
        &ArtifactKind::Entity,
        "acme.ISubBucket.entity",
        "ISubBucket",
        json!({
            "entityVersion": "2.0",
            "interface": { "name": "acme.ISubBucket", "extends": ["acme.IParentSub"] }
        }),
    );
    let sub_bucket = env(
        &ArtifactKind::Entity,
        "acme.SubBucket.entity",
        "SubBucket",
        json!({
            "entityVersion": "2.0",
            "objectType": {
                "name": "acme.SubBucket",
                "extends": "acme.Bucket",
                "implements": ["acme.ISubBucket"],
                "properties": []
            }
        }),
    );
    let mut world = receipt_bucket_world();
    world.push(parent_iface);
    world.push(sub_iface);
    world.push(sub_bucket);
    world.push(extra_read_policy("acme.sub_iface_b", &["acme.SubBucket"]));
    world
}

fn check_descendant_iface_sealed_field(bound_iface: &str) {
    let base = descendant_iface_bucket_world();
    let tamper = v2_action(
        "acme.tamper_sub_iface",
        "tamper_sub_iface",
        &json!([{ "name": "b", "mode": "pin", "objectType": bound_iface }]),
        &json!({
            "writes": [{ "binding": "b", "property": "item_count", "rule": int_const_rule("w_cnt", 9) }]
        }),
    );
    let errors = check_set(&[tamper], &base);
    assert!(
        errors.iter().any(|d| {
            d.code.as_str() == "v2.core.admit"
                && d.message
                    .contains("action cannot directly write kernel-managed property `item_count`")
        }),
        "writing inherited sealed field through descendant interface {bound_iface} must be refused: {errors:?}"
    );
}

fn check_descendant_iface_sealed_link() {
    let sub_iface = env(
        &ArtifactKind::Entity,
        "acme.ISubEvent.entity",
        "ISubEvent",
        json!({
            "entityVersion": "2.0",
            "interface": { "name": "acme.ISubEvent", "extends": ["core.Entity"] }
        }),
    );
    let base_ev = event_with_any_reversal("acme.BaseEvent", None, true);
    let sub_ev = env(
        &ArtifactKind::Entity,
        "acme.SubEvent.entity",
        "SubEvent",
        json!({
            "entityVersion": "2.0",
            "objectType": {
                "name": "acme.SubEvent",
                "extends": "acme.BaseEvent",
                "implements": ["acme.ISubEvent"],
                "properties": []
            }
        }),
    );
    let tamper_link = v2_action(
        "acme.tamper_sub_ev_link",
        "tamper_sub_ev_link",
        &json!([
            { "name": "a", "mode": "pin", "objectType": "acme.ISubEvent" },
            { "name": "b", "mode": "pin", "objectType": "acme.ISubEvent" }
        ]),
        &json!({
            "linkWrites": [{ "alias": "a", "link": "reverses", "target": "b" }]
        }),
    );
    let errors = check_set(
        &[
            core_entity_interface(),
            sub_iface,
            ops_policy(&["acme.BaseEvent", "acme.SubEvent"]),
            base_ev,
            sub_ev,
            tamper_link,
        ],
        &[],
    );
    assert!(
        errors.iter().any(|d| {
            d.code.as_str() == "v2.core.admit"
                && d.message
                    .contains("action cannot directly write kernel-managed link `reverses`")
        }),
        "writing inherited sealed link through descendant interface must be refused: {errors:?}"
    );
}

#[test]
fn descendant_interfaces_cannot_bypass_inherited_sealed_fields_or_links() {
    check_property([0_u8, 1, 2], |case| match case {
        0 => check_descendant_iface_sealed_field("acme.ISubBucket"),
        1 => check_descendant_iface_sealed_field("acme.IParentSub"),
        _ => check_descendant_iface_sealed_link(),
    });
}

fn cycle_attribution_base() -> Vec<ArtifactEnvelope> {
    let alpha = env(
        &ArtifactKind::Entity,
        "acme.Alpha.entity",
        "Alpha",
        json!({
            "entityVersion": "2.0",
            "objectType": {
                "name": "acme.Alpha",
                "implements": ["core.Entity"],
                "properties": [],
                "links": [{
                    "id": "sub_a",
                    "target": "acme.SubA",
                    "cardinality": { "from": "many", "to": "one", "required": true }
                }]
            }
        }),
    );
    let sub_a = env(
        &ArtifactKind::Entity,
        "acme.SubA.entity",
        "SubA",
        json!({
            "entityVersion": "2.0",
            "objectType": {
                "name": "acme.SubA",
                "implements": ["core.Entity"],
                "properties": [{ "id": "alpha_cnt", "type": { "kind": "integer" } }]
            },
            "extensions": {
                (EXTENSION_KEY): {
                    "derivedAggregates": [{
                        "parent": "acme.SubA",
                        "property": "alpha_cnt",
                        "from": "acme.Alpha",
                        "via": "sub_a",
                        "op": { "kind": "count" }
                    }]
                }
            }
        }),
    );
    vec![
        core_entity_interface(),
        ops_policy(&["acme.Alpha", "acme.SubA"]),
        alpha,
        sub_a,
    ]
}

fn check_cycle_attribution_blames_candidate_participant() {
    let base = cycle_attribution_base();
    let sub_sub_a = env(
        &ArtifactKind::Entity,
        "acme.SubSubA.entity",
        "SubSubA",
        json!({
            "entityVersion": "2.0",
            "objectType": {
                "name": "acme.SubSubA",
                "extends": "acme.SubA",
                "properties": [{ "id": "b_cnt", "type": { "kind": "integer" } }],
                "links": [{
                    "id": "to_b",
                    "target": "acme.SubB",
                    "cardinality": { "from": "many", "to": "one", "required": true }
                }]
            },
            "extensions": {
                (EXTENSION_KEY): {
                    "derivedAggregates": [{
                        "parent": "acme.SubSubA",
                        "property": "b_cnt",
                        "from": "acme.SubB",
                        "via": "to_a",
                        "op": { "kind": "count" }
                    }]
                }
            }
        }),
    );
    let sub_b = env(
        &ArtifactKind::Entity,
        "acme.SubB.entity",
        "SubB",
        json!({
            "entityVersion": "2.0",
            "objectType": {
                "name": "acme.SubB",
                "implements": ["core.Entity"],
                "properties": [{ "id": "a_cnt", "type": { "kind": "integer" } }],
                "links": [{
                    "id": "to_a",
                    "target": "acme.SubSubA",
                    "cardinality": { "from": "many", "to": "one", "required": true }
                }]
            },
            "extensions": {
                (EXTENSION_KEY): {
                    "derivedAggregates": [{
                        "parent": "acme.SubB",
                        "property": "a_cnt",
                        "from": "acme.SubSubA",
                        "via": "to_b",
                        "op": { "kind": "count" }
                    }]
                }
            }
        }),
    );
    let pol = extra_read_policy("acme.cyc", &["acme.SubSubA", "acme.SubB"]);
    let errors = check_set(&[sub_sub_a, sub_b, pol], &base);
    let cycle_diag = errors.iter().find(|d| {
        d.code.as_str() == "v2.core.admit"
            && d.message
                .contains("derived aggregate dependency graph contains a cycle")
    });
    assert!(
        cycle_diag.is_some_and(|d| {
            matches!(
                d.artifact_id.as_deref(),
                Some("acme.SubSubA.entity" | "acme.SubB.entity")
            ) && !d.message.contains("acme.Alpha")
        }),
        "cycle must blame candidate cycle participant rather than Alpha DFS root: {errors:?}"
    );
}

fn check_owned_collections_mismatched_child_not_skipped() {
    let base = polymorphic_line_world();
    let holder = env(
        &ArtifactKind::Entity,
        "acme.CraftedHolder.entity",
        "CraftedHolder",
        json!({
            "entityVersion": "2.0",
            "objectType": {
                "name": "acme.CraftedHolder",
                "implements": ["core.Entity"],
                "properties": [],
                "ownedCollections": [{
                    "id": "lines",
                    "childType": "acme.TrackedLine",
                    "parentLink": "holder"
                }]
            },
            "extensions": {
                (EXTENSION_KEY): {
                    "object": {
                        "name": "acme.CraftedHolder",
                        "ownedRows": {
                            "lines": { "childType": "acme.PlainLine" }
                        }
                    }
                }
            }
        }),
    );
    let pol = extra_read_policy("acme.crafted_holder", &["acme.CraftedHolder"]);
    let errors = check_set(&[holder, pol], &base);
    assert!(
        errors.iter().any(|d| {
            d.code.as_str() == "v2.core.admit"
                && d.artifact_id.as_deref() == Some("acme.CraftedHolder.entity")
                && d.span
                    .as_ref()
                    .is_some_and(|s| s.pointer == "/payload/objectType/ownedCollections/0")
                && d.message.contains("ownedRows child acme.TrackedLine")
        }),
        "ownedCollections entry with different childType than ownedRows must not be skipped: {errors:?}"
    );
}

fn check_base_catalog_attributed_to_candidate_chain() {
    let base_ev = event_with_any_reversal("acme.BaseEvent", None, false);
    let acct = env(
        &ArtifactKind::Entity,
        "acme.Account.entity",
        "Account",
        json!({
            "entityVersion": "2.0",
            "objectType": {
                "name": "acme.Account",
                "implements": ["core.Entity"],
                "properties": [{ "id": "rev_sub", "type": { "kind": "integer" } }],
                "links": [{
                    "id": "latest_sub",
                    "target": "acme.BaseEvent",
                    "cardinality": { "from": "many", "to": "one" }
                }]
            },
            "extensions": {
                (EXTENSION_KEY): {
                    "object": {
                        "name": "acme.Account",
                        "catalog": {
                            "seed_acct": {
                                "tier": "config",
                                "action": "acme.seed_acct",
                                "fields": { "rev_sub": 1 }
                            }
                        }
                    }
                }
            }
        }),
    );
    let base = vec![
        core_entity_interface(),
        ops_policy(&["acme.Account", "acme.BaseEvent"]),
        base_ev,
        acct,
    ];
    let sub_ev = event_sub_with_latest_first(
        "acme.SubEvent",
        "acme.BaseEvent",
        "acme.Account",
        "latest_sub",
        "rev_sub",
    );
    let pol = extra_read_policy("acme.sub_ev_cat", &["acme.SubEvent"]);
    let errors = check_set(&[sub_ev, pol], &base);
    assert!(
        errors.iter().any(|d| {
            d.code.as_str() == "v2.core.admit"
                && d.artifact_id.as_deref() == Some("acme.SubEvent.entity")
                && d.message.contains("catalog row `seed_acct`")
                && d.message.contains("rev_sub")
        }),
        "base catalog conflict introduced by candidate reversal chain must attribute to candidate: {errors:?}"
    );
}

#[test]
fn cycle_attribution_owned_collections_dedup_and_catalog_candidate_attribution() {
    check_property([0_u8, 1, 2], |case| match case {
        0 => check_cycle_attribution_blames_candidate_participant(),
        1 => check_owned_collections_mismatched_child_not_skipped(),
        _ => check_base_catalog_attributed_to_candidate_chain(),
    });
}
