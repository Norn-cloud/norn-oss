//! DEV-READ-1: Studio's dev authorizer decides a governed type's
//! reads by the active revision's declared `norn.read` rules for every
//! recognized local actor, never granting them every read.

use std::collections::BTreeMap;
use std::sync::Arc;

use norn_api::authz::{Authorizer, ReadCapability, ReadRequest};
use norn_ir::{RuntimeObject, RuntimeValue};
use norn_kernel::authz::{
    AccessRequest, ActorKind, AttrValue, Binding, ResourceInput, ScopeKey, UnboundProfile,
    VerifiedPrincipal,
};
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

fn key() -> ScopeKey {
    crate::policy::scope_key(&scope())
}

fn request(
    who: &str,
    capability: ReadCapability,
    id: &str,
    attributes: BTreeMap<String, AttrValue>,
) -> AccessRequest {
    AccessRequest::new(
        &VerifiedPrincipal::new(who, ActorKind::User, None, vec![], BTreeMap::new()),
        Some(key()),
        crate::policy::capability_name(capability),
        crate::policy::READ_ACTION,
        ResourceInput {
            object_type: TILL.into(),
            id: id.into(),
            scope: key(),
            attributes,
        },
        BTreeMap::new(),
        Binding::Unbound(UnboundProfile::HostedRead),
    )
}

fn shift(cashier: &str) -> BTreeMap<String, AttrValue> {
    crate::reads::row_attributes(&RuntimeObject::from([
        ("id".to_owned(), RuntimeValue::from("shift-1")),
        ("cashier_id".to_owned(), RuntimeValue::from(cashier)),
    ]))
}

fn reads(policy: &LocalDeveloper, who: &str, id: &str, row: &BTreeMap<String, AttrValue>) -> bool {
    [ReadCapability::Population, ReadCapability::Values]
        .into_iter()
        .all(|capability| {
            policy
                .read(&ReadRequest {
                    capability,
                    access: &request(who, capability, id, row.clone()),
                })
                .is_ok()
        })
}

fn roles(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| (*name).to_owned()).collect()
}

/// The local actors over the revision `artifacts`: the developer, the
/// reviewer, a named cashier and store manager (each also a `member`), a
/// clerk holding only a pack role and a store-manager `viewer`.
fn developer(artifacts: Vec<Value>) -> Result<LocalDeveloper, String> {
    let slot = dev_actions();
    install_actions(&slot, &Value::Array(artifacts).to_string(), &scope())?;
    let named: NamedPrincipals = Arc::new(BTreeMap::from([
        ("cashier@local".to_owned(), roles(&["member", "cashier"])),
        (
            "manager@local".to_owned(),
            roles(&["member", "store_manager"]),
        ),
        ("clerk@local".to_owned(), roles(&["store_manager"])),
        (
            "watcher@local".to_owned(),
            roles(&["viewer", "store_manager"]),
        ),
    ]));
    Ok(LocalDeveloper::for_actor(DEVELOPER, slot).with_named(named))
}

fn reads_as(
    policy: &LocalDeveloper,
    who: &str,
    capability: ReadCapability,
    row: &BTreeMap<String, AttrValue>,
) -> bool {
    policy
        .read(&ReadRequest {
            capability,
            access: &request(who, capability, "shift-1", row.clone()),
        })
        .is_ok()
}

/// #1: the declared rules never grant a capability the hosted grant
/// table does not give the actor's roles, on reads and on action reads.
#[test]
fn local_actors_need_the_grant_table_capability_too() -> TestResult {
    let policy = developer(vec![
        till_entity(),
        policy("hr.till.access.policy", &till_rules(), &json!([])),
    ])?;
    let row = shift("x@local");
    assert!(reads_as(
        &policy,
        "manager@local",
        ReadCapability::Values,
        &row
    ));
    assert!(!reads_as(
        &policy,
        "manager@local",
        ReadCapability::Sources,
        &row
    ));
    for capability in [ReadCapability::Population, ReadCapability::Values] {
        assert!(!reads_as(&policy, "clerk@local", capability, &row));
    }
    assert!(reads_as(
        &policy,
        "watcher@local",
        ReadCapability::Population,
        &row
    ));
    assert!(!reads_as(
        &policy,
        "watcher@local",
        ReadCapability::Values,
        &row
    ));
    // A request asking another capability than the one decided is refused.
    let mismatched = request("manager@local", ReadCapability::Population, "shift-1", row);
    assert!(
        policy
            .read(&ReadRequest {
                capability: ReadCapability::Values,
                access: &mismatched,
            })
            .is_err()
    );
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
    Ok(())
}

#[test]
fn local_actors_read_a_governed_type_only_as_its_rules_allow() -> TestResult {
    let policy = developer(vec![
        till_entity(),
        policy("hr.till.access.policy", &till_rules(), &json!([])),
    ])?;
    let none = BTreeMap::new();
    // The manager-only till amount: the store manager reads every shift.
    assert!(reads(&policy, "manager@local", TILL, &none));
    assert!(reads(
        &policy,
        "manager@local",
        "shift-1",
        &shift("x@local")
    ));
    // A cashier discovers the collection, and only the shift they counted.
    assert!(reads(&policy, "cashier@local", TILL, &none));
    assert!(reads(
        &policy,
        "cashier@local",
        "shift-1",
        &shift("cashier@local")
    ));
    assert!(!reads(
        &policy,
        "cashier@local",
        "shift-1",
        &shift("x@local")
    ));
    let every = request("cashier@local", ReadCapability::Values, TILL, none.clone());
    assert!(!policy.read_unconditional(&ReadRequest {
        capability: ReadCapability::Values,
        access: &every,
    }));
    // The developer and the reviewer hold the hosted table's roles, none of
    // which the rules name: they read nothing of the till either.
    for who in [DEVELOPER, "dev@example+reviewer"] {
        assert!(!reads(&policy, who, TILL, &none), "{who}");
        assert!(!reads(&policy, who, "shift-1", &shift(who)), "{who}");
    }
    // Anyone else is no local actor.
    assert!(!reads(&policy, "stranger@local", TILL, &none));
    Ok(())
}

#[test]
fn an_ungoverned_type_stays_readable_and_bad_rules_deny_every_read() -> TestResult {
    let none = BTreeMap::new();
    let ungoverned = developer(vec![till_entity()])?;
    assert!(reads(&ungoverned, DEVELOPER, TILL, &none));
    assert!(reads(
        &ungoverned,
        "cashier@local",
        "shift-1",
        &shift("x@local")
    ));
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
    assert!(!reads(&broken, DEVELOPER, TILL, &none));
    assert!(!reads(
        &broken,
        "manager@local",
        "shift-1",
        &shift("x@local")
    ));
    Ok(())
}
