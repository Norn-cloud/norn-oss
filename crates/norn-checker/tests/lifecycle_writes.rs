#![allow(
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    missing_docs,
    reason = "integration-test crate"
)]

//! Lifecycle writes: the canonical fact change of a
//! decide graph (T2), and decision and action writes of lifecycle properties
//! against the effective lifecycles of an artifact set (T3). The negative
//! artifact-set cases are `fixtures/ir/artifact-set/lifecycle-*.case.json`
//! (run by `tests/artifact_set.rs`); these tests cover every fact-change
//! shape rule, the effective (inherited, narrowed) machines, and where
//! string enums are admitted.

use crate::ir_fixture as ir;
use std::collections::BTreeSet;

use norn_checker::lifecycle_writes::codes;
use norn_checker::{Diagnostic, EntityArtifactSetContext, check_artifact_set};
use norn_ir::{ArtifactEnvelope, PropertyTypeName};
use serde_json::{Value, json};

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../fixtures");
const ITEMS: &str = "/payload/outputSchema/properties/facts/items";

fn read_json(path: &str) -> Value {
    crate::core_preservation_fixtures::read_json(&std::path::Path::new(FIXTURES).join(path))
}

fn approval_rule() -> Value {
    read_json("rule-ir-v2/valid/purchase-order-approval.rule.json")
}

fn purchase_order_entity() -> Value {
    read_json("ir/entity-v2/artifact-set/commerce-purchase-order.entity.json")
}

fn envelope(value: Value) -> ArtifactEnvelope {
    serde_json::from_value(value).expect("envelope decodes")
}

fn pairs(findings: Vec<Diagnostic>) -> Vec<(String, String)> {
    findings
        .into_iter()
        .map(|Diagnostic { code, span, .. }| {
            (
                code.as_str().to_owned(),
                span.map_or_default(|span| span.pointer),
            )
        })
        .collect()
}

fn set_findings(artifacts: Vec<Value>) -> Vec<(String, String)> {
    pairs(set_diagnostics(artifacts))
}

fn set_diagnostics(artifacts: Vec<Value>) -> Vec<Diagnostic> {
    let artifacts: Vec<ArtifactEnvelope> = artifacts.into_iter().map(envelope).collect();
    let registry = BTreeSet::<PropertyTypeName>::new();
    check_artifact_set(
        &artifacts,
        &EntityArtifactSetContext {
            registry: &registry,
            base: &[],
            tenant: None,
        },
    )
}

fn entity_with_mode() -> Value {
    let mut entity = purchase_order_entity();
    entity["payload"]["objectType"]["properties"]
        .as_array_mut()
        .expect("properties")
        .push(ir::property("mode", ir::enum_type(&["open", "closed"])));
    entity
}

fn stored_write_rule(op: &str, property: &str, value_schema: Value, expression: &str) -> Value {
    let mut rule = approval_rule();
    let items = &mut rule["payload"]["outputSchema"]["properties"]["facts"]["items"];
    let write_member = if op == "patch" { "patch" } else { "value" };
    let write_schema = if op == "patch" {
        ir::closed_schema(json!({ (property): value_schema }), &[])
    } else {
        value_schema
    };
    let mut properties = json!({
        "op": { "type": "string", "enum": [op] },
        "objectType": { "type": "string", "enum": ["commerce.PurchaseOrder"] },
        "key": { "type": "string" },
        (write_member): write_schema
    });
    if op == "set" {
        properties["property"] = json!({ "type": "string", "enum": [property] });
    }
    items["properties"] = properties;
    items["required"] = if op == "patch" {
        json!(["op", "objectType", "key"])
    } else {
        json!(["op", "objectType", "key", "property", "value"])
    };
    items["additionalProperties"] = json!(false);
    let expressions = rule["payload"]["graph"]["nodes"][1]["content"]["expressions"]
        .as_array_mut()
        .expect("expressions");
    expressions[0]["value"] = json!(expression);
    rule
}

fn invalid(pointer: &str) -> Vec<(String, String)> {
    vec![(
        codes::INVALID_FACT_CHANGE.to_owned(),
        format!("{ITEMS}{pointer}"),
    )]
}

#[test]
fn stored_property_writes_check_patch_and_set_contracts() {
    let entity = entity_with_mode();
    let checked = |rule| set_findings(vec![entity.clone(), rule]);
    let write = |schema, expr| stored_write_rule("patch", "mode", schema, expr);
    let has_invalid = |r: Value| {
        checked(r)
            .iter()
            .any(|(c, _)| c == codes::INVALID_STORED_PROPERTY_WRITE)
    };
    let patch = "[{op: 'patch', objectType: 'commerce.PurchaseOrder', key: event.poNumber, patch: {mode: 'open'}}]";
    let bogus = "[{op: 'patch', objectType: 'commerce.PurchaseOrder', key: event.poNumber, patch: {mode: 'bogus'}}]";
    let computed = "[{op: 'patch', objectType: 'commerce.PurchaseOrder', key: event.poNumber, patch: {mode: event.kind}}]";
    assert_eq!(checked(write(json!({"type": "string"}), patch)), Vec::new());
    assert!(has_invalid(write(json!({"type": "string"}), bogus)));
    assert_eq!(
        checked(write(json!({"type": "string"}), computed)),
        Vec::new()
    );
    assert!(has_invalid(write(
        json!({"type": "string", "enum": ["bogus"]}),
        computed
    )));
    let mut unknown_field = write(json!({"type": "string"}), patch);
    unknown_field["payload"]["outputSchema"]["properties"]["facts"]["items"]["properties"]["patch"]
        ["properties"]["missing"] = json!({"type": "string"});
    assert!(has_invalid(unknown_field));
    let set = stored_write_rule(
        "set",
        "mode",
        json!({"type": "string"}),
        "[{op: 'set', objectType: 'commerce.PurchaseOrder', key: event.poNumber, property: 'mode', value: 'bogus'}]",
    );
    assert!(has_invalid(set));
    let mut create_and_event = stored_write_rule(
        "patch",
        "missing",
        json!({"type": "string"}),
        "[{op: 'create', objectType: 'commerce.PurchaseOrder', key: 'new', values: {}}, event]",
    );
    let props = &mut create_and_event["payload"]["outputSchema"]["properties"]["facts"]["items"]["properties"];
    props["op"]["enum"] = json!(["create", "patch"]);
    props["values"] = ir::closed_schema(json!({}), &[]);
    assert!(has_invalid(create_and_event));
}

#[test]
fn scalar_table_patch_and_set_values_obey_the_effective_enum_contract() {
    for op in ["patch", "set"] {
        for (literal, valid) in [("'open'", true), ("'bogus'", false)] {
            let mut rule = stored_write_rule(op, "mode", json!({ "type": "string" }), "[]");
            let value_field = if op == "patch" {
                "facts[0].patch.mode"
            } else {
                "facts[0].value"
            };
            let mut outputs = vec![
                json!({"id": "op", "field": "facts[0].op"}),
                json!({"id": "kind", "field": "facts[0].objectType"}),
                json!({"id": "key", "field": "facts[0].key"}),
                json!({"id": "value", "field": value_field}),
                json!({"id": "commands", "field": "commands"}),
                json!({"id": "timers", "field": "timers"}),
            ];
            let mut row = json!({
                "_id": "row", "condition": "true", "op": format!("'{op}'"),
                "kind": "'commerce.PurchaseOrder'", "key": "event.poNumber",
                "value": literal, "commands": "[]", "timers": "[]"
            });
            if op == "set" {
                outputs.push(json!({"id": "property", "field": "facts[0].property"}));
                row["property"] = json!("'mode'");
            }
            rule["payload"]["graph"]["nodes"][1] = json!({
                "id": "emit", "name": "emit", "type": "decisionTableNode",
                "content": {
                    "hitPolicy": "first", "inputs": [{"id": "condition"}],
                    "outputs": outputs, "rules": [row]
                }
            });
            let findings = set_findings(vec![entity_with_mode(), rule]);
            if valid {
                assert_eq!(findings, [], "{op} {literal}: {findings:?}");
            } else {
                assert!(
                    findings
                        .iter()
                        .any(|(code, _)| code == codes::INVALID_STORED_PROPERTY_WRITE),
                    "{op} {literal}: {findings:?}"
                );
            }
        }
    }
}

fn heterogeneous_patch_example(expression: &str) -> Vec<Value> {
    let targets = [
        (
            "jewelry.CycleExchange",
            "eligible",
            json!({"kind":"boolean"}),
        ),
        (
            "jewelry.CycleLedger",
            "account_code",
            json!({"kind":"text"}),
        ),
        (
            "jewelry.CycleConversion",
            "output_gross",
            json!({"kind":"decimal","scale":3}),
        ),
    ];
    let mut artifacts: Vec<Value> = targets
        .iter()
        .map(|(kind, prop, ty)| {
            let mut entity = entity_with_mode();
            entity["artifactId"] = json!(format!("{kind}.entity"));
            entity["namespace"] = json!("jewelry");
            entity["payload"]["objectType"]["name"] = json!(kind);
            entity["payload"]["objectType"]["properties"]
                .as_array_mut()
                .expect("properties")
                .push(json!({"id": prop, "type": ty}));
            entity
        })
        .collect();
    let mut rule = stored_write_rule("patch", "eligible", json!({"type":"boolean"}), expression);
    let props = &mut rule["payload"]["outputSchema"]["properties"]["facts"]["items"]["properties"];
    props["objectType"]["enum"] = json!(targets.iter().map(|(k, _, _)| k).collect::<Vec<_>>());
    props["patch"]["properties"]["account_code"] = json!({"type":"string"});
    props["patch"]["properties"]["output_gross"] = json!({"type":"number"});
    artifacts.push(rule);
    artifacts
}

#[test]
fn heterogeneous_closed_and_uncertain_patch_contracts() {
    let ex = "jewelry.CycleExchange";
    let ex_patch = |patch: &str| {
        set_diagnostics(heterogeneous_patch_example(&format!(
            "[{{op:'patch',objectType:'{ex}',key:'exchange',patch:{patch}}}]"
        )))
    };
    for expr in [
        "[{op:'patch',objectType:'jewelry.CycleExchange',key:'exchange',patch:{eligible:true}}]",
        "[{op:'patch',objectType:'jewelry.CycleExchange',key:'exchange',patch:{eligible:true}},{op:'patch',objectType:'jewelry.CycleLedger',key:'ledger',patch:{account_code:'Sales'}},{op:'patch',objectType:'jewelry.CycleConversion',key:'conversion',patch:{output_gross:1}}]",
    ] {
        assert_eq!(set_diagnostics(heterogeneous_patch_example(expr)), []);
    }
    for patch in ["{account_code:'Sales'}", "{eligible:'invalid'}"] {
        let f = ex_patch(patch);
        assert!(
            f.iter()
                .any(|d| d.code == codes::INVALID_STORED_PROPERTY_WRITE && d.message.contains(ex)),
            "{patch}: {f:?}"
        );
    }
    let deep = format!(
        "{{eligible:true,nested:{}0{}}}",
        "{nested:".repeat(34),
        "}".repeat(34)
    );
    for patch in [
        deep.as_str(),
        "event",
        "(event.patch)",
        "{eligible:true, [event.name]:true}",
        "{eligible:true, ...event}",
        "{eligible:true, eligible:false}",
        "{eligible:true",
    ] {
        let f = ex_patch(patch);
        for prop in ["account_code", "output_gross"] {
            assert!(
                f.iter()
                    .any(|d| d.code == codes::INVALID_STORED_PROPERTY_WRITE
                        && d.message.contains(ex)
                        && d.message.contains(prop)),
                "{patch}/{prop}: {f:?}"
            );
        }
    }
}

fn status_entity(
    ns: &str,
    name: &str,
    id_prop: &str,
    extra: Option<&str>,
    (from, to, tr): (&str, &str, &str),
) -> Value {
    let mut entity = purchase_order_entity();
    let kind = format!("{ns}.{name}");
    entity["artifactId"] = json!(format!("{kind}.entity"));
    entity["namespace"] = json!(ns);
    entity["name"] = json!(name);
    let mut props = vec![json!({"id": id_prop, "type": {"kind": "text"}})];
    if let Some(p) = extra {
        props.push(json!({"id": p, "type": {"kind": "text"}}));
    }
    props.push(json!({"id": "status", "type": {"kind": "enum", "values": [{"value": from}, {"value": to}]}, "default": from}));
    entity["payload"]["objectType"] = json!({
        "name": kind, "properties": props, "identity": [ir::object_type("primary", json!([id_prop]))],
        "lifecycles": [{"property": "status", "initial": [from], "terminal": [to], "transitions": [{"id": tr, "from": [from], "to": to}]}]
    });
    entity
}

fn multi_object_transition_rule(
    ops: &[&str],
    transitions: &[&str],
    include_patch: bool,
    expr: &str,
) -> Value {
    let mut rule = approval_rule();
    let items = &mut rule["payload"]["outputSchema"]["properties"]["facts"]["items"];
    let mut props = json!({
        "op": {"type": "string", "enum": ops},
        "objectType": {"type": "string", "enum": ["ledger.JournalEntry", "commerce.Invoice"]},
        "key": {"type": "string"},
        "lifecycle": {"type": "string", "enum": ["status"]},
        "transition": {"type": "string", "enum": transitions}
    });
    if include_patch {
        props["patch"] = ir::closed_schema(json!({"note": {"type": "string"}}), &[]);
    }
    items["properties"] = props;
    items["required"] = json!(["op", "objectType", "key"]);
    items["additionalProperties"] = json!(false);
    rule["payload"]["graph"]["nodes"][1]["content"]["expressions"][0]["value"] = json!(expr);
    rule
}

#[test]
fn multi_object_distinct_status_lifecycles_scope_transitions_and_fail_closed() {
    let journal = status_entity(
        "ledger",
        "JournalEntry",
        "entry_id",
        None,
        ("draft", "posted", "post"),
    );
    let invoice = status_entity(
        "commerce",
        "Invoice",
        "invoice_id",
        Some("note"),
        ("open", "paid", "mark_paid"),
    );
    let both_expr = "[{op: 'transition', objectType: 'ledger.JournalEntry', key: event.poNumber, lifecycle: 'status', transition: 'post'}, {op: 'transition', objectType: 'commerce.Invoice', key: event.poNumber, lifecycle: 'status', transition: 'mark_paid'}]";
    let patch_expr = "[{op: 'transition', objectType: 'ledger.JournalEntry', key: event.poNumber, lifecycle: 'status', transition: 'post'}, {op: 'patch', objectType: 'commerce.Invoice', key: event.poNumber, patch: {note: 'posted'}}]";
    let transition_and_patch =
        multi_object_transition_rule(&["transition", "patch"], &["post"], true, patch_expr);
    let distinct =
        multi_object_transition_rule(&["transition"], &["post", "mark_paid"], false, both_expr);
    let mut table_rule = distinct.clone();
    table_rule["payload"]["graph"]["nodes"][1] = json!({
        "id": "emit", "name": "emit", "type": "decisionTableNode",
        "content": {
            "hitPolicy": "first", "inputs": [{"id": "condition"}],
            "outputs": [{"id": "facts", "field": "facts"}, {"id": "commands", "field": "commands"}, {"id": "timers", "field": "timers"}],
            "rules": [{"_id": "row", "condition": "true", "facts": both_expr, "commands": "[]", "timers": "[]"}]
        }
    });
    for valid_rule in [transition_and_patch, distinct, table_rule] {
        assert_eq!(
            set_diagnostics(vec![journal.clone(), invoice.clone(), valid_rule]),
            Vec::new()
        );
    }
    let wrong = multi_object_transition_rule(
        &["transition"],
        &["post"],
        false,
        "[{op: 'transition', objectType: 'commerce.Invoice', key: event.poNumber, lifecycle: 'status', transition: 'post'}]",
    );
    let wrong_findings = set_findings(vec![journal.clone(), invoice.clone(), wrong]);
    assert!(
        wrong_findings
            .iter()
            .any(|(c, _)| c == codes::UNKNOWN_TRANSITION)
    );
    assert!(
        wrong_findings
            .iter()
            .any(|(c, _)| c == codes::UNDECLARED_TRANSITION_LITERAL)
    );
    for expr in [
        "[{op: 'transition', objectType: event.kind, key: event.poNumber, lifecycle: 'status', transition: 'post'}]",
        "[{op: 'transition', objectType: 'ledger.JournalEntry', key: event.poNumber, lifecycle: 'status', transition: event.kind}]",
        "[{op: 'transition', objectType: 'ledger.JournalEntry', key: event.poNumber, lifecycle: 'status', transition: 'post'}, event]",
        "[{op: event.kind, objectType: 'ledger.JournalEntry', key: event.poNumber, lifecycle: 'status', transition: 'post'}]",
    ] {
        let rule = multi_object_transition_rule(&["transition"], &["post"], false, expr);
        let findings = set_findings(vec![journal.clone(), invoice.clone(), rule]);
        assert!(
            findings.iter().any(|(c, _)| c == codes::UNKNOWN_TRANSITION),
            "{expr}: {findings:?}"
        );
    }
}

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(64))]
    #[test]
    fn generated_literal_patch_sets_keep_errors_on_their_own_target(
        masks in proptest::collection::vec((0_u8..8, 0_u8..8), 2..4)
    ) {
        let kinds = masks.iter().enumerate().map(|(i,_)|format!("example.Target{i}")).collect::<Vec<_>>();
        let mut artifacts = Vec::new();
        let mut schemas = serde_json::Map::new();
        for (i,kind) in kinds.iter().enumerate() {
            let mut entity = entity_with_mode();
            entity["artifactId"] = json!(format!("{kind}.entity"));
            entity["namespace"] = json!("example");
            entity["payload"]["objectType"]["name"] = json!(kind);
            for field in 0_u8..3 {
                let name = format!("p{i}_{field}");
                entity["payload"]["objectType"]["properties"].as_array_mut().expect("properties").push(json!({"id":name,"type":{"kind":"integer"}}));
                schemas.insert(name,json!({"type":"integer"}));
            }
            artifacts.push(entity);
        }
        let records = masks.iter().enumerate().map(|(i,(own,wrong))| {
            let other = kinds.iter().enumerate().find(|(j,_)| *j != i).expect("another target").0;
            let mut fields = Vec::new();
            for field in 0_u8..3 {
                if own & (1_u8 << field) != 0 { fields.push(format!("p{i}_{field}:1")); }
                if wrong & (1_u8 << field) != 0 { fields.push(format!("p{other}_{field}:1")); }
            }
            format!("{{op:'patch',objectType:'{}',key:'{i}',patch:{{{}}}}}",kinds[i],fields.join(","))
        }).collect::<Vec<_>>();
        for (i, record) in records.iter().enumerate() {
            let mut rule = stored_write_rule("patch", "unused", json!({"type":"integer"}), &format!("[{record}]"));
            rule["artifactId"] = json!(format!("commerce.patch_target_{i}.rule"));
            let properties = &mut rule["payload"]["outputSchema"]["properties"]["facts"]["items"]["properties"];
            properties["objectType"]["enum"] = json!(kinds);
            properties["patch"]["properties"] = Value::Object(schemas.clone());
            artifacts.push(rule);
        }
        let findings = set_diagnostics(artifacts);
        for (i,(kind,(_,wrong))) in kinds.iter().zip(&masks).enumerate() {
            let id = format!("commerce.patch_target_{i}.rule");
            let errors = findings.iter().filter(|d|d.artifact_id.as_deref() == Some(id.as_str())).collect::<Vec<_>>();
            proptest::prop_assert_eq!(errors.len(),usize::from(*wrong != 0), "{}: {:?}",kind,findings);
            proptest::prop_assert!(errors.iter().all(|d|d.message.contains(&format!("{kind:?}"))), "{}: {:?}",kind,errors);
        }
        proptest::prop_assert!(findings.iter().all(|d|d.code == codes::INVALID_STORED_PROPERTY_WRITE), "{:?}",findings);
    }
}
