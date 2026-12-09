use std::collections::BTreeSet;

use norn_ir::ArtifactEnvelope;
use serde_json::{Value, json};

use super::{DECLASSIFICATION_SLOT, check};
use crate::entity_scopes::ScopedViews;

const DOSSIER: &str = include_str!(
    "../../../../fixtures/packs/compartmented-ifc/artifacts/intel.Dossier.entity.json"
);
const DISPATCH: &str = include_str!(
    "../../../../fixtures/packs/compartmented-ifc/artifacts/intel.Dispatch.entity.json"
);
const MARKINGS: &str = include_str!(
    "../../../../fixtures/packs/compartmented-ifc/artifacts/intel.compartment.markings.entity.json"
);
const ACTION: &str = include_str!(
    "../../../../fixtures/packs/compartmented-ifc/artifacts/intel.dispatch.create_alpha_influenced.action.json"
);
const MULTI_SHIFT: &str = include_str!("../../../../fixtures/ifc/multi-shift-derive.json");

fn findings(raw: Value, base: impl IntoIterator<Item = Value>) -> Vec<String> {
    let candidate = [serde_json::from_value::<ArtifactEnvelope>(raw).expect("candidate")];
    let base: Vec<ArtifactEnvelope> = base
        .into_iter()
        .map(|json| serde_json::from_value(json).expect("base"))
        .collect();
    let views = ScopedViews::new(&candidate, &base, &BTreeSet::new());
    check(&candidate, &base, &views)
        .into_iter()
        .map(|finding| finding.span.expect("location").pointer)
        .collect()
}

fn run_with(raw: Value, policies: &[Value]) -> Vec<String> {
    let base =
        [DOSSIER, DISPATCH, MARKINGS].map(|json| serde_json::from_str(json).expect("fixture"));
    findings(raw, base.into_iter().chain(policies.iter().cloned()))
}

fn run(raw: Value) -> Vec<String> {
    run_with(raw, &[])
}

fn object<'a>(value: &'a mut Value, pointer: &str) -> &'a mut serde_json::Map<String, Value> {
    value
        .pointer_mut(pointer)
        .and_then(Value::as_object_mut)
        .expect("object")
}

#[test]
fn multi_shift_fixture_joins_only_fallible_derive_reads_into_the_action_pc() {
    let fixture: Value = serde_json::from_str(MULTI_SHIFT).expect("fixture");
    let rows = |key: &str| fixture.get(key).and_then(Value::as_array).expect("rows");
    for action_id in ["close_shift", "open_shift", "open_shift_with_ratio"] {
        let id = json!(format!("demo.drawer.{action_id}"));
        let case = rows("cases")
            .iter()
            .find(|case| case.pointer("/action/payload/actionId") == Some(&id))
            .expect("case");
        let found = findings(
            case.get("action").cloned().expect("action"),
            rows("base").clone(),
        );
        assert_eq!(Some(&json!(found)), case.get("v1Findings"), "{action_id}");
        assert_eq!(Some(&json!(found)), case.get("v2Target"), "{action_id}");
    }
}

#[test]
fn action_data_dependencies_and_pc_reach_their_sinks() {
    let mut action: Value = serde_json::from_str(ACTION).expect("fixture");
    assert_eq!(run(action.clone()), Vec::<String>::new());
    let mut without_link = action.clone();
    let payload = object(&mut without_link, "/payload");
    assert!(payload.remove("createLinks").is_some());
    assert_eq!(run(without_link.clone()), Vec::<String>::new());
    let effect = object(&mut without_link, "/payload/effectProgram");
    effect.insert("objectIdField".into(), json!("dossier_id"));
    assert_eq!(run(without_link), ["/payload/effectProgram"]);
    let payload = object(&mut action, "/payload");
    payload.insert(
        "derive".into(),
        json!([
            {"field":"alpha_note","expression":"(slice.dossier.alpha_brief)"},
            {"field":"summary","expression":"input.alpha_note"}
        ]),
    );
    payload.insert("commands".into(), json!([
        {"connector":"example", "operation":"create", "doctype":"Dispatch", "fields":{"name":"'fixed'"}}
    ]));
    assert_eq!(run(action), ["/payload/commands/0", "/payload/derive/1"]);
}

#[test]
fn flow_branch_pc_reaches_a_downstream_output() {
    let action: Value = serde_json::from_str(ACTION).expect("fixture");
    let slice = action.pointer("/payload/slice").expect("slice");
    let graph = json!({
        "nodes":[
            {"id":"in","name":"Input","type":"inputNode"},
            {"id":"branch","name":"Branch","type":"switchNode","content":{"statements":[
                {"id":"test","condition":"slice.dossier.alpha_brief != ''"}
            ]}},
            {"id":"emit","name":"Emit","type":"expressionNode","content":{"expressions":[
                {"id":"emit-facts","key":"facts","value":"[]"}
            ]}},
            {"id":"out","name":"Output","type":"outputNode"}
        ],
        "edges":[
            {"id":"1","sourceId":"in","targetId":"branch"},
            {"id":"2","sourceId":"branch","targetId":"emit","sourceHandle":"test"},
            {"id":"3","sourceId":"emit","targetId":"out"}
        ]
    });
    let rule = json!({
        "artifactId":"intel.flow_rule","version":"1.0.0","irVersion":"0.1",
        "scope":{},"lifecycle":"draft","kind":"rule","namespace":"intel","name":"Flow",
        "dependencies":[],"provenance":{"source":"system"},
        "payload":{
            "ruleId":"intel.flow","ruleVersion":"2.0","scopeRequired":[],"inputSchema":{},
            "outputSchema":{},"contract":"decide","slice":slice,"graph":graph
        }
    });
    assert_eq!(run(rule), ["/payload/graph/nodes/3"]);
}

#[test]
fn explicit_declassification_requires_audit_scope_and_never_waives_pc() {
    let mut action: Value = serde_json::from_str(ACTION).expect("fixture");
    let payload = object(&mut action, "/payload");
    payload.insert("preconditions".into(), json!(["slice.dossier.code != ''"]));
    payload.insert("ledgerCategory".into(), json!("ifc.declassification"));
    payload.insert(
        "derive".into(),
        json!([
            {"field":"alpha_note","expression":"(slice.dossier.alpha_brief)"},
            {"field":"summary","expression":"input.alpha_note"}
        ]),
    );
    let contract = json!({
        "justification": "Reviewed summary omits raw alpha brief",
        "rules": [{"sink": "/payload/derive/1", "fromMarkings": ["compartment.alpha"]}]
    });
    payload.insert(
        "extensions".into(),
        json!({ DECLASSIFICATION_SLOT: contract }),
    );
    assert_eq!(run(action.clone()), Vec::<String>::new());

    let mut unaudited = action.clone();
    object(&mut unaudited, "/payload").remove("ledgerCategory");
    assert_eq!(
        run(unaudited),
        ["/payload/derive/1", "/payload/ledgerCategory"]
    );

    let mut residual = action.clone();
    object(&mut residual, "/payload/derive/1").insert(
        "expression".into(),
        json!("input.alpha_note + slice.dossier.beta_brief"),
    );
    assert_eq!(run(residual), ["/payload/derive/1"]);

    let mut implicit_pc = action;
    let pc_payload = object(&mut implicit_pc, "/payload");
    pc_payload.insert(
        "preconditions".into(),
        json!(["slice.dossier.alpha_brief != ''"]),
    );
    pc_payload.insert(
        "commands".into(),
        json!([{
            "connector": "example",
            "operation": "create",
            "doctype": "Dispatch",
            "fields": {"name": "'ok'"}
        }]),
    );
    pc_payload.insert(
        "extensions".into(),
        json!({
            DECLASSIFICATION_SLOT: {
                "justification": "Attempted pc waiver",
                "rules": [
                    {"sink": "/payload/derive/1", "fromMarkings": ["compartment.alpha"]},
                    {"sink": "/payload/commands/0", "fromMarkings": ["compartment.alpha"]}
                ]
            }
        }),
    );
    assert_eq!(run(implicit_pc), ["/payload/commands/0"]);
}

enum ClearedSinkVariant {
    UpsertOnly,
    DeriveLeak,
    Command,
    UpdateLink,
    QuantityEffect,
}

fn build_cleared_action(
    call_policy_id: &str,
    alpha_expr: &str,
    with_access: bool,
    variant: &ClearedSinkVariant,
) -> Value {
    let mut action: Value = serde_json::from_str(ACTION).expect("fixture");
    let payload = object(&mut action, "/payload");
    payload.insert(
        "effectProgram".into(),
        json!({
            "kind": "upsert_input_object", "objectIdField": "dispatch_id",
            "objectKind": "intel.Dispatch", "entityArtifactId": "intel.Dispatch.entity",
            "entityArtifactVersion": "1.0.0", "writeMode": {"kind": "update_only"}
        }),
    );
    if !matches!(variant, ClearedSinkVariant::UpdateLink) {
        payload.remove("createLinks");
    }
    if with_access {
        payload.insert(
            "access".into(),
            json!({"artifactId": call_policy_id, "version": "1.0.0"}),
        );
    }
    match variant {
        ClearedSinkVariant::UpsertOnly | ClearedSinkVariant::UpdateLink => {}
        ClearedSinkVariant::DeriveLeak => {
            payload.insert(
                "derive".into(),
                json!([{"field": "summary", "expression": alpha_expr}]),
            );
        }
        ClearedSinkVariant::Command => {
            payload.insert(
                "commands".into(),
                json!([{"connector": "ex", "operation": "create", "doctype": "Dispatch", "fields": {"name": "'x'"}}]),
            );
        }
        ClearedSinkVariant::QuantityEffect => {
            payload.insert(
                "quantityEffect".into(),
                json!({
                    "ledgerId": "intel.ledger",
                    "operation": {
                        "kind": "post_reservation",
                        "reservationIdField": "dispatch_id",
                        "postingIdField": "summary"
                    }
                }),
            );
        }
    }
    action
}

#[test]
fn cleared_caller_precondition_ifc_matrix() {
    let policy = |id: &str, rules: Value| {
        json!({
            "artifactId": id, "version": "1.0.0", "irVersion": "0.1", "scope": {},
            "lifecycle": "draft", "kind": "policy", "namespace": "intel", "name": id,
            "dependencies": [], "provenance": {"source": "system"},
            "payload": {"accessVersion": "0.1", "policyId": id, "rules": rules}
        })
    };
    let call_policy_id = ["intel", "call", "policy"].join(".");
    let reveal_policy_id = ["intel", "reveal", "policy"].join(".");
    let action_id = ["intel", "dispatch", "create_alpha_influenced"].join(".");
    let alpha_expr = ["slice", "dossier", "alpha_brief"].join(".");
    let reveal_rule = |roles: &[&str]| {
        json!({
            "ruleId": "reveal_alpha", "actions": ["norn.reveal"], "resourceType": "norn.Marking",
            "scope": {"dimensions": ["org"]},
            "allOf": [{"role": {"anyOf": roles}}, {"marking": {"anyOf": ["compartment.alpha"]}}]
        })
    };
    let action_rule = |roles: &[&str]| {
        json!({
            "ruleId": "call", "actions": [&action_id],
            "resourceType": "intel.Dispatch", "scope": {"dimensions": ["org"]},
            "allOf": [{"role": {"anyOf": roles}}]
        })
    };
    let admin = &["payroll_admin"][..];
    let mixed = &["payroll_admin", "auditor"][..];
    let none = &[][..];
    for (vlabel, variant, refused) in [
        (
            "upsert",
            ClearedSinkVariant::UpsertOnly,
            &["/payload/effectProgram"][..],
        ),
        (
            "link",
            ClearedSinkVariant::UpdateLink,
            &["/payload/createLinks", "/payload/effectProgram"][..],
        ),
        (
            "qty",
            ClearedSinkVariant::QuantityEffect,
            &["/payload/effectProgram", "/payload/quantityEffect"][..],
        ),
    ] {
        for (clabel, call_roles, reveal_roles, with_access, cleared) in [
            ("cleared", admin, admin, true, true),
            ("uncleared", mixed, admin, true, false),
            ("no-access", admin, admin, false, false),
            ("no-reveal", admin, none, true, false),
        ] {
            let action = build_cleared_action(&call_policy_id, &alpha_expr, with_access, &variant);
            let mut policies = vec![policy(&call_policy_id, json!([action_rule(call_roles)]))];
            if !reveal_roles.is_empty() {
                policies.push(policy(
                    &reveal_policy_id,
                    json!([reveal_rule(reveal_roles)]),
                ));
            }
            let expected = if cleared { &[][..] } else { refused };
            assert_eq!(run_with(action, &policies), expected, "{vlabel}-{clabel}");
        }
    }
    for (label, variant, expected) in [
        (
            "derive-leak-stays-refused",
            ClearedSinkVariant::DeriveLeak,
            &["/payload/derive/0"][..],
        ),
        (
            "command-stays-refused",
            ClearedSinkVariant::Command,
            &["/payload/commands/0"][..],
        ),
    ] {
        let action = build_cleared_action(&call_policy_id, &alpha_expr, true, &variant);
        let policies = vec![
            policy(&call_policy_id, json!([action_rule(admin)])),
            policy(&reveal_policy_id, json!([reveal_rule(admin)])),
        ];
        assert_eq!(run_with(action, &policies), expected, "{label}");
    }
}
