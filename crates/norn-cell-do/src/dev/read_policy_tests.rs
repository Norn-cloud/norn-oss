//! DEV-READ-1: Studio's dev authorizer decides a governed type's
//! reads by the active revision's declared `norn.read` rules for every
//! recognized local actor, never granting them every read.

use std::collections::BTreeMap;
use std::sync::Arc;

use norn_api::authz::{Authorizer, ReadCapability, ReadRequest};
use norn_ir::{RuntimeObject, RuntimeValue};
use norn_kernel::authz::{AccessRequest, AttrValue};
use serde_json::{Value, json};

use super::{LocalDeveloper, NamedPrincipals, dev_actions, install_actions};
use crate::reads::tests::{TILL, policy, till_entity, till_rules};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const DEVELOPER: &str = "dev@example";

fn scope() -> norn_api::scope::CellScope {
    norn_api::scope::CellScope {
        org_id: "org_a".into(),
        environment_id: "prod".into(),
    }
}

fn request(
    who: &str,
    capability: ReadCapability,
    id: &str,
    attributes: BTreeMap<String, AttrValue>,
) -> AccessRequest {
    let mut access = crate::policy::collection_access(&scope(), who, capability, TILL);
    let resource = access.resource_mut();
    id.clone_into(&mut resource.id);
    resource.attributes = attributes;
    access
}

fn shift(cashier: &str) -> BTreeMap<String, AttrValue> {
    crate::reads::row_attributes(&RuntimeObject::from([
        ("id".to_owned(), RuntimeValue::from("shift-1")),
        ("cashier_id".to_owned(), RuntimeValue::from(cashier)),
    ]))
}

fn permits(policy: &LocalDeveloper, capability: ReadCapability, access: &AccessRequest) -> bool {
    policy.read(&ReadRequest { capability, access }).is_ok()
}

fn reads(policy: &LocalDeveloper, who: &str, id: &str, row: &BTreeMap<String, AttrValue>) -> bool {
    [ReadCapability::Population, ReadCapability::Values]
        .into_iter()
        .all(|cap| permits(policy, cap, &request(who, cap, id, row.clone())))
}

fn developer(artifacts: Vec<Value>) -> Result<LocalDeveloper, String> {
    let slot = dev_actions();
    install_actions(&slot, &Value::Array(artifacts).to_string(), &scope())?;
    let named: NamedPrincipals = Arc::new(
        [
            ("cashier@local", &["member", "cashier"][..]),
            ("manager@local", &["member", "store_manager"]),
            ("clerk@local", &["store_manager"]),
            ("watcher@local", &["viewer", "store_manager"]),
        ]
        .into_iter()
        .map(|(who, held)| {
            (
                who.to_owned(),
                held.iter().copied().map(str::to_owned).collect(),
            )
        })
        .collect(),
    );
    Ok(LocalDeveloper::for_actor(DEVELOPER, slot).with_named(named))
}

#[test]
fn local_actors_need_the_grant_table_and_the_declared_policy() -> TestResult {
    use ReadCapability::{Population, Sources, Values};

    let policy = developer(vec![
        till_entity(),
        policy("hr.till.access.policy", &till_rules(), &json!([])),
    ])?;
    let row = shift("x@local");
    for (who, cap, allowed) in [
        ("manager@local", Values, true),
        ("manager@local", Sources, false),
        ("clerk@local", Population, false),
        ("clerk@local", Values, false),
        ("watcher@local", Population, true),
        ("watcher@local", Values, false),
    ] {
        assert_eq!(
            permits(&policy, cap, &request(who, cap, "shift-1", row.clone())),
            allowed,
            "{who} {cap:?}"
        );
    }
    let mismatched = request("manager@local", Population, "shift-1", row);
    assert!(!permits(&policy, Values, &mismatched));
    let scope = BTreeMap::from([
        ("orgId".to_owned(), "org_a".to_owned()),
        ("environmentId".to_owned(), "prod".to_owned()),
    ]);
    let values = RuntimeObject::from([("cashier_id".to_owned(), RuntimeValue::from("x@local"))]);
    for (who, expected) in [
        ("manager@local", true),
        ("clerk@local", false),
        ("watcher@local", false),
    ] {
        assert_eq!(
            policy.action_reads(who, &scope, (TILL, "shift-1"), Some(&values)),
            expected,
            "{who}"
        );
    }
    let none = BTreeMap::new();
    for who in ["manager@local", "cashier@local"] {
        assert!(reads(&policy, who, TILL, &none));
        assert!(reads(&policy, who, "shift-1", &shift(who)));
        assert_eq!(
            reads(&policy, who, "shift-1", &shift("x@local")),
            who == "manager@local"
        );
    }
    let every = request("cashier@local", ReadCapability::Values, TILL, none.clone());
    assert!(!policy.read_unconditional(&ReadRequest {
        capability: ReadCapability::Values,
        access: &every,
    }));
    for who in [DEVELOPER, "dev@example+reviewer", "stranger@local"] {
        assert!(!reads(&policy, who, TILL, &none), "{who}");
        assert!(!reads(&policy, who, "shift-1", &shift(who)), "{who}");
    }
    Ok(())
}

#[test]
fn an_ungoverned_type_stays_readable_and_bad_rules_deny_every_read() -> TestResult {
    let none = BTreeMap::new();
    let ungoverned = developer(vec![till_entity()])?;
    for (who, id, row) in [
        (DEVELOPER, TILL, none.clone()),
        ("cashier@local", "shift-1", shift("x@local")),
    ] {
        assert!(reads(&ungoverned, who, id, &row));
    }
    let unverified = json!([{
        "ruleId": "by_store", "actions": ["norn.read"], "resourceType": TILL,
        "scope": { "dimensions": ["org", "environment"] },
        "allOf": [{ "resource": { "name": "cashier_id", "op": "eq",
                                  "value": { "principalAttribute": "store" } } }]
    }]);
    let broken = developer(vec![
        till_entity(),
        policy("hr.till.store.policy", &unverified, &json!([])),
    ])?;
    for (who, id, row) in [
        (DEVELOPER, TILL, none),
        ("manager@local", "shift-1", shift("x@local")),
    ] {
        assert!(!reads(&broken, who, id, &row));
    }
    Ok(())
}
