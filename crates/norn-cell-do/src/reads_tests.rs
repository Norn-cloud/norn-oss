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
        "payload": { "entityVersion": "2.0", "objectType": {
            "name": TILL, "identity": [{ "name": "primary", "properties": ["id"] }],
            "properties": [
                { "id": "id", "type": { "kind": "text" } },
                { "id": "cashier_id", "type": { "kind": "text" } },
                { "id": "expected", "type": { "kind": "integer" } }
            ]
        }},
        "provenance": provenance(), "scope": scope_json(), "version": "1.0.0"
    })
}

/// A policy artifact of `rules` and `generic` rules.
pub(crate) fn policy(id: &str, rules: &Value, generic: &Value) -> Value {
    json!({
        "artifactId": id, "dependencies": [], "irVersion": "0.1", "kind": "policy",
        "lifecycle": "active", "name": "till access", "namespace": "hr",
        "payload": { "accessVersion": "0.1", "policyId": id.trim_end_matches(".policy"), "rules": rules, "genericRules": generic },
        "provenance": provenance(), "scope": scope_json(), "version": "1.0.0"
    })
}

/// One `norn.read` rule on the till over `all_of`.
pub(crate) fn read_rule(rule_id: &str, all_of: &Value) -> Value {
    json!({ "ruleId": rule_id, "actions": ["norn.read"], "resourceType": TILL, "scope": { "dimensions": ["org", "environment"] }, "allOf": all_of })
}

/// The till's declared reads: a store manager reads every shift, a cashier only their own.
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
                { "resource": { "name": "cashier_id", "op": "eq", "value": { "principalAttribute": "id" } } }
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
        attributes: std::collections::BTreeMap::new(),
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
    assert_eq!(
        row_attributes(&values),
        BTreeMap::from([
            ("name".to_owned(), AttrValue::String("till".into())),
            ("open".to_owned(), AttrValue::Bool(true)),
            (ROW_MARKER.to_owned(), AttrValue::Bool(true)),
        ])
    );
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

/// A request names its collection only when its id is its type and it
/// carries no row; every other request is decided as a row.
#[test]
fn a_row_request_is_never_decided_as_its_collection() -> TestResult {
    use norn_api::authz::ReadCapability;

    let reads = compiled(&[
        till_entity(),
        policy("hr.till.access.policy", &till_rules(), &json!([])),
    ])?;
    let cashier = caller("cashier@demo", &["member", "cashier"]);
    let mut both = shift("someone-else@demo");
    both.extend(super::collection_attributes());
    for (id, attributes, allowed) in [
        (TILL, BTreeMap::new(), true),
        (TILL, shift("someone-else@demo"), false),
        (TILL, shift("cashier@demo"), true),
        ("shift-9", BTreeMap::new(), false),
        ("hr.till_variance", super::collection_attributes(), true),
        ("shift-9", both, false),
    ] {
        let mut request = crate::actions::collection_access_key(
            &key(),
            &cashier.subject_id,
            ReadCapability::Values,
            TILL,
        );
        request.resource_mut().id = id.to_owned();
        request.resource_mut().attributes = attributes;
        assert!(reads.permits_request(&cashier, &request) == allowed, "{id}");
    }
    Ok(())
}

#[test]
fn custom_principal_attributes_scope_declared_reads() -> TestResult {
    let mut entity = till_entity();
    entity["payload"]["objectType"]["properties"]
        .as_array_mut()
        .ok_or("props")?
        .push(json!({"id":"branch_code","type":{"kind":"text"}}));
    let rules = json!([
        read_rule(
            "branch_mgr",
            &json!([{"role":{"anyOf":["branch_manager"]}},{"resource":{"name":"branch_code","op":"eq","value":{"principalAttribute":"branch_code"}}}])
        ),
        read_rule(
            "region_mgr",
            &json!([{"role":{"anyOf":["regional_manager"]}},{"resource":{"name":"branch_code","op":"in","value":{"principalAttribute":"branch_codes"}}}])
        )
    ]);
    let reads = compiled(&[entity, policy("hr.till.branch.policy", &rules, &json!([]))])?;
    let mut north = caller("user:mgr-n", &["branch_manager"]);
    north
        .attributes
        .insert("branch_code".into(), AttrValue::String("north".into()));
    let mut multi = caller("user:mgr-r", &["regional_manager"]);
    multi.attributes.insert(
        "branch_codes".into(),
        AttrValue::Set(vec![
            AttrValue::String("north".into()),
            AttrValue::String("east".into()),
        ]),
    );
    let unclaimed = caller("user:mgr-none", &["branch_manager"]);
    for (label, who, branch, allowed) in [
        ("eq match", &north, "north", true),
        ("eq mismatch", &north, "south", false),
        ("missing claim", &unclaimed, "north", false),
        ("in match", &multi, "east", true),
        ("in mismatch", &multi, "west", false),
    ] {
        let row = row_attributes(&RuntimeObject::from([
            ("id".into(), RuntimeValue::from("s1")),
            ("branch_code".into(), RuntimeValue::from(branch)),
        ]));
        assert_eq!(
            reads.permits(
                who,
                Some(&key()),
                (TILL, "s1", &key()),
                VALUES,
                ReadStage::Row(&row)
            ),
            allowed,
            "{label}"
        );
    }
    Ok(())
}

#[cfg(not(target_arch = "wasm32"))]
mod parity {
    use super::{TILL, TestResult, caller, row_attributes, scope_json};
    use crate::policy::{DEMO_GRANTS, ReadPolicy, collection_access};
    use norn_api::{
        actions::ActionQuery,
        authz::{Authorizer as _, ReadCapability, ReadRequest},
        kernel_set::{retained_artifacts, serving_model},
        local_cell::{DEFAULT_LOCAL_CLOCK_MS, LocalActor, LocalCell, LocalCellPacks},
        object_query::ObjectQueryParams,
        scope::{CellScope, ScopeQuery},
    };
    use norn_cell::{CellStore, SqliteCell, StoreOptions};
    use norn_ir::ActionRoot;
    use norn_ir::{RuntimeObject, RuntimeValue};
    use norn_kernel::{
        ActionReadAuthzRequest, ActionReadTypeAuthzRequest, CellCommit, CellHost as _, FactEvent,
        FactKey, FactMutation, FactVersion, FactWrite, LinkKey, LinkMutation, LinkWrite,
    };
    use serde_json::json;
    use serde_json::value::RawValue;

    const CHILD: &str = "hr.SpecialShift";
    const SUBJECT: &str = "reader";

    fn values(id: &str, cashier: &str) -> RuntimeObject {
        RuntimeObject::from([
            ("id".to_owned(), RuntimeValue::from(id)),
            ("cashier_id".to_owned(), RuntimeValue::from(cashier)),
            ("expected".to_owned(), RuntimeValue::from(5)),
        ])
    }

    #[test]
    fn local_and_hosted_read_policy_matrix() -> TestResult {
        let docs = include_str!("../tests/fixtures/read_policy_parity.json");
        let scope: CellScope = serde_json::from_value(scope_json())?;
        let query: ScopeQuery = serde_json::from_value(scope_json())?;
        let artifacts = retained_artifacts(docs)?;
        let model = serving_model(&artifacts)?;
        let hosted = ReadPolicy::compile(model.object_types(), &scope, &DEMO_GRANTS)?;
        let reads = super::super::compile_set(docs)?;
        super::super::install(
            &hosted.reads_slot(),
            super::super::CompiledFrom::Nothing,
            Ok(reads),
        );
        let raw: Vec<Box<RawValue>> = serde_json::from_str(docs)?;
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("parity.sqlite");
        let local = LocalCell::open_file(
            &path,
            scope.clone(),
            DEFAULT_LOCAL_CLOCK_MS,
            &LocalCellPacks {
                base_artifacts: &[],
                app_artifacts: &raw,
            },
        )
        .map_err(|e| e.explanation)?;
        let store = CellStore::open(&path, model, StoreOptions::default())?;
        let mut writer = SqliteCell::<FactEvent, RuntimeObject, RuntimeObject, _>::new(
            store,
            scope.key(),
            |_| RuntimeObject::new(),
        )?;
        let own = values("own", SUBJECT);
        let other = values("other", "other");
        let rows = [("own", &own), ("other", &other)];
        let link = LinkKey::new(
            FactKey::new(CHILD, "own"),
            "delegated_to",
            FactKey::new(CHILD, "other"),
        );
        let mut seed = CellCommit::empty();
        seed.writes
            .extend(rows.iter().map(|(id, values)| FactWrite {
                key: FactKey::new(CHILD, *id),
                expected: FactVersion::ABSENT,
                mutation: FactMutation::Put {
                    values: (*values).clone(),
                },
            }));
        seed.links.push(LinkWrite {
            key: link.clone(),
            expected: FactVersion::ABSENT,
            mutation: LinkMutation::Add {
                values: RuntimeObject::new(),
            },
        });
        writer.commit(seed)?;
        let represented = serde_json::from_value(json!({"objectType":CHILD,"key":"other"}))?;
        let actor =
            |role: &str| LocalActor::new(SUBJECT, vec!["member".to_owned(), role.to_owned()]);
        let point =
            |actor: &LocalActor, id: &str| local.get_object(&query, Some(actor), TILL, id).is_ok();
        let delegate = actor("delegate").representing(represented);

        let action = |id: &str| -> Result<ActionRoot, Box<dyn std::error::Error>> {
            let artifact = artifacts
                .iter()
                .find(|artifact| artifact.artifact_id.as_str() == id)
                .ok_or("missing action")?;
            Ok(serde_json::from_value(serde_json::to_value(
                artifact.payload.to_json_value(),
            )?)?)
        };
        let keyed = action("hr.shift.keyed.action")?;
        let count = action("hr.shift.count.action")?;
        let scope_map = serde_json::from_value(scope_json())?;
        let call_query: ActionQuery = serde_json::from_value(scope_json())?;
        let target = FactKey::new(CHILD, "own");
        let base = norn_ir::ObjectTypeName(TILL.to_owned());
        let call = |who: &LocalActor, role: &str, action: &ActionRoot| {
            local
                .call_action(
                    &call_query,
                    Some(who),
                    &action.action_id,
                    &json!({"input":own,"idempotencyKey":format!("{}:{role}", action.action_id)})
                        .to_string(),
                )
                .is_ok()
        };
        for (role, gate, visible, keyed_ok, full_ok) in [
            ("store_manager", true, [true, true], true, true),
            ("cashier", true, [true, false], true, false),
            ("range_only", true, [false, false], false, false),
            ("delegate", true, [false, false], false, false),
            ("runner", false, [false, false], true, true),
            ("tenant_reader", false, [false, false], false, false),
            ("member", false, [false, false], false, false),
        ] {
            let who = if role == "delegate" {
                delegate.clone()
            } else {
                actor(role)
            };
            hosted
                .caller()
                .record(Some(caller(SUBJECT, &["member", role])));
            let direct = |object_type, row: Option<(&str, &RuntimeObject)>| {
                let cap = ReadCapability::Values;
                let mut access = collection_access(&scope, SUBJECT, cap, object_type);
                if let Some((id, values)) = row {
                    id.clone_into(&mut access.resource_mut().id);
                    access.resource_mut().attributes = row_attributes(values);
                }
                hosted
                    .read(&ReadRequest {
                        capability: cap,
                        access: &access,
                    })
                    .is_ok()
            };
            assert_eq!(direct(TILL, None), gate, "{role} collection gate");
            let local_visible = if role == "delegate" {
                [true, false]
            } else {
                visible
            };
            for ((id, values), (remote, embedded)) in
                rows.iter().zip(visible.into_iter().zip(local_visible))
            {
                assert_eq!(
                    (direct(CHILD, Some((id, values))), point(&who, id)),
                    (remote, embedded),
                    "{role} point {id}"
                );
            }
            let page = local
                .query_objects(&query, Some(&who), TILL, &ObjectQueryParams::default())
                .ok()
                .map(serde_json::to_value)
                .transpose()?;
            let count_visible = page
                .as_ref()
                .and_then(|page| page["records"].as_array())
                .map(Vec::len);
            assert_eq!(
                count_visible,
                gate.then(|| local_visible.into_iter().filter(|v| *v).count()),
                "{role} local collection"
            );
            let type_gate = ActionReadTypeAuthzRequest {
                action: &keyed,
                scope: &scope_map,
                actor: SUBJECT,
                input: &own,
                object_type: &base,
            };
            let row = ActionReadAuthzRequest {
                action: &keyed,
                scope: &scope_map,
                actor: SUBJECT,
                input: &own,
                declared_type: &base,
                target: &target,
                target_values: Some(&own),
            };
            for (action, allow) in [(&keyed, keyed_ok), (&count, full_ok)] {
                let gate = ActionReadTypeAuthzRequest {
                    action,
                    ..type_gate
                };
                let hosted_ok = hosted.action_read_type(&gate).is_ok()
                    && (gate.is_multi_row() || hosted.action_read(&row).is_ok());
                assert_eq!(
                    (hosted_ok, call(&who, role, action)),
                    (allow, allow),
                    "{role} {}",
                    action.action_id
                );
            }
        }

        let mut remove = CellCommit::empty();
        remove.links.push(LinkWrite {
            expected: writer.load_link(&link)?.version,
            key: link,
            mutation: LinkMutation::Remove,
        });
        writer.advance_to(norn_kernel::LogicalTime::from_millis(
            writer.store().read().clock_floor()?,
        ));
        writer.commit(remove)?;
        assert!(!point(&delegate, "own"));
        assert!(point(&actor("store_manager"), "own"));
        Ok(())
    }
}
