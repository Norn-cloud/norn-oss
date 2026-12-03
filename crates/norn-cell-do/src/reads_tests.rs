//! the declared read rules as the hosted and dev hosts decide them.

use std::collections::BTreeMap;

use norn_ir::{RuntimeObject, RuntimeValue};
use norn_kernel::authz::{AttrValue, ScopeKey};
use serde_json::{Value, json};

use super::{DeclaredReads, ROW_MARKER, ReadStage, compile_set, row_attributes};
use crate::policy::Caller;

type TestResult = Result<(), Box<dyn std::error::Error>>;

pub(crate) const TILL: &str = "hr.CashTillShift";
const VALUES: &str = "norn.read.values";
const POPULATION: &str = "norn.read.population";

fn key() -> ScopeKey {
    ScopeKey {
        org: "org_a".into(),
        tenant: None,
        workspace: None,
        environment: Some("prod".into()),
        business_unit: None,
    }
}

fn provenance() -> Value {
    json!({ "source": "authoring_sdk", "sourcePath": "src/reads_tests.rs" })
}

fn scope_json() -> Value {
    json!({ "orgId": "org_a", "environmentId": "prod" })
}

/// A synthetic till shift: who counted it and the amount expected.
pub(crate) fn till_entity() -> Value {
    json!({
        "artifactId": "hr.CashTillShift.entity", "dependencies": [], "irVersion": "0.1",
        "kind": "entity", "lifecycle": "active", "name": "Cash till shift", "namespace": "hr",
        "payload": {
            "entityVersion": "2.0",
            "objectType": {
                "name": TILL,
                "identity": [{ "name": "primary", "properties": ["id"] }],
                "properties": [
                    { "id": "id", "type": { "kind": "text" } },
                    { "id": "cashier_id", "type": { "kind": "text" } },
                    { "id": "expected", "type": { "kind": "integer" } }
                ]
            }
        },
        "provenance": provenance(), "scope": scope_json(), "version": "1.0.0"
    })
}

/// A policy artifact of `rules` and `generic` rules.
pub(crate) fn policy(id: &str, rules: &Value, generic: &Value) -> Value {
    json!({
        "artifactId": id, "dependencies": [], "irVersion": "0.1", "kind": "policy",
        "lifecycle": "active", "name": "till access", "namespace": "hr",
        "payload": {
            "accessVersion": "0.1", "policyId": id.trim_end_matches(".policy"),
            "rules": rules, "genericRules": generic
        },
        "provenance": provenance(), "scope": scope_json(), "version": "1.0.0"
    })
}

/// One `norn.read` rule on the till over `all_of`.
pub(crate) fn read_rule(rule_id: &str, all_of: &Value) -> Value {
    json!({
        "ruleId": rule_id, "actions": ["norn.read"], "resourceType": TILL,
        "scope": { "dimensions": ["org", "environment"] }, "allOf": all_of
    })
}

/// The till's declared reads: a store manager reads every shift, a cashier
/// only the shift they counted.
pub(crate) fn till_rules() -> Value {
    json!([
        read_rule(
            "manager",
            &json!([{ "role": { "anyOf": ["store_manager"] } }])
        ),
        read_rule(
            "own_shift",
            &json!([
                { "role": { "anyOf": ["cashier"] } },
                { "resource": { "name": "cashier_id", "op": "eq",
                                "value": { "principalAttribute": "id" } } }
            ])
        )
    ])
}

fn compiled(artifacts: &[Value]) -> Result<DeclaredReads, String> {
    compile_set(&Value::Array(artifacts.to_vec()).to_string())
}

fn caller(subject: &str, roles: &[&str]) -> Caller {
    Caller {
        subject_id: subject.to_owned(),
        roles: roles.iter().map(|role| (*role).to_owned()).collect(),
        actor_kind: "user",
        role_table: "test",
        accountable_person: Some(subject.to_owned()),
    }
}

fn shift(cashier: &str) -> BTreeMap<String, AttrValue> {
    let values = RuntimeObject::from([
        ("id".to_owned(), RuntimeValue::from("shift-1")),
        ("cashier_id".to_owned(), RuntimeValue::from(cashier)),
        ("expected".to_owned(), RuntimeValue::from("12345")),
    ]);
    row_attributes(&values)
}

fn decide(reads: &DeclaredReads, who: &Caller, capability: &str, stage: ReadStage<'_>) -> bool {
    let id = match stage {
        ReadStage::Collection => TILL,
        ReadStage::Row(_) => "shift-1",
    };
    reads.permits(who, Some(&key()), (TILL, id, &key()), capability, stage)
}

#[test]
fn row_values_carry_scalars_and_the_row_marker() {
    let values = RuntimeObject::from([
        ("name".to_owned(), RuntimeValue::from("till")),
        ("open".to_owned(), RuntimeValue::Bool(true)),
        ("nested".to_owned(), RuntimeValue::Array(vec![])),
        ("nothing".to_owned(), RuntimeValue::Null),
    ]);
    let attributes = row_attributes(&values);
    assert_eq!(
        attributes.get("name"),
        Some(&AttrValue::String("till".into()))
    );
    assert_eq!(attributes.get("open"), Some(&AttrValue::Bool(true)));
    assert!(!attributes.contains_key("nested"));
    assert!(!attributes.contains_key("nothing"));
    assert_eq!(attributes.get(ROW_MARKER), Some(&AttrValue::Bool(true)));
}

#[test]
fn no_declared_rule_governs_nothing() -> TestResult {
    let reads = compiled(&[till_entity()])?;
    assert!(!reads.governs(TILL));
    let member = caller("member@demo", &["member"]);
    assert!(decide(&reads, &member, VALUES, ReadStage::Collection));
    Ok(())
}

/// The `hr.CashTillShift.expected` case: a member, a viewer, an admin and an
/// owner read nothing of the till; the store manager reads every shift; the
/// cashier discovers only the shift they counted.
#[test]
fn declared_till_rules_decide_collection_row_and_every_row() -> TestResult {
    let reads = compiled(&[
        till_entity(),
        policy("hr.till.access.policy", &till_rules(), &json!([])),
    ])?;
    assert!(reads.governs(TILL));
    let manager = caller("manager@demo", &["member", "store_manager"]);
    let cashier = caller("cashier@demo", &["member", "cashier"]);
    let own = shift("cashier@demo");
    let other = shift("someone-else@demo");
    let empty = BTreeMap::new();
    for capability in [POPULATION, VALUES] {
        assert!(decide(&reads, &manager, capability, ReadStage::Collection));
        assert!(decide(&reads, &manager, capability, ReadStage::Row(&other)));
        assert!(decide(&reads, &manager, capability, ReadStage::Row(&empty)));
        assert!(decide(&reads, &cashier, capability, ReadStage::Collection));
        assert!(decide(&reads, &cashier, capability, ReadStage::Row(&own)));
        assert!(!decide(
            &reads,
            &cashier,
            capability,
            ReadStage::Row(&other)
        ));
        // Every row at once needs no row condition: a cashier holds none.
        assert!(!decide(
            &reads,
            &cashier,
            capability,
            ReadStage::Row(&empty)
        ));
        for roles in [&["member"][..], &["viewer"], &["admin"], &["owner"]] {
            let standard = caller("cashier@demo", roles);
            assert!(!decide(
                &reads,
                &standard,
                capability,
                ReadStage::Collection
            ));
            assert!(!decide(&reads, &standard, capability, ReadStage::Row(&own)));
        }
    }
    // Another organization's request is never the rules' to grant.
    let foreign = ScopeKey {
        org: "org_b".into(),
        ..key()
    };
    assert!(!reads.permits(
        &manager,
        Some(&foreign),
        (TILL, TILL, &key()),
        VALUES,
        ReadStage::Collection
    ));
    assert!(!reads.permits(
        &manager,
        None,
        (TILL, TILL, &key()),
        VALUES,
        ReadStage::Collection
    ));
    Ok(())
}

/// A relation predicate compiles as the PDP lowers it; these hosts carry no
/// link values, so it never holds for a row, while the collection gate leaves
/// it to the row.
#[test]
fn relation_predicates_compile_and_hold_for_no_row() -> TestResult {
    let rules = json!([read_rule(
        "acted",
        &json!([
            { "role": { "anyOf": ["member"] } },
            { "rel": { "from": "resource", "role": "acted_by" } }
        ])
    )]);
    let reads = compiled(&[
        till_entity(),
        policy("hr.till.rel.policy", &rules, &json!([])),
    ])?;
    let member = caller("member@demo", &["member"]);
    assert!(decide(&reads, &member, VALUES, ReadStage::Collection));
    assert!(!decide(
        &reads,
        &member,
        VALUES,
        ReadStage::Row(&shift("member@demo"))
    ));
    let viewer = caller("viewer@demo", &["viewer"]);
    assert!(!decide(&reads, &viewer, VALUES, ReadStage::Collection));
    Ok(())
}

/// Generic entitlement rules expand over every business type, `norn.read`
/// included, as the PDP lowers them; with no entitlement snapshot they hold
/// for nobody.
#[test]
fn generic_entitlement_rules_govern_every_business_type_and_deny() -> TestResult {
    let generic = json!([{
        "ruleId": "entitlement.owner_only",
        "target": { "kind": "allAdmittedObjectTypes" },
        "actions": { "kind": "allAdmittedActions" },
        "scope": { "dimensions": ["org"] },
        "allOf": [{ "entitlement": { "kind": "ownerOnly" } }]
    }]);
    let reads = compiled(&[
        till_entity(),
        policy("hr.entitlements.policy", &json!([]), &generic),
    ])?;
    assert!(reads.governs(TILL));
    for roles in [&["owner"][..], &["admin"], &["member"], &["viewer"]] {
        let who = caller("someone@demo", roles);
        assert!(!decide(&reads, &who, VALUES, ReadStage::Collection));
        assert!(!decide(
            &reads,
            &who,
            VALUES,
            ReadStage::Row(&shift("someone@demo"))
        ));
    }
    Ok(())
}

/// A principal attribute the hosts do not verify fails the whole compile,
/// so the host denies every read (fail closed).
#[test]
fn an_unverified_principal_attribute_refuses_the_rules() {
    let rules = json!([read_rule(
        "by_store",
        &json!([{ "resource": { "name": "cashier_id", "op": "eq",
                                "value": { "principalAttribute": "store" } } }])
    )]);
    assert!(
        compiled(&[
            till_entity(),
            policy("hr.till.store.policy", &rules, &json!([]))
        ])
        .is_err()
    );
}

/// A request names its collection only when its id is its type and it
/// carries no row; every other request is decided as a row.
#[test]
fn a_row_request_is_never_decided_as_its_collection() -> TestResult {
    use norn_kernel::authz::{
        AccessRequest, ActorKind, Binding, ResourceInput, UnboundProfile, VerifiedPrincipal,
    };
    let reads = compiled(&[
        till_entity(),
        policy("hr.till.access.policy", &till_rules(), &json!([])),
    ])?;
    let cashier = caller("cashier@demo", &["member", "cashier"]);
    let request = |id: &str, attributes: BTreeMap<String, AttrValue>| {
        AccessRequest::new(
            &VerifiedPrincipal::new(
                "cashier@demo",
                ActorKind::User,
                None,
                vec![],
                BTreeMap::new(),
            ),
            Some(key()),
            VALUES,
            "norn.read",
            ResourceInput {
                object_type: TILL.into(),
                id: id.into(),
                scope: key(),
                attributes,
            },
            BTreeMap::new(),
            Binding::Unbound(UnboundProfile::HostedRead),
        )
    };
    assert!(reads.permits_request(&cashier, &request(TILL, BTreeMap::new())));
    // A row whose id is its type's name is still a row.
    assert!(!reads.permits_request(&cashier, &request(TILL, shift("someone-else@demo"))));
    assert!(reads.permits_request(&cashier, &request(TILL, shift("cashier@demo"))));
    assert!(!reads.permits_request(&cashier, &request("shift-9", BTreeMap::new())));
    assert!(!reads.unconditional(&cashier, &request(TILL, BTreeMap::new())));
    let gate = super::collection_attributes();
    assert!(reads.permits_request(&cashier, &request("hr.till_variance", gate.clone())));
    let mut both = shift("someone-else@demo");
    both.extend(gate);
    assert!(!reads.permits_request(&cashier, &request("shift-9", both)));
    Ok(())
}

#[test]
fn slice_read_rule_permits_action_slice_without_direct_read() -> TestResult {
    let slice_rules = json!([{
        "ruleId": "runner_slice",
        "actions": ["norn.read.slice"],
        "resourceType": TILL,
        "scope": {"dimensions": ["org", "environment"]},
        "allOf": [{"role": {"anyOf": ["runner"]}}]
    }]);
    let reads = compiled(&[
        till_entity(),
        policy("hr.till.slice.policy", &slice_rules, &json!([])),
    ])?;
    let runner = caller("runner@demo", &["runner"]);
    let member = caller("member@demo", &["member"]);
    let row = shift("cashier@demo");
    assert!(reads.governs(TILL));
    assert!(!reads.permits(
        &runner,
        Some(&key()),
        (TILL, "shift-1", &key()),
        VALUES,
        ReadStage::Row(&row)
    ));
    assert!(reads.permits_slice(
        &runner,
        Some(&key()),
        (TILL, "shift-1", &key()),
        VALUES,
        ReadStage::Row(&row)
    ));
    assert!(!reads.permits(
        &member,
        Some(&key()),
        (TILL, "shift-1", &key()),
        VALUES,
        ReadStage::Row(&row)
    ));
    assert!(!reads.permits_slice(
        &member,
        Some(&key()),
        (TILL, "shift-1", &key()),
        VALUES,
        ReadStage::Row(&row)
    ));
    Ok(())
}
