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

fn scope_json() -> Value {
    json!({ "orgId": "org_a", "environmentId": "prod" })
}

/// A synthetic till shift: who counted it and the amount expected.
pub(crate) fn till_entity() -> Value {
    json!({"artifactId":"hr.CashTillShift.entity","dependencies":[],"irVersion":"0.1","kind":"entity","lifecycle":"active","name":"Cash till shift","namespace":"hr","payload":{"entityVersion":"2.0","objectType":{"name":TILL,"identity":[{"name":"primary","properties":["id"]}],"properties":[{"id":"id","type":{"kind":"text"}},{"id":"cashier_id","type":{"kind":"text"}},{"id":"expected","type":{"kind":"integer"}}]}},"provenance":{"source":"authoring_sdk","sourcePath":"src/reads_tests.rs"},"scope":scope_json(),"version":"1.0.0"})
}

/// A policy artifact of `rules` and `generic` rules.
pub(crate) fn policy(id: &str, rules: &Value, generic: &Value) -> Value {
    json!({"artifactId":id,"dependencies":[],"irVersion":"0.1","kind":"policy","lifecycle":"active","name":"till access","namespace":"hr","payload":{"accessVersion":"0.1","policyId":id.trim_end_matches(".policy"),"rules":rules,"genericRules":generic},"provenance":{"source":"authoring_sdk","sourcePath":"src/reads_tests.rs"},"scope":scope_json(),"version":"1.0.0"})
}

/// One `norn.read` rule on the till over `all_of`.
pub(crate) fn read_rule(rule_id: &str, all_of: &Value) -> Value {
    json!({"ruleId":rule_id,"actions":["norn.read"],"resourceType":TILL,"scope":{"dimensions":["org","environment"]},"allOf":all_of})
}

/// The till's declared reads: a store manager reads every shift, a cashier only their own.
pub(crate) fn till_rules() -> Value {
    json!([
        read_rule("manager", &json!([{"role":{"anyOf":["store_manager"]}}])),
        read_rule(
            "own_shift",
            &json!([{"role":{"anyOf":["cashier"]}},{"resource":{"name":"cashier_id","op":"eq","value":{"principalAttribute":"id"}}}])
        )
    ])
}

fn compiled(artifacts: &[Value]) -> Result<DeclaredReads, String> {
    compile_set(&Value::Array(artifacts.to_vec()).to_string())
}

fn caller(subject: &str, roles: &[&str]) -> Caller {
    Caller {
        subject_id: subject.into(),
        roles: roles.iter().map(|r| (*r).into()).collect(),
        actor_kind: "user",
        role_table: "test",
        accountable_person: Some(subject.into()),
        attributes: BTreeMap::new(),
    }
}

fn shift(cashier: &str) -> BTreeMap<String, AttrValue> {
    row_attributes(&RuntimeObject::from([
        ("id".into(), RuntimeValue::from("shift-1")),
        ("cashier_id".into(), RuntimeValue::from(cashier)),
        ("expected".into(), RuntimeValue::from("12345")),
    ]))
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
    crate::storage::run_property(|sample| {
        let values = RuntimeObject::from([
            ("name".to_owned(), RuntimeValue::from(sample)),
            ("open".to_owned(), RuntimeValue::Bool(true)),
            ("nested".to_owned(), RuntimeValue::Array(vec![])),
            ("nothing".to_owned(), RuntimeValue::Null),
        ]);
        assert_eq!(
            row_attributes(&values),
            BTreeMap::from([
                ("name".to_owned(), AttrValue::String(sample.into())),
                ("open".to_owned(), AttrValue::Bool(true)),
                (ROW_MARKER.to_owned(), AttrValue::Bool(true)),
            ])
        );
    });
}

#[test]
fn generic_entitlement_rules_govern_every_business_type_and_deny() {
    crate::storage::run_property(|sample| -> TestResult {
        let generic = json!([{"ruleId":"entitlement.owner_only","target":{"kind":"allAdmittedObjectTypes"},"actions":{"kind":"allAdmittedActions"},"scope":{"dimensions":["org"]},"allOf":[{"entitlement":{"kind":"ownerOnly"}}]}]);
        let reads = compiled(&[
            till_entity(),
            policy("hr.entitlements.policy", &json!([]), &generic),
        ])?;
        assert!(reads.governs(TILL));
        for roles in [&["owner"][..], &["admin"], &["member"], &["viewer"]] {
            let who = caller(sample, roles);
            assert!(!decide(&reads, &who, VALUES, ReadStage::Collection));
            assert!(!decide(
                &reads,
                &who,
                VALUES,
                ReadStage::Row(&shift(sample))
            ));
        }
        Ok(())
    });
}

/// A request names its collection only when its id is its type and it
/// carries no row; every other request is decided as a row.
#[test]
fn a_row_request_is_never_decided_as_its_collection() {
    crate::storage::run_property(|sample| -> TestResult {
        use norn_api::authz::ReadCapability;

        let reads = compiled(&[
            till_entity(),
            policy("hr.till.access.policy", &till_rules(), &json!([])),
        ])?;
        let cashier = caller(sample, &["member", "cashier"]);
        let mut both = shift("someone-else@demo");
        both.extend(super::collection_attributes());
        for (id, attributes, allowed) in [
            (TILL, BTreeMap::new(), true),
            (TILL, shift("someone-else@demo"), false),
            (TILL, shift(sample), true),
            ("shift-9", BTreeMap::new(), false),
            ("hr.till_variance", super::collection_attributes(), true),
            ("shift-9", both, false),
        ] {
            let mut req = crate::actions::collection_access_key(
                &key(),
                &cashier.subject_id,
                ReadCapability::Values,
                TILL,
            );
            req.resource_mut().id = id.to_owned();
            req.resource_mut().attributes = attributes;
            assert!(reads.permits_request(&cashier, &req) == allowed, "{id}");
        }
        Ok(())
    });
}

#[test]
fn custom_principal_attributes_scope_declared_reads() {
    crate::storage::run_property(|sample| -> TestResult {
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
            .insert("branch_code".into(), AttrValue::String(sample.into()));
        let mut multi = caller("user:mgr-r", &["regional_manager"]);
        let codes = [sample, "east"]
            .map(|s| AttrValue::String(s.into()))
            .to_vec();
        multi
            .attributes
            .insert("branch_codes".into(), AttrValue::Set(codes));
        let unclaimed = caller("user:mgr-none", &["branch_manager"]);
        for (label, who, branch, allowed) in [
            ("eq match", &north, sample, true),
            ("eq mismatch", &north, "south", false),
            ("missing claim", &unclaimed, sample, false),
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
    });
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
    use norn_cell::{HostStore, SqliteCell, StoreOptions};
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
        let mut raw_docs: Vec<serde_json::Value> =
            serde_json::from_str(include_str!("../tests/fixtures/read_policy_parity.json"))?;
        let extra: Vec<serde_json::Value> =
            serde_json::from_str(include_str!("../tests/fixtures/wave2_action_governed.json"))?;
        raw_docs.extend(extra);
        let docs = serde_json::to_string(&raw_docs)?;
        let scope: CellScope = serde_json::from_value(scope_json())?;
        let query: ScopeQuery = serde_json::from_value(scope_json())?;
        let artifacts = retained_artifacts(&docs)?;
        let model = serving_model(&artifacts)?;
        let hosted = ReadPolicy::compile(model.object_types(), &scope, &DEMO_GRANTS)?;
        super::super::install(
            &hosted.reads_slot(),
            super::super::CompiledFrom::Nothing,
            Ok(super::super::compile_set(&docs)?),
        );
        let actions =
            crate::actions::ActionPolicy::compile(&model, &artifacts, &scope).map_err(|e| e.0)?;
        *hosted.action_slot().write().map_err(|_p| "poison")? = actions.map(std::sync::Arc::new);
        let raw: Vec<Box<RawValue>> = serde_json::from_str(&docs)?;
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
        let store = HostStore::open(&path, model, StoreOptions::default())?;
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
        for role in [
            "store_manager",
            "cashier",
            "range_only",
            "delegate",
            "runner",
            "tenant_reader",
            "member",
        ] {
            let full_ok = matches!(role, "store_manager" | "runner");
            let keyed_ok = full_ok || role == "cashier";
            let gate = matches!(
                role,
                "store_manager" | "cashier" | "range_only" | "delegate"
            );
            let visible = [gate && keyed_ok, gate && full_ok];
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
                crate::storage::assert_oracle!(
                    (role, id),
                    (direct(CHILD, Some((id, values))), point(&who, id)),
                    (remote, embedded),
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
            for (action, allow) in [(&keyed, keyed_ok), (&count, full_ok)] {
                let (type_ok, row_ok) =
                    check_action_reads(&hosted, action, &scope_map, &base, &target, &own);
                assert_eq!(
                    (type_ok && row_ok, call(&who, role, action)),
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
            writer.owner().read().clock_floor()?,
        ));
        writer.commit(remove)?;
        assert!(!point(&delegate, "own"));
        assert!(point(&actor("store_manager"), "own"));
        let (auto_ref, auto) = (
            action("hr.shift.auto_ref.action")?,
            action("hr.shift.auto.action")?,
        );
        assert!(
            hosted.supports_action_reference_lineage(&auto_ref)
                && !hosted.supports_action_reference_lineage(&keyed)
        );
        for (label, roles, with_attr, allowed) in [
            ("ops-with-attr", &["member", "ops"][..], true, true),
            ("ops-missing-attr", &["member", "ops"][..], false, false),
            ("wrong-role", &["member", "cashier"][..], true, false),
        ] {
            let mut who = caller(SUBJECT, roles);
            if with_attr {
                who.attributes.insert(
                    "allowed_cashier".into(),
                    norn_kernel::authz::AttrValue::String(SUBJECT.into()),
                );
            }
            hosted.caller().record(Some(who));
            assert_eq!(
                check_action_reads(&hosted, &auto, &scope_map, &base, &target, &own),
                (allowed, allowed),
                "{label}"
            );
        }
        Ok(())
    }

    fn check_action_reads(
        hosted: &ReadPolicy,
        action: &ActionRoot,
        scope: &std::collections::BTreeMap<String, String>,
        base: &norn_ir::ObjectTypeName,
        target: &FactKey,
        vals: &RuntimeObject,
    ) -> (bool, bool) {
        let gate = ActionReadTypeAuthzRequest {
            action,
            scope,
            actor: SUBJECT,
            input: vals,
            object_type: base,
        };
        let row = ActionReadAuthzRequest {
            action,
            scope,
            actor: SUBJECT,
            input: vals,
            declared_type: base,
            target,
            target_values: Some(vals),
        };
        (
            hosted.action_read_type(&gate).is_ok(),
            gate.is_multi_row() || hosted.action_read(&row).is_ok(),
        )
    }
}
