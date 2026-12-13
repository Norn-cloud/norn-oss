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

use crate::{checker_fixture::check_set, ir_fixture as ir};

use norn_checker::Diagnostic;
use norn_checker::lifecycle_writes::codes;
use norn_ir::ArtifactEnvelope;
use norn_testkit::hegel::generators as gs;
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

fn set_diagnostics(artifacts: Vec<Value>) -> Vec<Diagnostic> {
    let artifacts: Vec<ArtifactEnvelope> = artifacts.into_iter().map(envelope).collect();
    check_set(&artifacts, &[])
}

fn entity_with_mode() -> Value {
    let mut entity = purchase_order_entity();
    entity["payload"]["objectType"]["properties"]
        .as_array_mut()
        .expect("properties")
        .push(ir::property("mode", ir::enum_type(&["open", "closed"])));
    entity
}

fn write_rule(properties: &Value, required: &[&str], expression: &str) -> Value {
    let mut rule = approval_rule();
    *rule.pointer_mut(ITEMS).expect("fact schema") =
        ir::closed_schema(properties.clone(), required);
    rule["payload"]["graph"]["nodes"][1]["content"]["expressions"][0]["value"] = json!(expression);
    rule
}

fn stored_write_rule(op: &str, property: &str, value_schema: Value, expression: &str) -> Value {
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
    let required = if op == "patch" {
        &["op", "objectType", "key"][..]
    } else {
        &["op", "objectType", "key", "property", "value"]
    };
    write_rule(&properties, required, expression)
}

fn renamed_entity(kind: &str, namespace: &str) -> Value {
    let mut entity = entity_with_mode();
    entity["artifactId"] = json!(format!("{kind}.entity"));
    entity["namespace"] = json!(namespace);
    entity["payload"]["objectType"]["name"] = json!(kind);
    entity
}

#[test]
fn generated_literal_patch_sets_keep_errors_on_their_own_target() {
    crate::checker_fixture::hegel(64, |tc| {
        let mask = || crate::checker_fixture::ints(0_u8, 7);
        let pair = norn_testkit::hegel::tuples!(mask(), mask());
        let masks = tc.draw(gs::vecs(pair).min_size(2).max_size(3));
        let kinds: Vec<_> = (0..masks.len())
            .map(|i| format!("example.Target{i}"))
            .collect();
        let mut artifacts = Vec::new();
        let mut schemas = serde_json::Map::new();
        for (i, kind) in kinds.iter().enumerate() {
            let mut entity = renamed_entity(kind, "example");
            let properties = entity["payload"]["objectType"]["properties"].as_array_mut();
            let properties = properties.expect("properties");
            for name in (0_u8..3).map(|field| format!("p{i}_{field}")) {
                properties.push(json!({"id":name,"type":{"kind":"integer"}}));
                schemas.insert(name, json!({"type":"integer"}));
            }
            artifacts.push(entity);
        }
        for (i, (own, wrong)) in masks.iter().enumerate() {
            let other = usize::from(i == 0);
            let set = |mask: u8, at: usize| {
                (0_u8..3)
                    .filter(move |f| mask & (1 << f) != 0)
                    .map(move |f| format!("p{at}_{f}:1"))
            };
            let fields: Vec<_> = set(*own, i).chain(set(*wrong, other)).collect();
            let record = format!(
                "{{op:'patch',objectType:'{}',key:'{i}',patch:{{{}}}}}",
                kinds[i],
                fields.join(",")
            );
            let integer = json!({"type":"integer"});
            let mut rule = stored_write_rule("patch", "unused", integer, &format!("[{record}]"));
            rule["artifactId"] = json!(format!("commerce.patch_target_{i}.rule"));
            let properties =
                &mut rule["payload"]["outputSchema"]["properties"]["facts"]["items"]["properties"];
            properties["objectType"]["enum"] = json!(kinds);
            properties["patch"]["properties"] = Value::Object(schemas.clone());
            artifacts.push(rule);
        }
        let findings = set_diagnostics(artifacts);
        for (i, (kind, (_, wrong))) in kinds.iter().zip(&masks).enumerate() {
            let id = format!("commerce.patch_target_{i}.rule");
            let own = |d: &&norn_checker::Diagnostic| d.artifact_id.as_deref() == Some(id.as_str());
            let errors: Vec<_> = findings.iter().filter(own).collect();
            assert_eq!(
                errors.len(),
                usize::from(*wrong != 0),
                "{kind}: {findings:?}"
            );
            let named = |d: &&norn_checker::Diagnostic| d.message.contains(&format!("{kind:?}"));
            assert!(errors.iter().all(named), "{kind}: {errors:?}");
        }
        let write = |d: &norn_checker::Diagnostic| d.code == codes::INVALID_STORED_PROPERTY_WRITE;
        assert!(findings.iter().all(write), "{findings:?}");
    });
}
