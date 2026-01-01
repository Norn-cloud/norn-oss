//! `AccessIR` → Cedar compile goldens and T2 admission codes (T5-AZ-1 #2576,
//! T5-AZ-2 #2577).

#![allow(
    clippy::expect_used,
    reason = "test helpers outside #[test] fns fail loudly on a broken fixture"
)]

use norn_authz::{AuthzCode, AuthzSchema, compile};
use norn_ir::access::AccessIr;
use serde_json::{Value, json};

const PROJECTED: &str = include_str!("fixtures/order.cedarschema");
const ORDER_ACCESS: &str = include_str!("fixtures/order_access.json");
const ORDER_ACCESS_GOLDEN: &str = include_str!("goldens/order_access.cedar");
const MARKING_SCHEMA: &str = r#"
namespace norn {
  entity Marking = {
    scope: Norn::Scope,
    id: String
  };
}
namespace Norn {
  action "norn.reveal" appliesTo {
    principal: [Actor],
    resource: [norn::Marking],
    context: { scope: Scope }
  };
  action "norn.declassify" appliesTo {
    principal: [Actor],
    resource: [norn::Marking],
    context: { scope: Scope }
  };
}
"#;

fn schema() -> AuthzSchema {
    AuthzSchema::from_projected_cedarschema(PROJECTED).expect("projected schema loads")
}

fn marking_schema() -> AuthzSchema {
    AuthzSchema::from_projected_cedarschema_fragments(&[PROJECTED, MARKING_SCHEMA])
        .expect("projected marking schema loads")
}

fn access(value: Value) -> AccessIr {
    serde_json::from_value(value).expect("AccessIR decodes")
}

fn rule(overrides: &Value) -> Value {
    let mut rule = json!({
        "ruleId": "r",
        "actions": ["commerce.order.view"],
        "resourceType": "commerce.SalesOrder",
        "scope": { "dimensions": ["org"] }
    });
    if let (Some(rule), Some(overrides)) = (rule.as_object_mut(), overrides.as_object()) {
        for (key, value) in overrides {
            rule.insert(key.clone(), value.clone());
        }
    }
    rule
}

fn policy(rules: &[Value]) -> AccessIr {
    access(json!({
        "accessVersion": "0.1",
        "policyId": "p",
        "rules": rules,
    }))
}

fn codes(access: &AccessIr) -> Vec<AuthzCode> {
    let error = compile(&schema(), access).expect_err("must be rejected");
    error.diagnostics().iter().map(|d| d.code).collect()
}

#[test]
fn order_access_golden_determinism_scope_conjunct_and_empty_policy() {
    let access: AccessIr = serde_json::from_str(ORDER_ACCESS).expect("fixture decodes");
    let compiled = compile(&schema(), &access).expect("fixture compiles and validates");
    let cedar = compiled.to_cedar();
    assert_eq!(cedar, ORDER_ACCESS_GOLDEN);
    assert_eq!(
        compiled.policy_ids().collect::<Vec<_>>(),
        [
            "commerce.order_access/view_own_or_watched",
            "commerce.order_access/approve",
            "commerce.order_access/view_any_in_org",
        ]
    );
    assert_eq!(
        cedar,
        compile(&schema(), &access).expect("compiles").to_cedar()
    );
    let permits = cedar.matches("permit (").count();
    assert_eq!(permits, 3);
    assert_eq!(
        cedar
            .matches("principal.scope == context.scope &&\n  resource.scope == context.scope")
            .count(),
        permits
    );
    assert!(!cedar.contains("forbid"));

    let empty = compile(&schema(), &policy(&[])).expect("empty compiles");
    assert_eq!(empty.len(), 0);
    assert_eq!(empty.to_cedar(), "");
}

#[test]
fn projected_schema_loads_json_and_refuses_malformed_with_stable_codes() {
    let projected = json!({
        "commerce": {
            "entityTypes": {
                "SalesOrder": {
                    "shape": {
                        "type": "Record",
                        "attributes": {
                            "scope": { "type": "Norn::Scope" },
                            "customer": { "type": "Entity", "name": "Norn::Actor" }
                        }
                    }
                }
            },
            "actions": {}
        },
        "Norn": {
            "entityTypes": {
                "Actor": {
                    "memberOfTypes": ["Role"],
                    "shape": {
                        "type": "Record",
                        "attributes": { "scope": { "type": "Scope" } }
                    }
                }
            },
            "actions": {
                "commerce.order.view": {
                    "appliesTo": {
                        "principalTypes": ["Actor"],
                        "resourceTypes": ["commerce::SalesOrder"],
                        "context": {
                            "type": "Record",
                            "attributes": { "scope": { "type": "Scope" } }
                        }
                    }
                }
            }
        }
    });
    let json_schema = AuthzSchema::from_projected_json(&projected.to_string()).expect("JSON loads");
    assert_eq!(
        compile(&json_schema, &policy(&[rule(&json!({}))]))
            .expect("compiles")
            .len(),
        1
    );

    for (raw, expected) in [
        ("namespace {", AuthzCode::SchemaParse),
        (
            "namespace commerce { entity Order = { scope: Norn::Missing }; }",
            AuthzCode::SchemaInvalid,
        ),
        ("namespace Norn { entity Role; }", AuthzCode::SchemaInvalid),
    ] {
        let error = AuthzSchema::from_projected_cedarschema(raw).expect_err(raw);
        assert!(error.has(expected), "{raw}: {error}");
    }
    let json_err = AuthzSchema::from_projected_json("{ not json").expect_err("parse error");
    assert!(json_err.has(AuthzCode::SchemaParse), "{json_err}");

    let unscoped_actor = AuthzSchema::from_projected_cedarschema(
        "namespace commerce { entity SalesOrder = { scope: Norn::Scope }; }
         namespace Norn {
           entity Actor in [Role];
           action \"commerce.order.view\" appliesTo {
             principal: [Actor],
             resource: [commerce::SalesOrder],
             context: { scope: Scope }
           };
         }",
    )
    .expect("loads");
    let error = compile(&unscoped_actor, &policy(&[rule(&json!({}))]))
        .expect_err("principal.scope is undeclared");
    assert!(error.has(AuthzCode::PolicyInvalid), "{error}");
}

#[test]
fn schema_and_structural_refusals_emit_stable_codes() {
    for overrides in [
        json!({ "actions": ["commerce.order.delete"] }),
        json!({ "resourceType": "commerce.Invoice" }),
        json!({ "actions": ["commerce.note.read"], "resourceType": "commerce.Note" }),
        json!({
            "actions": ["commerce.order.approve"],
            "allOf": [{ "context": { "name": "mfa", "op": "lt", "value": 3 } }]
        }),
    ] {
        assert!(
            codes(&policy(&[rule(&overrides)])).contains(&AuthzCode::PolicyInvalid),
            "{overrides}"
        );
    }
    for overrides in [
        json!({ "allOf": [{ "rel": { "from": "resource", "role": "approver" } }] }),
        json!({ "allOf": [{ "rel": { "from": "principal", "role": "managers" } }] }),
    ] {
        assert!(
            codes(&policy(&[rule(&overrides)]))
                .iter()
                .any(|code| matches!(code, AuthzCode::PolicyInvalid | AuthzCode::PolicyLint)),
            "{overrides}"
        );
    }

    for (doc, expected) in [
        (
            policy(&[rule(&json!({ "scope": { "dimensions": ["tenant"] } }))]),
            AuthzCode::AccessScopeOrgRequired,
        ),
        (
            policy(&[rule(&json!({ "actions": [] }))]),
            AuthzCode::AccessActionsEmpty,
        ),
        (
            policy(&[rule(&json!({})), rule(&json!({}))]),
            AuthzCode::AccessRuleDuplicate,
        ),
        (
            policy(&[rule(&json!({ "allOf": [{ "role": { "anyOf": [] } }] }))]),
            AuthzCode::AccessRolesEmpty,
        ),
        (
            policy(&[rule(&json!({
                "allOf": [{ "context": { "name": "scope", "op": "eq", "value": "x" } }]
            }))]),
            AuthzCode::AccessContextReserved,
        ),
        (
            policy(&[rule(&json!({ "resourceType": "commerce::SalesOrder" }))]),
            AuthzCode::AccessNameInvalid,
        ),
        (
            policy(&[rule(&json!({ "resourceType": "in.SalesOrder" }))]),
            AuthzCode::AccessNameInvalid,
        ),
        (
            access(json!({ "accessVersion": "0.1", "policyId": " ", "rules": [] })),
            AuthzCode::AccessIdEmpty,
        ),
    ] {
        assert_eq!(codes(&doc), [expected]);
    }
}

#[test]
fn marking_condition_admission_and_canonical_id_grammar() {
    let valid = policy(&[rule(&json!({
        "actions": ["norn.reveal"],
        "resourceType": "norn.Marking",
        "allOf": [{ "marking": { "anyOf": ["pii.contact", "pii.health"] } }]
    }))]);
    let compiled = compile(&marking_schema(), &valid).expect("marking policy compiles");
    assert!(compiled.to_cedar().contains(
        r#"(resource has "id" && (resource["id"] == "pii.contact" || resource["id"] == "pii.health"))"#
    ));

    for (overrides, expected) in [
        (
            json!({
                "actions": ["norn.reveal"],
                "resourceType": "commerce.SalesOrder",
                "allOf": [{ "marking": { "anyOf": ["pii.contact"] } }]
            }),
            AuthzCode::AccessMarkingResource,
        ),
        (
            json!({
                "actions": ["commerce.order.view"],
                "resourceType": "norn.Marking",
                "allOf": [{ "marking": { "anyOf": ["pii.contact"] } }]
            }),
            AuthzCode::AccessMarkingAction,
        ),
        (
            json!({
                "actions": ["norn.reveal"],
                "resourceType": "norn.Marking",
                "allOf": [{ "marking": { "anyOf": [] } }]
            }),
            AuthzCode::AccessMarkingsEmpty,
        ),
        (
            json!({
                "actions": ["norn.declassify"],
                "resourceType": "norn.Marking",
                "allOf": [{ "marking": { "anyOf": ["*"] } }]
            }),
            AuthzCode::AccessMarkingIdInvalid,
        ),
        (
            json!({
                "actions": ["norn.reveal"],
                "resourceType": "norn.Marking",
                "allOf": [{ "marking": { "anyOf": [" pii.contact"] } }]
            }),
            AuthzCode::AccessMarkingIdInvalid,
        ),
    ] {
        let error = compile(&marking_schema(), &policy(&[rule(&overrides)])).expect_err("refused");
        assert!(error.has(expected), "{overrides}: {error}");
    }

    for id in [
        "PII/Contact",
        "PII.contact",
        "pii..contact",
        ".pii",
        "pii.",
        "1pii",
        "pii.1contact",
        "pii-contact",
        "pii.é",
        "pii contact",
    ] {
        let mut doc = policy(&[rule(
            &json!({"actions":["norn.reveal"], "resourceType":"norn.Marking"}),
        )]);
        doc.rules.first_mut().expect("rule").all_of =
            vec![norn_ir::access::AccessCondition::Marking(
                norn_ir::access::MarkingCondition {
                    any_of: vec![norn_ir::MarkingId(id.to_owned())],
                },
            )];
        let error = compile(&marking_schema(), &doc).expect_err("noncanonical id refused");
        assert!(
            error.has(AuthzCode::AccessMarkingIdInvalid),
            "{id}: {error}"
        );
    }
    for id in ["pii", "pii.contact", "pii.contact_2", "a0"] {
        let doc = policy(&[rule(
            &json!({"actions":["norn.reveal"], "resourceType":"norn.Marking", "allOf":[{"marking":{"anyOf":[id]}}]}),
        )]);
        compile(&marking_schema(), &doc).expect("canonical id compiles");
    }
}

#[test]
fn arbitrary_expressions_and_mistyped_scope_are_rejected() {
    for node in [
        json!({ "expression": "principal.role == 'admin' or true" }),
        json!({ "zen": "true" }),
        json!({ "cedar": "true" }),
        json!({ "context": { "name": "mfa", "op": "eq", "value": true, "expression": "true" } }),
        json!({ "context": { "name": "mfa", "op": "eq", "value": { "expression": "true" } } }),
        json!({ "context": { "name": "mfa", "op": "eq", "value": 1.5 } }),
        json!({ "context": { "name": "mfa", "op": "matches", "value": true } }),
    ] {
        let document = json!({
            "accessVersion": "0.1",
            "policyId": "p",
            "rules": [rule(&json!({ "allOf": [node] }))],
        });
        assert!(
            serde_json::from_value::<AccessIr>(document).is_err(),
            "{node} must not decode"
        );
    }

    let smuggled = policy(&[rule(&json!({
        "actions": ["commerce.order.approve"],
        "allOf": [{ "context": { "name": "mfa == true || true", "op": "eq", "value": true } }]
    }))]);
    assert_eq!(codes(&smuggled), [AuthzCode::AccessNameInvalid]);

    let unscoped = json!({
        "accessVersion": "0.1",
        "policyId": "p",
        "rules": [{
            "ruleId": "r",
            "actions": ["commerce.order.view"],
            "resourceType": "commerce.SalesOrder"
        }]
    });
    assert!(serde_json::from_value::<AccessIr>(unscoped).is_err());

    for scope_type in ["String", "{ org: String }", "Long"] {
        let projected = format!(
            "namespace commerce {{ entity SalesOrder = {{ scope: {scope_type} }}; }}
             namespace Norn {{
               entity Actor in [Role] = {{ scope: {scope_type} }};
               action \"commerce.order.view\" appliesTo {{
                 principal: [Actor],
                 resource: [commerce::SalesOrder],
                 context: {{ scope: {scope_type} }}
               }};
             }}"
        );
        let schema = AuthzSchema::from_projected_cedarschema(&projected).expect("loads");
        let error = compile(&schema, &policy(&[rule(&json!({}))])).expect_err(scope_type);
        assert!(
            error
                .diagnostics()
                .iter()
                .all(|d| d.code == AuthzCode::SchemaScopeType),
            "{scope_type}: {error}"
        );
        assert!(
            error.has(AuthzCode::SchemaScopeType),
            "{scope_type}: {error}"
        );
    }
}
