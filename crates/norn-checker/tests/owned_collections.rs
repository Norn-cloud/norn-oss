#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    missing_docs,
    reason = "integration-test crate"
)]

//! Entity and `ActionIR` admission for owned ordered child collections.

use std::collections::BTreeSet;

use crate::ir_fixture as ir;
use norn_checker::object_types::codes as object_codes;
use norn_checker::{Diagnostic, EntityContext, EntityModel, check_entity_model};
use norn_ir::{ArtifactEnvelope, ObjectTypeDef, PropertyTypeName};
use serde_json::{Value, json};

const PARENT: &str = "test.Order";
const CHILD: &str = "test.OrderLine";
const COLLECTION: &str = "lines";
const PARENT_ARTIFACT: &str = "test.Order.entity";
const CHILD_ARTIFACT: &str = "test.OrderLine.entity";
const CHILD_BASE: &str = "test.OrderLineBase";
const CHILD_BASE_ARTIFACT: &str = "test.OrderLineBase.entity";
const ACTION_ARTIFACT: &str = "test.Order.edit.action";
const TARGET_NOT_WRITABLE: &str = "artifact_set.action.target_not_writable";
const DIRECT_LIFECYCLE_WRITE: &str = "artifact_set.lifecycle.direct_write";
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

fn model_findings(defs: Vec<Value>) -> Vec<(String, String)> {
    let object_types: Vec<ObjectTypeDef> = defs
        .into_iter()
        .map(|d| serde_json::from_value(d).expect("obj"))
        .collect();
    let (ifaces, exts, reg) = ([], [], BTreeSet::<PropertyTypeName>::new());
    let base = EntityModel {
        interfaces: &ifaces,
        object_types: &[],
        extensions: &exts,
    };
    let model = EntityModel {
        interfaces: &ifaces,
        object_types: &object_types,
        extensions: &exts,
    };
    let ctx = EntityContext {
        catalog: &[],
        registry: &reg,
        base,
        tenant: None,
    };
    check_entity_model(&model, &ctx)
        .into_iter()
        .map(|f| {
            (
                f.code.as_str().to_owned(),
                f.span.map_or_default(|s| s.pointer),
            )
        })
        .collect()
}

fn entity_model_findings(parent: Value, child: Value) -> Vec<(String, String)> {
    model_findings(vec![parent, child])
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
    envelope(
        id,
        "entity",
        ns,
        disp,
        ir::entity(object_type.clone()),
        deps,
    )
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

fn independent_entities() -> Vec<Value> {
    vec![
        entity_artifact(PARENT_ARTIFACT, PARENT, &ordinary_parent_type(), json!([])),
        child_artifact(&child_type("text", "integer")),
    ]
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

fn ordinary_child_action(effect: &Value, id: &str, action_id: &str, writes: Value) -> Value {
    let mut a = action_artifact(effect);
    a["artifactId"] = json!(id);
    a["name"] = json!(action_id);
    a["payload"]["actionId"] = json!(action_id);
    a["payload"]["inputSchema"] =
        ir::closed_schema(json!({"objectId": {"type": "string"}}), &["objectId"]);
    a["payload"]["writes"] = writes;
    a
}

fn admit_diags(entities: Vec<Value>, action: Value) -> Vec<Diagnostic> {
    let artifacts: Vec<ArtifactEnvelope> = entities
        .into_iter()
        .chain(std::iter::once(action))
        .map(|a| serde_json::from_value(a).expect("envelope"))
        .collect();
    crate::checker_fixture::check_set(&artifacts, &[])
}

fn admit_pairs(entities: Vec<Value>, action: Value) -> Vec<(String, String)> {
    crate::checker_fixture::code_pointers(admit_diags(entities, action))
}

fn assert_finding(findings: &[(String, String)], code: &str, ptr: &str) {
    assert!(
        findings.iter().any(|(c, p)| c == code && p == ptr),
        "expected {code} at {ptr}; found {findings:?}"
    );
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
    let cases = [
        ("valid", valid_collection_action(), None),
        (
            "unknown prop",
            j(
                r#"{"id":"lines","preconditions":["self.missing > 0"],"derive":{"double_quantity":"self.quantity * 2"}}"#,
            ),
            Some((TARGET_NOT_WRITABLE, COLLECTIONS_PTR, "")),
        ),
        ("derived read", mat, None),
        (
            "derived cycle",
            j(
                r#"{"id":"lines","preconditions":[],"derive":{"double_quantity":"self.quantity * 2","quantity":"self.double_quantity"}}"#,
            ),
            Some((TARGET_NOT_WRITABLE, COLLECTIONS_PTR, "double_quantity")),
        ),
        (
            "reserved row_id",
            j(
                r#"{"id":"lines","preconditions":["self.quantity > 0"],"derive":{"row_id":"self.quantity"}}"#,
            ),
            Some((TARGET_NOT_WRITABLE, COLLECTIONS_PTR, "")),
        ),
        (
            "unknown member",
            unk,
            Some((
                "action.validation.invalid_effect_program",
                "/payload/effectProgram",
                "untrustedPolicy",
            )),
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
fn ordinary_upsert_and_transition_effects_cannot_target_owned_child_types() {
    let parent = parent_artifact(&ordinary_parent_type());
    let mut child_def = child_type("text", "integer");
    child_def["properties"]
        .as_array_mut()
        .expect("props")
        .push(ir::property("status", ir::enum_type(&["open", "closed"])));
    child_def["lifecycles"] = json!([ir::lifecycle(
        "status",
        &["open"],
        &["closed"],
        json!([ir::transition("close", &["open"], "closed")])
    )]);
    let child = child_artifact(&child_def);
    for (id, aid, eff, writes) in [
        (
            "test.OrderLine.upsert.action",
            "test.order_line.upsert",
            j(
                r#"{"kind":"upsert_input_object","objectIdField":"objectId","objectKind":"test.OrderLine","entityArtifactId":"test.OrderLine.entity","entityArtifactVersion":"1.0.0"}"#,
            ),
            j(
                r#"[{"entityKind":"test.OrderLine","change":"created"},{"entityKind":"test.OrderLine","change":"modified"}]"#,
            ),
        ),
        (
            "test.OrderLine.transition.action",
            "test.order_line.close",
            j(
                r#"{"kind":"fire_transition","objectIdField":"objectId","objectKind":"test.OrderLine","entityArtifactId":"test.OrderLine.entity","entityArtifactVersion":"1.0.0","lifecycle":"status","transition":"close"}"#,
            ),
            j(r#"[{"entityKind":"test.OrderLine","change":"modified"}]"#),
        ),
    ] {
        let found = admit_diags(
            vec![parent.clone(), child.clone()],
            ordinary_child_action(&eff, id, aid, writes),
        );
        assert_diag(
            &found,
            TARGET_NOT_WRITABLE,
            Some("/payload/effectProgram/objectKind"),
            "owned child type",
        );
    }
}

#[test]
fn owned_collection_shape_is_checked_against_its_link_and_child_type() {
    let mfo = json!({"to": "many", "from": "one"});
    let ordered = |c: Value| {
        let mut ch = child_type("text", "integer");
        ch["properties"][1]["constraints"] = c;
        ch
    };
    for (label, p, c, member) in [
        (
            "zero",
            parent_type(0, mfo.clone()),
            child_type("text", "integer"),
            Some("maxRows"),
        ),
        (
            "101",
            parent_type(101, mfo.clone()),
            child_type("text", "integer"),
            Some("maxRows"),
        ),
        (
            "int row_id",
            parent_type(20, mfo.clone()),
            child_type("integer", "integer"),
            Some("rowIdProperty"),
        ),
        (
            "text idx",
            parent_type(20, mfo.clone()),
            child_type("text", "text"),
            Some("orderingKey"),
        ),
        (
            "min 10",
            parent_type(20, mfo.clone()),
            ordered(json!({"min": "10"})),
            Some("orderingKey"),
        ),
        (
            "max 19",
            parent_type(20, mfo.clone()),
            ordered(json!({"max": "19"})),
            Some("orderingKey"),
        ),
        (
            "1..=20",
            parent_type(20, mfo),
            ordered(json!({"min": "1", "max": "20"})),
            None,
        ),
        (
            "one-from-many",
            parent_type(20, json!({"to": "one", "from": "many"})),
            child_type("text", "integer"),
            Some("id"),
        ),
    ] {
        let found = entity_model_findings(p, c);
        match member {
            None => assert_eq!(found, [], "{label}: {found:?}"),
            Some(m) => assert_finding(
                &found,
                object_codes::INVALID_OWNED_COLLECTION,
                &format!("/objectTypes/0/ownedCollections/0/{m}"),
            ),
        }
    }
}

#[test]
fn row_preconditions_cannot_read_computed_child_properties() {
    let mut child = child_type("text", "integer");
    child["properties"][4]["computed"] = json!("self.quantity * 2");
    let cfg =
        json!({"id": COLLECTION, "preconditions": ["self.double_quantity > 0"], "derive": {}});
    let found = admit_diags(
        vec![
            parent_artifact(&ordinary_parent_type()),
            child_artifact(&child),
        ],
        action_artifact(&row_effect(&cfg)),
    );
    assert_diag(
        &found,
        TARGET_NOT_WRITABLE,
        Some(COLLECTIONS_PTR),
        "double_quantity",
    );
}

#[test]
fn parent_values_schema_cannot_include_a_lifecycle_property() {
    let mut parent = ordinary_parent_type();
    parent["properties"] = json!([ir::property("status", ir::enum_type(&["open", "closed"]))]);
    parent["lifecycles"] = json!([ir::lifecycle(
        "status",
        &["open"],
        &["closed"],
        json!([ir::transition("close", &["open"], "closed")])
    )]);
    let mut action = action_artifact(&row_effect(&valid_collection_action()));
    action["payload"]["inputSchema"]["properties"]["parentValues"] =
        ir::closed_schema(json!({"status": {"type": "string"}}), &["status"]);
    let found = admit_diags(
        vec![
            parent_artifact(&parent),
            child_artifact(&child_type("text", "integer")),
        ],
        action,
    );
    assert_diag(
        &found,
        DIRECT_LIFECYCLE_WRITE,
        Some("/payload/effectProgram/parentValuesField"),
        "lifecycle property",
    );
}

#[test]
fn parent_and_rows_rejects_types_without_owned_collections() {
    let mut action = action_artifact(&row_effect(&valid_collection_action()));
    action["payload"]["effectProgram"]["collections"] = json!([]);
    action["payload"]["writes"] = json!([{"entityKind": PARENT, "change": "created"}, {"entityKind": PARENT, "change": "modified"}]);
    let found = admit_pairs(
        vec![
            parent_artifact(&json!({"name": PARENT})),
            child_artifact(&child_type("text", "integer")),
        ],
        action,
    );
    assert_finding(&found, TARGET_NOT_WRITABLE, COLLECTIONS_PTR);
}

#[test]
fn row_derivations_cannot_target_inherited_child_lifecycle_properties() {
    let base = entity_artifact(
        CHILD_BASE_ARTIFACT,
        CHILD_BASE,
        &json!({"name":CHILD_BASE,"properties":[ir::property("status",ir::enum_type(&["open","closed"]))],"lifecycles":[ir::lifecycle("status",&["open"],&["closed"],json!([ir::transition("close",&["open"],"closed")]))]}),
        json!([]),
    );
    let mut ch = child_type("text", "integer");
    ch["extends"] = json!(CHILD_BASE);
    let child = entity_artifact(
        CHILD_ARTIFACT,
        CHILD,
        &ch,
        json!([{"artifactId":CHILD_BASE_ARTIFACT,"kind":"entity","version":"1.0.0","required":true}]),
    );
    let mut cfg = valid_collection_action();
    cfg["derive"] = json!({"status": "self.status"});
    let found = admit_diags(
        vec![parent_artifact(&ordinary_parent_type()), base, child],
        action_artifact(&row_effect(&cfg)),
    );
    assert_diag(
        &found,
        DIRECT_LIFECYCLE_WRITE,
        Some(COLLECTIONS_PTR),
        "lifecycle",
    );
}

#[test]
fn nested_owned_collections_are_rejected_including_inherited_child_ownership() {
    let parent = ordinary_parent_type();
    let mut child = child_type("text", "integer");
    child["links"] = json!([ir::link("parts", "test.Part", "many", "one")]);
    child["ownedCollections"] = j(
        r#"[{"id":"parts","childType":"test.Part","rowIdProperty":"row_id","orderingKey":"idx","cascadeOnParentDelete":true,"maxRows":20}]"#,
    );
    let mut part = child_type("text", "integer");
    part["name"] = json!("test.Part");
    assert_finding(
        &model_findings(vec![parent.clone(), child.clone(), part.clone()]),
        object_codes::INVALID_OWNED_COLLECTION,
        "/objectTypes/0/ownedCollections/0/childType",
    );
    child["name"] = json!(CHILD_BASE);
    let inherited = model_findings(vec![
        parent,
        json!({"name": CHILD, "extends": CHILD_BASE}),
        child,
        part,
    ]);
    assert_finding(
        &inherited,
        object_codes::INVALID_OWNED_COLLECTION,
        "/objectTypes/0/ownedCollections/0/childType",
    );
}

#[test]
fn owned_links_require_defaults_for_required_stored_link_properties() {
    for (prop, refused) in [
        (ir::primitive_property("label", "text"), true),
        (
            j(r#"{"id":"label","type":{"kind":"text"},"default":"owned"}"#),
            false,
        ),
        (
            j(r#"{"id":"label","type":{"kind":"text"},"constraints":{"nullable":true}}"#),
            false,
        ),
    ] {
        let mut parent = ordinary_parent_type();
        parent["links"][0]["properties"] = json!([prop]);
        let found = entity_model_findings(parent, child_type("text", "integer"));
        assert_eq!(
            found
                .iter()
                .any(|(c, _)| c == object_codes::INVALID_OWNED_COLLECTION),
            refused,
            "{found:?}"
        );
    }
}

#[test]
fn parent_row_actions_reject_lifecycle_only_cas_touch_targets() {
    for computed in [false, true] {
        let mut parent = ordinary_parent_type();
        parent["properties"] = json!([{"id": "status", "type": ir::enum_type(&["open", "closed"]), "default": "open"}]);
        parent["lifecycles"] = json!([ir::lifecycle(
            "status",
            &["open"],
            &["closed"],
            json!([ir::transition("close", &["open"], "closed")])
        )]);
        if computed {
            parent["properties"].as_array_mut().expect("props").push(j(
                r#"{"id":"display_status","type":{"kind":"text"},"computed":"self.status"}"#,
            ));
        }
        let found = admit_diags(
            vec![
                entity_artifact(PARENT_ARTIFACT, PARENT, &parent, json!([])),
                child_artifact(&child_type("text", "integer")),
            ],
            action_artifact(&row_effect(&valid_collection_action())),
        );
        assert_diag(&found, TARGET_NOT_WRITABLE, None, "CAS touches");
    }
}

#[test]
fn closed_parent_patch_schema_rejects_unknown_and_reserved_members() {
    for name in ["unknown_required", "_norn_internal"] {
        let mut action = action_artifact(&row_effect(&valid_collection_action()));
        action["payload"]["inputSchema"]["properties"]["parentValues"] = json!({"type":"object","properties":{name:{"type":"string"}},"required":[name],"additionalProperties":false});
        assert_finding(
            &admit_pairs(independent_entities(), action),
            TARGET_NOT_WRITABLE,
            "/payload/effectProgram/parentValuesField",
        );
    }
}

#[test]
fn owned_links_also_check_required_properties_inherited_from_a_parent_link() {
    let mut base = ordinary_parent_type();
    let cols = base["ownedCollections"].clone();
    base.as_object_mut()
        .expect("base")
        .remove("ownedCollections");
    base["name"] = json!("test.OrderBase");
    base["links"][0]["properties"] = json!([ir::primitive_property("label", "text")]);
    let found = model_findings(vec![
        base,
        json!({"name": PARENT, "extends": "test.OrderBase", "ownedCollections": cols}),
        child_type("text", "integer"),
    ]);
    assert_finding(
        &found,
        object_codes::INVALID_OWNED_COLLECTION,
        "/objectTypes/1/ownedCollections",
    );
}

#[test]
fn row_effect_plumbing_can_share_a_name_with_parent_lifecycle_properties() {
    let mut parent = ordinary_parent_type();
    parent["properties"].as_array_mut().expect("props").push(json!({"id": "parent_version", "type": ir::enum_type(&["open", "closed"]), "default": "open"}));
    parent["lifecycles"] = json!([ir::lifecycle(
        "parent_version",
        &["open"],
        &["closed"],
        json!([ir::transition("close", &["open"], "closed")])
    )]);
    let entities = vec![
        entity_artifact(PARENT_ARTIFACT, PARENT, &parent, json!([])),
        child_artifact(&child_type("text", "integer")),
    ];
    let mut action = action_artifact(&row_effect(&valid_collection_action()));
    action["payload"]["effectProgram"]["parentVersionField"] = json!("parent_version");
    let input = &mut action["payload"]["inputSchema"];
    let props = input["properties"].as_object_mut().expect("props");
    let ver = props.remove("parentVersion").expect("CAS");
    props.insert("parent_version".to_owned(), ver);
    for f in input["required"].as_array_mut().expect("req") {
        if f.as_str() == Some("parentVersion") {
            *f = json!("parent_version");
        }
    }
    assert_eq!(admit_diags(entities.clone(), action.clone()), []);
    action["payload"]["inputSchema"]["properties"]["parentValues"] = j(
        r#"{"type":"object","properties":{"parent_version":{"type":"string"}},"additionalProperties":false}"#,
    );
    assert_diag(
        &admit_diags(entities, action),
        DIRECT_LIFECYCLE_WRITE,
        None,
        "",
    );
}

#[test]
fn owned_row_derivations_cannot_write_generated_naming_series_keys() {
    for inherited in [false, true] {
        let mut child = child_type("text", "integer");
        let series = j(
            r#"{"name":"primary","properties":["number"],"namingSeries":{"pattern":"LINE-{YYYY}-{#####}","timezone":"UTC","resetPolicy":"year","gapPolicy":"gapless_within_commit"}}"#,
        );
        let mut entities = vec![entity_artifact(
            PARENT_ARTIFACT,
            PARENT,
            &ordinary_parent_type(),
            json!([]),
        )];
        if inherited {
            child["extends"] = json!(CHILD_BASE);
            entities.push(entity_artifact(CHILD_BASE_ARTIFACT, CHILD_BASE, &json!({"name":CHILD_BASE,"properties":[ir::primitive_property("number","text")],"identity":[series]}), json!([])));
        } else {
            child["properties"]
                .as_array_mut()
                .expect("props")
                .push(ir::primitive_property("number", "text"));
            child["identity"] = json!([series]);
        }
        entities.push(child_artifact(&child));
        let mut cfg = valid_collection_action();
        cfg["derive"]["number"] = json!("\"LINE-1\"");
        let found = admit_diags(entities, action_artifact(&row_effect(&cfg)));
        assert_diag(&found, TARGET_NOT_WRITABLE, None, "generated naming-series");
    }
}

#[test]
fn row_operation_items_must_admit_the_bounded_json_operation_profile() {
    for (items, accepted) in [
        (json!({"type": "string"}), false),
        (
            j(
                r#"{"type":"object","properties":{"unrelated":{"type":"string"}},"additionalProperties":false}"#,
            ),
            false,
        ),
        (
            j(r#"{"type":["null","boolean","number","string","array","object"]}"#),
            true,
        ),
    ] {
        let mut action = action_artifact(&row_effect(&valid_collection_action()));
        action["payload"]["inputSchema"]["properties"]["rowOps"] =
            json!({"type": "array", "items": items});
        let found = admit_diags(independent_entities(), action);
        if accepted {
            assert_eq!(found, [], "{found:?}");
        } else {
            assert_diag(&found, TARGET_NOT_WRITABLE, None, "row-operation items");
        }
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
