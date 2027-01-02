use std::collections::{BTreeMap, BTreeSet};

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
            "lo": "0.00",
            "hi": "1000.00",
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
                    { "id": "currency", "type": { "kind": "enum", "values": ["USD", "EUR"] } },
                    {
                        "id": "total",
                        "markings": parent_markings,
                        "type": {
                            "kind": "decimal",
                            "scale": 2,
                            "lo": "-10000.00",
                            "hi": "10000.00",
                            "currencySource": { "links": [], "property": "currency" },
                            "additivity": { "kind": "additive" }
                        }
                    }
                ]
            },
            "derivedAggregates": [agg]
        }),
    );
    let mut line_props = vec![line_amount];
    if line_currency_links.is_empty() {
        line_props.push(json!({
            "id": "currency",
            "type": { "kind": "enum", "values": ["USD", "EUR"] }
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
                    "to": "acme.Bucket",
                    "cardinality": { "from": "many", "to": "one" },
                    "required": true
                }]
            }
        }),
    );
    vec![core_entity_interface(), bucket, line]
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
                        "type": { "kind": "integer", "lo": 0, "hi": 1000000 }
                    }
                ],
                "links": [{
                    "id": "latest_entry",
                    "to": "acme.Entry",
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
                    { "id": "qty", "type": { "kind": "integer", "lo": 1, "hi": 1000 } },
                    { "id": "reversed", "type": { "kind": "boolean" } },
                    { "id": "is_reversal", "type": { "kind": "boolean" } }
                ],
                "links": [
                    {
                        "id": "account",
                        "to": "acme.Account",
                        "cardinality": { "from": "many", "to": "one" },
                        "required": true
                    },
                    {
                        "id": "reverses",
                        "to": "acme.Entry",
                        "cardinality": { "from": "one", "to": "one" }
                    },
                    {
                        "id": "prev_entry",
                        "to": "acme.Entry",
                        "cardinality": { "from": "one", "to": "one" }
                    }
                ]
            },
            "reversals": [{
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
            }]
        }),
    );
    vec![core_entity_interface(), parent, event]
}

fn simple_action(id: &str, name: &str, payload: Value) -> ArtifactEnvelope {
    env(&ArtifactKind::Action, id, name, payload)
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
            let errors = check_set(&[secret_subline()], &base);
            assert!(
                !errors.is_empty(),
                "unmarked parent must be refused when subtype adds marking"
            );
            let marked_base =
                base_bucket_and_line(&["acme.secret"], &["bucket"], Some("additive"), None);
            let ok = check_set(&[secret_subline()], &marked_base);
            assert!(ok.is_empty(), "marked parent should admit subtype: {ok:?}");
        }
        2 => {
            let set = base_bucket_and_line(&[], &[], Some("additive"), None);
            let errors = check_set(&set, &[]);
            assert!(
                !errors.is_empty(),
                "local child currency path must not match parent currency path"
            );
        }
        3 => {
            let set = base_bucket_and_line(&[], &["bucket"], None, None);
            let errors = check_set(&set, &[]);
            assert!(
                !errors.is_empty(),
                "currency-bearing decimal without additive additivity must be refused"
            );
            let non_add = base_bucket_and_line(&[], &["bucket"], Some("non_additive"), None);
            let errors_non_add = check_set(&non_add, &[]);
            assert!(!errors_non_add.is_empty());
        }
        4 => {
            let read_setting_filter = json!({
                "params": [],
                "body": {
                    "result": 0,
                    "lets": [{
                        "id": 0,
                        "ty": { "kind": "bool" },
                        "op": { "kind": "readSetting", "setting": "acme.flag" }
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
                !errors.is_empty(),
                "ReadSetting inside aggregate filter must be refused"
            );
        }
        5 => {
            let base = base_bucket_and_line(&[], &["bucket"], Some("additive"), None);
            let action = simple_action(
                "acme.tamper_alias.action",
                "tamper_alias",
                json!({
                    "actionVersion": "2.0",
                    "actionId": "acme.tamper_alias",
                    "bindings": [
                        { "alias": "b", "kind": "pin", "objectType": "acme.Bucket" }
                    ],
                    "writes": [{
                        "alias": "b",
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
                                        "op": { "kind": "const", "value": { "kind": "decimal", "scale": 2, "value": "1.00" } }
                                    }]
                                }
                            }
                        }
                    }]
                }),
            );
            let errors = check_set(&[action], &base);
            assert!(
                !errors.is_empty(),
                "direct write to derived aggregate must be refused"
            );
        }
        6 => {
            let base = base_bucket_and_line(&[], &["bucket"], Some("additive"), None);
            let action = simple_action(
                "acme.secret_outcome.action",
                "secret_outcome",
                json!({
                    "actionVersion": "2.0",
                    "actionId": "acme.secret_outcome",
                    "confidentialOutcome": true,
                    "bindings": [
                        { "alias": "b", "kind": "pin", "objectType": "acme.Bucket" },
                        { "alias": "l", "kind": "produce", "objectType": "acme.Line" }
                    ],
                    "writes": []
                }),
            );
            let errors = check_set(&[action], &base);
            assert!(
                !errors.is_empty(),
                "confidentialOutcome on aggregate-active action must be refused"
            );
        }
        _ => {
            let base = base_bucket_and_line(&[], &["bucket"], Some("additive"), None);
            let action = simple_action(
                "acme.count_basis.action",
                "count_basis",
                json!({
                    "actionVersion": "2.0",
                    "actionId": "acme.count_basis",
                    "decisionBasis": "count",
                    "bindings": [
                        { "alias": "b", "kind": "pin", "objectType": "acme.Bucket" }
                    ],
                    "writes": []
                }),
            );
            let errors = check_set(&[action], &base);
            assert!(
                !errors.is_empty(),
                "DecisionBasis::Count on aggregate-active parent must be refused"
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
                !errors.is_empty(),
                "missing event markings on revision property must be refused"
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
                        "properties": [{ "id": "qty", "type": { "kind": "integer", "lo": 1, "hi": 10 } }]
                    }
                }),
            );
            let bad_action = simple_action(
                "acme.undo_plain.action",
                "undo_plain",
                json!({
                    "actionVersion": "2.0",
                    "actionId": "acme.undo_plain",
                    "bindings": [
                        { "alias": "orig", "kind": "pin", "objectType": "acme.Plain" },
                        { "alias": "rev", "kind": "produce", "objectType": "acme.Plain" }
                    ],
                    "reverses": { "target": "orig", "produced": "rev" },
                    "writes": []
                }),
            );
            let errors = check_set(&[core_entity_interface(), plain, bad_action], &[]);
            assert!(
                !errors.is_empty(),
                "reverses with empty reversal catalog must be refused"
            );
        }
        3 => {
            let base = base_reversible_latest_first(&["acme.audit"]);
            let bad_link = simple_action(
                "acme.write_latest.action",
                "write_latest",
                json!({
                    "actionVersion": "2.0",
                    "actionId": "acme.write_latest",
                    "bindings": [
                        { "alias": "acct", "kind": "pin", "objectType": "acme.Account" },
                        { "alias": "entry", "kind": "pin", "objectType": "acme.Entry" }
                    ],
                    "linkWrites": [{
                        "alias": "acct",
                        "link": "latest_entry",
                        "target": "entry"
                    }],
                    "writes": []
                }),
            );
            let errors = check_set(&[bad_link], &base);
            assert!(
                !errors.is_empty(),
                "direct linkWrite to sealed latest_entry must be refused"
            );
        }
        _ => {
            let base = base_reversible_latest_first(&["acme.audit"]);
            let bad_undo = simple_action(
                "acme.undo_without_parent.action",
                "undo_without_parent",
                json!({
                    "actionVersion": "2.0",
                    "actionId": "acme.undo_without_parent",
                    "bindings": [
                        { "alias": "orig", "kind": "pin", "objectType": "acme.Entry" },
                        { "alias": "rev", "kind": "produce", "objectType": "acme.Entry" }
                    ],
                    "reverses": { "target": "orig", "produced": "rev" },
                    "writes": []
                }),
            );
            let errors = check_set(&[bad_undo], &base);
            assert!(
                !errors.is_empty(),
                "latest_first reversal action without bound parent must be refused"
            );
        }
    });
}
