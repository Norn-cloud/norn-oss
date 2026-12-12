#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    missing_docs,
    reason = "integration-test crate"
)]

//! Entity and `ActionIR` admission for owned ordered child collections.

use crate::ir_fixture as ir;
use norn_checker::Diagnostic;
use norn_ir::ArtifactEnvelope;
use serde_json::{Value, json};

const PARENT: &str = "test.Order";

const CHILD: &str = "test.OrderLine";

const COLLECTION: &str = "lines";

const PARENT_ARTIFACT: &str = "test.Order.entity";

const CHILD_ARTIFACT: &str = "test.OrderLine.entity";

const ACTION_ARTIFACT: &str = "test.Order.edit.action";

const TARGET_NOT_WRITABLE: &str = "artifact_set.action.target_not_writable";

const COLLECTIONS_PTR: &str = "/payload/effectProgram/collections";

fn j(raw: &str) -> Value {
    serde_json::from_str(raw).expect(raw)
}

fn parent_type(max_rows: u64, cardinality: Value) -> Value {
    let mut v = j(
        r#"{"name":"test.Order","properties":[{"id":"title","type":{"kind":"text"},"constraints":{"nullable":true}}],"links":[{"id":"lines","target":"test.OrderLine","cardinality":{}}],"ownedCollections":[{"id":"lines","childType":"test.OrderLine","rowIdProperty":"row_id","orderingKey":"idx","cascadeOnParentDelete":true,"maxRows":0}]}"#,
    );
    v["links"][0]["cardinality"] = cardinality;
    v["ownedCollections"][0]["maxRows"] = json!(max_rows);
    v
}

fn child_type(row_id_kind: &str, ordering_kind: &str) -> Value {
    let mut v = j(
        r#"{"name":"test.OrderLine","properties":[{"id":"row_id","type":{"kind":"text"}},{"id":"idx","type":{"kind":"integer"}},{"id":"label","type":{"kind":"text"}},{"id":"quantity","type":{"kind":"integer"}},{"id":"double_quantity","type":{"kind":"integer"}}]}"#,
    );
    v["properties"][0]["type"]["kind"] = json!(row_id_kind);
    v["properties"][1]["type"]["kind"] = json!(ordering_kind);
    v
}

fn ordinary_parent_type() -> Value {
    parent_type(20, json!({"to": "many", "from": "one"}))
}

fn envelope(id: &str, kind: &str, ns: &str, name: &str, payload: Value, deps: Value) -> Value {
    ir::Envelope::draft(id, kind, ns, name, "1.0.0")
        .scoped(ir::demo_scope())
        .authored(Some("tests/owned_collections.rs"))
        .depending_on(deps)
        .payload(payload)
}

fn entity_artifact(id: &str, name: &str, object_type: &Value, deps: Value) -> Value {
    let (ns, disp) = name.split_once('.').expect("qualified name");
    let payload = ir::entity(object_type.clone());
    envelope(id, "entity", ns, disp, payload, deps)
}

fn parent_artifact(def: &Value) -> Value {
    entity_artifact(
        PARENT_ARTIFACT,
        PARENT,
        def,
        json!([ir::dependency(CHILD_ARTIFACT, "entity", "1.0.0")]),
    )
}

fn child_artifact(def: &Value) -> Value {
    entity_artifact(CHILD_ARTIFACT, CHILD, def, json!([]))
}

fn row_effect(config: &Value) -> Value {
    let mut v = j(
        r#"{"kind":"mutate_parent_with_rows","objectIdField":"parentId","objectKind":"test.Order","entityArtifactId":"test.Order.entity","entityArtifactVersion":"1.0.0","parentValuesField":"parentValues","rowOpsField":"rowOps","parentVersionField":"parentVersion","collections":[]}"#,
    );
    v["collections"] = json!([config]);
    v
}

fn valid_collection_action() -> Value {
    j(
        r#"{"id":"lines","preconditions":["self.quantity > 0"],"derive":{"double_quantity":"self.quantity * 2"}}"#,
    )
}

fn action_artifact(effect: &Value) -> Value {
    let mut payload = j(
        r#"{"actionId":"test.order.edit","scopeRequired":["orgId","environmentId"],"idempotent":true,"ledgered":true,"inputSchema":{"type":"object","properties":{"parentId":{"type":"string"},"parentValues":{"type":["null","boolean","number","string","array","object"]},"parentVersion":{"type":"string"},"rowOps":{"type":["null","boolean","number","string","array","object"]}},"required":["parentId","parentValues","parentVersion","rowOps"],"additionalProperties":false},"outputSchema":{"type":"object","properties":{},"additionalProperties":false},"writes":[{"entityKind":"test.Order","change":"created"},{"entityKind":"test.Order","change":"modified"},{"entityKind":"test.OrderLine","change":"created"},{"entityKind":"test.OrderLine","change":"modified"},{"entityKind":"test.OrderLine","change":"deleted"}]}"#,
    );
    payload["effectProgram"] = effect.clone();
    envelope(
        ACTION_ARTIFACT,
        "action",
        "test",
        "Edit order",
        payload,
        j(
            r#"[{"artifactId":"test.Order.entity","kind":"entity","version":"1.0.0","required":true},{"artifactId":"test.OrderLine.entity","kind":"entity","version":"1.0.0","required":true}]"#,
        ),
    )
}

fn admit_diags(entities: Vec<Value>, action: Value) -> Vec<Diagnostic> {
    let artifacts: Vec<ArtifactEnvelope> = entities
        .into_iter()
        .chain(std::iter::once(action))
        .map(|a| serde_json::from_value(a).expect("envelope"))
        .collect();
    crate::checker_fixture::check_set(&artifacts, &[])
}

fn assert_diag(findings: &[Diagnostic], code: &str, ptr: Option<&str>, msg: &str) {
    assert!(
        findings.iter().any(|f| {
            f.code.as_str() == code
                && ptr.is_none_or(|p| f.span.as_ref().is_some_and(|s| s.pointer == p))
                && f.message.contains(msg)
        }),
        "expected {code} at {ptr:?} containing {msg:?}; found {findings:?}"
    );
}

#[test]
fn row_collection_configs_are_checked_in_the_child_type_environment() {
    let mut mat = valid_collection_action();
    mat["preconditions"] = json!(["self.double_quantity > 0"]);
    let mut unk = valid_collection_action();
    unk["untrustedPolicy"] = json!("silently ignored is unsafe");
    let mut missing = valid_collection_action();
    missing["preconditions"] = json!(["self.missing > 0"]);
    let mut cycle = valid_collection_action();
    cycle["preconditions"] = json!([]);
    cycle["derive"]["quantity"] = json!("self.double_quantity");
    let mut reserved = valid_collection_action();
    reserved["derive"] = json!({"row_id":"self.quantity"});
    let refused = |msg| Some((TARGET_NOT_WRITABLE, COLLECTIONS_PTR, msg));
    let invalid = "action.validation.invalid_effect_program";
    let cases = [
        ("valid", valid_collection_action(), None),
        ("unknown prop", missing, refused("")),
        ("derived read", mat, None),
        ("derived cycle", cycle, refused("double_quantity")),
        ("reserved row_id", reserved, refused("")),
        (
            "unknown member",
            unk,
            Some((invalid, "/payload/effectProgram", "untrustedPolicy")),
        ),
    ];
    let entities = vec![
        parent_artifact(&ordinary_parent_type()),
        child_artifact(&child_type("text", "integer")),
    ];
    for (label, cfg, exp) in cases {
        let found = admit_diags(entities.clone(), action_artifact(&row_effect(&cfg)));
        match exp {
            None => assert_eq!(found, [], "{label}: {found:?}"),
            Some((c, p, m)) => assert_diag(&found, c, Some(p), m),
        }
    }
}

#[test]
fn placement_requires_resolved_owned_collections() {
    use norn_checker::partition_analysis::PartitionGraph;
    let mut edit = action_artifact(&row_effect(&valid_collection_action()));
    edit["payload"]["writes"] = json!([]);
    let action = serde_json::from_value(edit).expect("action");
    for declared in [true, false] {
        let mut parent = ordinary_parent_type();
        if !declared {
            parent["ownedCollections"] = json!([]);
        }
        let types = [parent, child_type("text", "integer")]
            .map(|v| serde_json::from_value(v).expect("type"));
        let graph =
            PartitionGraph::from_artifacts(types, std::slice::from_ref(&action)).expect("graph");
        let edge = &graph.actions()[ACTION_ARTIFACT];
        assert_eq!(edge.complete, declared);
        let [order, line] = [PARENT, CHILD].map(|name| norn_ir::ObjectTypeName(name.into()));
        assert!(edge.writes.contains(&order));
        assert_eq!(edge.writes.contains(&line), declared);
        assert_eq!(edge.writes.len(), 1 + usize::from(declared));
    }
}

#[test]
fn row_derivations_cannot_write_protected_properties() {
    let mut child = child_type("text", "integer");
    child["properties"][2]["protected"] = json!(true);
    let cfg = json!({"id": COLLECTION, "preconditions": [], "derive": {"label": "'fixed'"}});
    let found = admit_diags(
        vec![
            parent_artifact(&ordinary_parent_type()),
            child_artifact(&child),
        ],
        action_artifact(&row_effect(&cfg)),
    );
    assert_diag(&found, TARGET_NOT_WRITABLE, None, "protected");
    assert_diag(&found, TARGET_NOT_WRITABLE, None, "label");
}
