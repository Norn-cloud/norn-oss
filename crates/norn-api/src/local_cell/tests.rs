//! Unit tests for `LocalCell` actor scoping, fail-closed `AccessIR` policy
//! evaluation, definitions/policy epoch atomicity, and base/app layer isolation.
use super::access_eval::PolicySnapshot;
use super::policy::{LocalPolicy, with_actor};
use super::{DEFAULT_LOCAL_CLOCK_MS, LocalActor, LocalCell, LocalCellPacks};
use crate::actions::{ActionAnswer, ActionCallOutcome, ActionQuery};
use crate::authz::{AccessRequest, Authorizer as _, Operation};
use crate::clock::Clock as _;
use crate::refusal::Refusal;
use crate::scope::{ScopeQuery, demo_scope};
use norn_ir::access::{
    AccessCondition, AccessIr, AccessLiteral, AccessRule, AccessScope, PolicyRoot,
    ResourceCompareOp, ResourceCondition, ResourceOperand, RoleCondition, ScopeDimension,
};
use norn_ir::{ObjectTypeName, RuntimeObject, RuntimeValue};
use norn_kernel::{ActionAuthzRequest, ActionDenial, CellHost as _, FactKey};
use serde_json::value::RawValue;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::path::Path;
use std::sync::{Arc, RwLock};
#[cfg(feature = "scenario-harness")]
#[path = "evidence_tests.rs"]
mod evidence_tests;
type TestResult<T = ()> = Result<T, Box<dyn Error>>;
fn rerr(r: Refusal) -> String {
    let detail = format!("{r:?}");
    let Refusal { code, message, .. } = r;
    format!("{code}: {message} {detail}")
}
fn actor(id: &str, roles: &[&str]) -> LocalActor {
    LocalActor::new(id, roles.iter().map(|&r| r.into()).collect())
}
type ActionResult = Result<ActionAnswer, Refusal>;
fn call_in(c: &LocalCell, a: &LocalActor, act: &str, k: &str, inp: Value) -> ActionResult {
    let mut body = json!({"idempotencyKey": k});
    body["input"] = inp;
    c.call_action(&action_query(None), Some(a), act, &body.to_string())
}
fn installed(cell: &LocalCell) -> Result<u64, String> {
    cell.active_definitions_version()
        .map_err(rerr)?
        .ok_or_else(|| "missing revision".into())
}
fn demo_scope_map() -> BTreeMap<String, String> {
    [("orgId", "org_demo"), ("environmentId", "dev")]
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .into()
}
fn raw_artifact(value: &Value) -> TestResult<Box<RawValue>> {
    Ok(RawValue::from_string(value.to_string())?)
}
fn demo_artifact(id: &str, kind: &str, name: &str, pl: &Value) -> Value {
    json!({"artifactId":id,"kind":kind,"name":name,"payload":pl,"namespace":"demo","dependencies":[],"irVersion":"0.1","lifecycle":"draft","version":"0.1.0","scope":{"orgId":"org_demo","environmentId":"dev"},"provenance":{"source":"authoring_sdk","sourcePath":"demo.ts"}})
}
fn sample_entity_json() -> Value {
    let pl = json!({"entityVersion":"2.0","objectType":{"name":"demo.Item","identity":[{"name":"primary","properties":["item_id"]}],"properties":[{"id":"item_id","type":{"kind":"text"}},{"id":"tier","type":{"kind":"text"}},{"id":"priority","type":{"kind":"integer"}}]}});
    demo_artifact("demo.Item.entity", "entity", "Item", &pl)
}
fn sample_action_json(access_artifact_id: Option<&str>) -> Value {
    let mut payload = json!({"actionId":"demo.item.upsert","title":"Upsert item","idempotent":true,"ledgered":true,"scopeRequired":["orgId","environmentId"],"effectProgram":{"entityArtifactId":"demo.Item.entity","entityArtifactVersion":"0.1.0","kind":"upsert_input_object","objectIdField":"item_id","objectKind":"demo.Item"},"inputSchema":{"additionalProperties":false,"type":"object","properties":{"item_id":{"type":"string"},"tier":{"type":"string"},"priority":{"type":"integer"}},"required":["item_id","tier","priority"]},"outputSchema":{"additionalProperties":false,"type":"object","properties":{"item_id":{"type":"string"}},"required":["item_id"]},"writes":[{"change":"created","entityKind":"demo.Item"},{"change":"modified","entityKind":"demo.Item"}]});
    if let Some(id) = access_artifact_id {
        payload["access"] = json!({"artifactId":id,"version":"0.1.0"});
    }
    demo_artifact("demo.item.upsert.action", "action", "Upsert item", &payload)
}
fn policy_artifact_json(policy: &AccessIr) -> TestResult<Value> {
    let v = serde_json::to_value(PolicyRoot::Access(policy.clone()))?;
    let id = "demo.item.access.policy";
    Ok(demo_artifact(id, "policy", "Item access", &v))
}
fn item_policy(rules: Vec<AccessRule>) -> TestResult<Value> {
    policy_artifact_json(&AccessIr::with_rules("demo.item.access", rules))
}
fn build_policy_from_rule(rule: AccessRule) -> TestResult<(LocalPolicy, norn_ir::ActionRoot)> {
    let act = sample_action_json(Some("demo.item.access.policy"));
    let pol = item_policy(vec![rule])?;
    let canon = serde_json::to_string(&json!([sample_entity_json(), act, pol]))?;
    let snap = PolicySnapshot::from_canonical_set(&canon).map_err(rerr)?;
    let (scope, policies) = (demo_scope(), Arc::new(RwLock::new(Arc::new(snap))));
    let action = serde_json::from_value(act["payload"].clone())?;
    Ok((LocalPolicy { scope, policies }, action))
}
fn base_rule(all_of: Vec<AccessCondition>) -> AccessRule {
    let scope = AccessScope {
        dimensions: vec![ScopeDimension::Org, ScopeDimension::Environment],
    };
    AccessRule {
        rule_id: "r1".into(),
        actions: vec!["demo.item.upsert".into()],
        resource_type: ObjectTypeName("demo.Item".into()),
        scope,
        all_of,
    }
}
proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(6))]
    #[test]
    fn independently_open_handles_refresh_newly_governed_action(generated in "law_[a-z]{4,10}") {
        let check = || -> TestResult {
            let dir = tempfile::tempdir()?;
            let path = dir.path().join("shared.sqlite");
            let e0 = raw_artifact(&sample_entity_json())?;
            let app = [e0, raw_artifact(&sample_action_json(None))?];
            let first = open_scoped_file(&path, &app)?;
            let second = open_scoped_file(&path, &[])?;
            let (mem, adm) = (actor("member", &["member"]), actor("admin", &["admin"]));
            let inv = |a: &LocalActor, op: &str, k: &str| {
                let input = json!({"item_id":k,"tier":"gold","priority":5});
                call_in(&second, a, op, k, input)
            };
            let (orig, repl) = ("demo.item.upsert", "demo.item.replace");
            let tree = |a: &LocalActor| -> Result<crate::nornfs::Tree, String> {
                let sq = scope_query();
                let g = second.nornfs_grants(&sq, Some(a)).map_err(rerr)?;
                let catalog = crate::nornfs::Catalog::of("org_demo", a.roles.clone(), g);
                crate::nornfs::project(&catalog).map_err(rerr)
            };
            let before = tree(&mem)?;
            inv(&mem, orig, generated.as_str()).map_err(rerr)?;
            let mut act = sample_action_json(Some("demo.item.access.policy"));
            *act.pointer_mut("/payload/actionId").ok_or("action id")? = json!(repl);
            let read_rule = read_rule("r_read", &["admin"], None);
            let mut rule = base_rule(read_rule.all_of.clone());
            rule.actions = vec![repl.into()];
            let pol = item_policy(vec![rule, read_rule])?;
            let ver = installed(&first)?;
            let body = json!({"artifacts": [act, pol], "expectedVersion": ver}).to_string();
            super::AFTER_ACTION_AUTHORITY.with(|slot| {
                    *slot.borrow_mut() = Some(Box::new(move |_| {
                                let own = LocalActor::owner("owner");
                                let res = first.apply_definitions(&scope_query(), Some(&own), &body);
                                assert!(res.is_ok(), "{:?}", res.err().map(rerr));
                    }));
            });
            for (action, key, code) in [(orig, "raced", "defs.stale"), (repl, "after", "authz.denied")] {
                assert_eq!(inv(&mem, action, key).err().ok_or("refusal")?.code, code);
            }
            let ActionAnswer::Receipt(rc) = inv(&adm, repl, "after").map_err(rerr)? else {
                return Err("an ungated call commits".into());
            };
            assert_eq!(rc.outcome, ActionCallOutcome::Committed);
            let (admin, member) = (tree(&adm)?, tree(&mem)?);
            assert!(admin.files.contains_key("actions/demo/item.replace.ts"));
            assert!(member.files.values().all(|text| !text.contains(repl)));
            assert_ne!(before.files["manifest.json"], member.files["manifest.json"]);
            Ok(())
        };
        check().expect("boundary law");
    }
}
proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(6))]
    #[test]
    fn local_cell_rejects_duplicate_base_ids_and_app_reserved_spoofing(generated in "core[.]spoof[a-z]{4}[.]entity") {
        let check = || -> TestResult {
            let mut reserved = sample_entity_json();
            (reserved["artifactId"], reserved["namespace"]) = (json!(generated.as_str()), json!("core"));
            (reserved["scope"], reserved["lifecycle"]) = (json!({}), json!("active"));
            reserved["payload"]["objectType"]["name"] = json!("core.Spoof");
            let raw = raw_artifact(&reserved)?;
            let dups = [raw.clone(), raw];
            for (base_artifacts, app_artifacts) in [(&dups[..], &[][..]), (&[][..], &dups[..1])] {
                let packs = LocalCellPacks { base_artifacts, app_artifacts };
                assert!(LocalCell::open_in_memory(demo_scope(), DEFAULT_LOCAL_CLOCK_MS, &packs).is_err());
            }
            Ok(())
        };
        check().expect("boundary law");
    }
}
proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(6))]
    #[test]
    fn normal_api_declared_till_reads_allow_manager_and_refuse_standard_roles(generated in "law_[a-z]{4,10}") {
        let check = || -> TestResult {
            let raw = serde_json::to_string(&role_read_documents("store_manager")?)?;
            let docs = raw.replace("demo.Item", "hr.CashTillShift").replace("priority", "expected");
            let cell = open_cell(&serde_json::from_str::<Vec<_>>(&docs)?)?;
            let (sq, mem) = (scope_query(), actor("cashier", &["member", "cashier"]));
            let inp = json!({"item_id":generated.as_str(),"tier":"gold","expected":12345});
            call_in(&cell, &mem, "demo.item.upsert", generated.as_str(), inp).map_err(rerr)?;
            let mgr = actor("manager", &["store_manager"]);
            let qp = crate::object_query::ObjectQueryParams::default();
            let pt = |s: &ScopeQuery, a: &LocalActor| cell.get_object(s, Some(a), "hr.CashTillShift", generated.as_str());
            let ls = |a: &LocalActor| cell.query_objects(&sq, Some(a), "hr.CashTillShift", &qp);
            assert!(serde_json::to_string(&pt(&sq, &mgr).map_err(rerr)?)?.contains("expected"));
            assert!(serde_json::to_string(&ls(&mgr).map_err(rerr)?)?.contains("expected"));
            for role in ["viewer", "member", "cashier", "admin", "owner"] {
                let who = actor("cashier", &[role]);
                for refusal in [pt(&sq, &who).err(), ls(&who).err()] {
                    let pl = rerr(refusal.ok_or("declared read policy must refuse")?);
                    for secret in ["expected", "12345", "gold", generated.as_str()] {
                        assert!(!pl.contains(secret), "{role} saw {secret}");
                    }
                }
            }
            let mut other = sq;
            other.org_id = Some("other".into());
            assert!(pt(&other, &mgr).is_err());
            Ok(())
        };
        check().expect("boundary law");
    }
}
/// A seed upsert, an inspect action reading `demo.Item` by key slice or by
/// aggregate, and a read policy: managers read only `priority == 5` rows,
/// auditors read every row.
fn inspect_documents(aggregate: bool) -> TestResult<Vec<Value>> {
    let (mut e, seed) = item_with_field("source_id", "text", "string")?;
    let priority = &mut e["payload"]["objectType"]["properties"][2];
    assert_eq!(priority["id"], "priority");
    priority["type"] = json!({"kind":"integer", "additivity":{"kind":"additive"}});
    let mut ins = seed.clone();
    (ins["artifactId"], ins["payload"]["actionId"]) = (
        json!("demo.item.inspect.action"),
        json!("demo.item.inspect"),
    );
    ins["payload"]["sliceReadPolicy"] = json!("explicit_grant");
    if aggregate {
        ins["payload"]["aggregates"] = json!([{"name":"rows","objectType":"demo.Item","filter":{"tier":"tier"},"aggregate":{"kind":"count"},"maxItems":10},{"name":"total","objectType":"demo.Item","filter":{"tier":"tier"},"aggregate":{"kind":"sum","property":"priority"},"maxItems":10}]);
        ins["payload"]["preconditions"] = json!([{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"int","lo":0,"hi":10},"op":{"kind":"read","path":{"alias":"aggregates","property":"rows"}}},{"id":1,"ty":{"kind":"int","lo":1,"hi":1},"op":{"kind":"const","value":{"kind":"int","value":1}}},{"id":2,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"eq","lhs":0,"rhs":1}},{"id":3,"ty":{"kind":"int","lo":-1_000_000,"hi":1_000_000},"op":{"kind":"read","path":{"alias":"aggregates","property":"total"}}},{"id":4,"ty":{"kind":"int","lo":5,"hi":5},"op":{"kind":"const","value":{"kind":"int","value":5}}},{"id":5,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"eq","lhs":3,"rhs":4}},{"id":6,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"and","lhs":2,"rhs":5}}],"result":6}}]);
    } else {
        ins["payload"]["slice"] = json!([{"name":"source","objectType":"demo.Item","key":{"property":{"from":"input","property":"source_id"}}}]);
        ins["payload"]["preconditions"] = json!([{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"int","lo":-1_000_000,"hi":1_000_000},"op":{"kind":"read","path":{"alias":"slice","hops":["source"],"property":"priority"}}},{"id":1,"ty":{"kind":"int","lo":5,"hi":5},"op":{"kind":"const","value":{"kind":"int","value":5}}},{"id":2,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"eq","lhs":0,"rhs":1}}],"result":2}}]);
    }
    let priority = Some(("priority", AccessLiteral::Long(5)));
    let manager = read_rule("r1", &["manager"], priority);
    let auditor = read_rule("auditor.full", &["auditor"], None);
    Ok(vec![e, seed, ins, item_policy(vec![manager, auditor])?])
}
proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(6))]
    #[test]
    fn action_slice_and_aggregate_reads_require_the_declared_read_grant(generated in "law_[a-z]{4,10}") {
        let check = || -> TestResult {
            for agg in [false, true] {
                let cell = open_cell(&inspect_documents(agg)?)?;
                let inv = |a: &LocalActor, op: &str, id: &str, src: &str, p: i64, k: &str| {
                    let input = json!({"item_id":id,"source_id":src,"tier":"gold","priority":p});
                    call_in(&cell, a, op, k, input)
                };
                let (mem, mgr) = (actor("cashier", &["member"]), actor("manager", &["member", "manager"]));
                inv(&mem, "demo.item.upsert", generated.as_str(), generated.as_str(), 5, "seed").map_err(rerr)?;
                let mut docs = Vec::new();
                for src in [generated.as_str(), "absent"] {
                    let k = format!("d-{src}");
                    let r = inv(&mem, "demo.item.inspect", "copy", src, 7, &k).err().ok_or("d")?;
                    assert_eq!(r.code, "authz.denied");
                    docs.push(serde_json::to_string(&r)?);
                }
                assert_eq!(docs.first(), docs.last());
                let allowed = inv(&mgr, "demo.item.inspect", "copy", generated.as_str(), 7, "allowed");
                if agg {
                    assert_eq!(allowed.err().ok_or("agg")?.code, "authz.denied");
                    let aud = actor("auditor", &["member", "auditor"]);
                    inv(&aud, "demo.item.inspect", "copy", generated.as_str(), 7, "full-read").map_err(rerr)?;
                    continue;
                }
                allowed.map_err(rerr)?;
                inv(&mem, "demo.item.upsert", "private", "private", 6, "private").map_err(rerr)?;
                let rd = inv(&mgr, "demo.item.inspect", "blocked", "private", 7, "rd").err().ok_or("d")?;
                assert_eq!(rd.code, "authz.denied");
            }
            Ok(())
        };
        check().expect("boundary law");
    }
}
fn install_under_fenced_commit(
    first: &LocalCell,
    second: &LocalCell,
    body: &str,
    expected: u64,
) -> TestResult {
    let owner = LocalActor::owner("owner");
    let mut prep = second.host.cell().map_err(rerr)?;
    prep.advance_to(second.clock.now());
    let fenced = prep.with_definitions_version(expected, |p| -> TestResult {
        first.apply_definitions(&scope_query(), Some(&owner), body).map_err(rerr)?;
        advance_to_floor(p)?;
        let before = p.owner().read().head_commit_seq()?;
        let err = norn_kernel::CellHost::commit(p, norn_kernel::CellCommit::empty());
        assert!(matches!(err, Err(norn_kernel::CommitError::Host(norn_cell::CellError::DefinitionVersionConflict { expected: Some(pin), actual: Some(actual) })) if pin == expected && actual == expected.saturating_add(1)));
        assert_eq!(p.owner().read().head_commit_seq()?, before);
        Ok(())
    })?;
    fenced?;
    advance_to_floor(&mut prep)?;
    prep.with_definitions_version(expected.saturating_add(1), |p| {
        norn_kernel::CellHost::commit(p, norn_kernel::CellCommit::empty())
    })??;
    Ok(())
}
/// The other handle's install advanced the store's recorded clock floor;
/// a commit from this handle must not record an earlier time.
fn advance_to_floor(
    cell: &mut crate::host::ActionCell<norn_cell::engine::NativeEngine>,
) -> TestResult {
    let floor = cell.owner().read().clock_floor()?;
    let now = cell.now().max(norn_kernel::LogicalTime::from_millis(floor));
    cell.advance_to(now);
    Ok(())
}
proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(6))]
    #[test]
    fn independently_open_handles_refresh_revoked_and_new_read_grants(generated in "law_[a-z]{4,10}") {
        let check = || -> TestResult {
            let dir = tempfile::tempdir()?;
            let path = dir.path().join("shared.sqlite");
            let documents = |role: &str| -> Result<_, Box<dyn Error>> {
                let read = read_rule("role", &[role], None);
                let policy = item_policy(vec![base_rule(read.all_of.clone()), read])?;
                let action = sample_action_json(Some("demo.item.access.policy"));
                Ok([sample_entity_json(), action, policy])
            };
            let init = raw_docs(&documents("member")?)?;
            let first = open_scoped_file(&path, &init)?;
            let second = open_scoped_file(&path, &[])?;
            let sq = scope_query();
            let (mem, mgr) = (actor("m", &["member"]), actor("manager", &["manager"]));
            let inp = json!({"item_id":generated.as_str(),"tier":"gold","priority":5});
            call_in(&first, &mem, "demo.item.upsert", generated.as_str(), inp).map_err(rerr)?;
            let get = |a: &LocalActor| second.get_object(&sq, Some(a), "demo.Item", generated.as_str());
            get(&mem).map_err(rerr)?;
            let q = crate::object_query::ObjectQueryParams::default();
            let query = crate::label_routes::LabelsQuery {
                org_id: sq.org_id.clone(),
                environment_id: sq.environment_id.clone(),
                locale: "en".into(),
                version: None,
            };
            let labels = || second.get_labels(&query, Some(&mgr));
            assert!(labels().is_err());
            for (role, denied, allowed) in [("manager", &mem, &mgr), ("member", &mgr, &mem)] {
                let ver = installed(&first)?;
                let body = json!({"artifacts":documents(role)?,"expectedVersion":ver}).to_string();
                install_under_fenced_commit(&first, &second, &body, ver)?;
                assert_eq!(labels().is_ok(), role == "manager");
                assert!(get(denied).is_err());
                let list = second.query_objects(&sq, Some(denied), "demo.Item", &q);
                assert!(list.is_err());
                get(allowed).map_err(rerr)?;
            }
            Ok(())
        };
        check().expect("boundary law");
    }

    #[test]
    fn read_before_loading_requires_an_independent_grant(actor_id in "user_[a-z]{3,8}", role in "runner_[a-z]{3,8}") {
        assert_action_reads(&actor_id, &role).map_err(|e| proptest::test_runner::TestCaseError::fail(e.to_string()))?;
    }
}

fn assert_action_reads(actor_id: &str, role: &str) -> TestResult {
    use crate::authz::{ReadCapability, ReadRequest};
    use norn_kernel::{ActionReadAuthzRequest, ActionReadTypeAuthzRequest};
    let (scope, input, ds) = (demo_scope_map(), RuntimeObject::new(), demo_scope());
    let target = &FactKey::new("demo.Item", "private");
    let mut slice = base_rule(read_rule("role", &[role], None).all_of);
    slice.actions = vec!["norn.read.slice".into()];
    let editor = base_rule(read_rule("role", &["editor"], None).all_of);
    let relation = serde_json::from_value(
        json!({"ruleId":"r1","actions":["norn.read"],"resourceType":"demo.Item","scope":{"dimensions":["org","environment"]},"allOf":[{"role":{"anyOf":["Staff"]}},{"rel":{"from":"resource","role":"account"}}]}),
    )?;
    let rep = serde_json::from_value(json!({"objectType":"crm.Account","key":"account"}))?;
    let staff = actor(actor_id, &["Staff", "member"]).representing(rep);
    let capability = ReadCapability::Values;
    let access = &super::policy::build_read_access(&ds, actor_id, capability, "demo.Item", None);
    let direct = ReadRequest { capability, access };
    let user = |roles: &[&str]| actor(actor_id, roles);
    for (rule, who, granted) in [
        (&editor, user(&["editor"]), false),
        (&editor, user(&["editor", "member"]), true),
        (&slice, user(&[role]), true),
        (&slice, user(&["member"]), false),
        (&relation, staff, false),
    ] {
        let (pol, mut a) = build_policy_from_rule(rule.clone())?;
        a.slice_read_policy = norn_ir::SliceReadPolicy::ExplicitGrant;
        let (action, scope, input, actor) = (&a, &scope, &input, actor_id);
        let object_type = &target.object_type;
        let target_values = (rule != &editor).then_some(input);
        let row = ActionReadAuthzRequest {
            action,
            scope,
            actor,
            input,
            declared_type: object_type,
            target,
            target_values,
        };
        let col = ActionReadTypeAuthzRequest {
            action,
            scope,
            actor,
            input,
            object_type,
        };
        with_actor(Some(&who), || {
            if rule == &editor {
                let operation = Operation::CallAction(a.action_id.clone());
                let req = AccessRequest {
                    scope: &ds,
                    actor: Some(actor),
                    operation,
                };
                assert!(pol.authorize(&req).is_ok());
            }
            if rule == &slice {
                assert!(pol.read(&direct).is_err());
            }
            assert_eq!(pol.action_read_type(&col).is_ok(), granted);
            assert_eq!(pol.action_read(&row).is_ok(), granted);
        });
    }
    Ok(())
}
fn read_rule(id: &str, roles: &[&str], res: Option<(&str, AccessLiteral)>) -> AccessRule {
    let any_of = roles.iter().map(|&r| r.into()).collect();
    let mut all_of = vec![AccessCondition::Role(RoleCondition { any_of })];
    if let Some((n, v)) = res {
        let rc = ResourceCondition {
            name: n.into(),
            op: ResourceCompareOp::Eq,
            value: ResourceOperand::Literal(v),
        };
        all_of.push(AccessCondition::Resource(rc));
    }
    let mut rule = base_rule(all_of);
    (rule.rule_id, rule.actions) = (id.into(), vec!["norn.read".into()]);
    rule
}
fn scope_query() -> ScopeQuery {
    let cell = demo_scope();
    ScopeQuery {
        org_id: Some(cell.org_id),
        environment_id: Some(cell.environment_id),
    }
}
fn action_query(version: Option<u64>) -> ActionQuery {
    let scope = scope_query();
    ActionQuery {
        org_id: scope.org_id,
        environment_id: scope.environment_id,
        version,
    }
}
fn flagged_read(id: &str) -> AccessRule {
    let flag = ("flag", AccessLiteral::Bool(true));
    read_rule(id, &["member"], Some(flag))
}
fn item_with_field(id: &str, kind: &str, ty: &str) -> TestResult<(Value, Value)> {
    let (mut e, mut u) = (sample_entity_json(), sample_action_json(None));
    let fields = &mut e["payload"]["objectType"]["properties"];
    let prop = json!({"id":id,"type":{"kind":kind}});
    fields.as_array_mut().ok_or("properties")?.push(prop);
    let input = &mut u["payload"]["inputSchema"];
    input["properties"][id] = json!({"type":ty});
    let required = input["required"].as_array_mut().ok_or("required")?;
    required.push(json!(id));
    Ok((e, u))
}
fn packs(app_artifacts: &[Box<RawValue>]) -> LocalCellPacks<'_> {
    LocalCellPacks {
        base_artifacts: &[],
        app_artifacts,
    }
}
fn open_scoped_file(path: &Path, docs: &[Box<RawValue>]) -> TestResult<LocalCell> {
    let cell = LocalCell::open_file(path, demo_scope(), DEFAULT_LOCAL_CLOCK_MS, &packs(docs));
    Ok(cell.map_err(rerr)?)
}
fn raw_docs(docs: &[Value]) -> TestResult<Vec<Box<RawValue>>> {
    docs.iter().map(raw_artifact).collect()
}
fn open_cell(documents: &[Value]) -> TestResult<LocalCell> {
    let arts = raw_docs(documents)?;
    let cell = LocalCell::open_in_memory(demo_scope(), DEFAULT_LOCAL_CLOCK_MS, &packs(&arts));
    Ok(cell.map_err(rerr)?)
}
fn lineage_documents(case: &str, explicit: bool) -> TestResult<Vec<Value>> {
    let mut entity = sample_entity_json();
    let mut catalog = entity.clone();
    catalog["artifactId"] = json!("demo.labels.entity");
    catalog["payload"] = json!({"entityVersion":"2.0","markings":[{
        "id":"pii.contact","label":"Contact","category":"contact","severity":"high","mask":{"kind":"redacted"}}]});
    let object = &mut entity["payload"]["objectType"];
    object["properties"] = json!([
        {"id":"item_id","type":{"kind":"text"}},{"id":"active","type":{"kind":"boolean"}},
        {"id":"email","type":{"kind":"text"},"constraints":{"nullable":true},"markings":["pii.contact"]},
        {"id":"parent_id","type":{"kind":"text"},"constraints":{"nullable":true}}]);
    object["links"] =
        json!([{"id":"parent","target":"demo.Item","cardinality":{"from":"many","to":"one"}}]);
    if case == "identity" {
        object["properties"][0]["markings"] = json!(["pii.contact"]);
    }
    if case == "occurrence" {
        object["markings"] = json!(["pii.contact"]);
    }
    if case == "evidence" {
        let email = &mut object["properties"][2];
        email.as_object_mut().ok_or("property")?.remove("markings");
        catalog = sample_entity_json();
        catalog["artifactId"] = json!("demo.Other.entity");
        catalog["name"] = json!("Other");
        catalog["payload"]["objectType"]["name"] = json!("demo.Other");
    }
    let mut docs = vec![entity, catalog];
    let patch_key = explicit.then_some("item_id");
    for (name, mode, change, key) in [
        ("seed", "create_only", "created", None),
        ("link", "create_only", "created", Some("parent_id")),
        ("patch", "update_only", "modified", patch_key),
    ] {
        let mut action = sample_action_json(Some("demo.item.access.policy"));
        action["artifactId"] = json!(format!("demo.{name}.action"));
        let payload = &mut action["payload"];
        payload["actionId"] = json!(format!("demo.{name}"));
        payload["effectProgram"]["writeMode"] = json!({"kind":mode});
        payload["inputSchema"] = json!({"type":"object","additionalProperties":false,
            "properties":{"item_id":{"type":"string"},"active":{"type":"boolean"}},"required":["item_id","active"]});
        payload["writes"] = json!([{"entityKind":"demo.Item","change":change}]);
        let field = if name == "seed" { "email" } else { "parent_id" };
        if name != "patch" {
            payload["inputSchema"]["properties"][field] = json!({"type":"string"});
            payload["inputSchema"]["required"] = json!(["item_id", "active", field]);
        }
        if let Some(key) = key {
            payload["slice"] = json!([{"name":"row","objectType":"demo.Item","key":{"property":{"from":"input","property":key}}}]);
        }
        let row_active = json!({"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"bool"},"op":{"kind":"read","path":{"alias":"slice","hops":["row"],"property":"active"}}}],"result":0}});
        if name == "patch" && explicit {
            payload["preconditions"] = json!([row_active]);
        }
        if name == "link" {
            payload["createLinks"] =
                json!([{"link":"parent","targetType":"demo.Item","targetIdField":"parent_id"}]);
            let guard = json!([{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"option","inner":{"kind":"text","maxBytes":256}},"op":{"kind":"read","path":{"alias":"slice","hops":["row"],"property":"email"}}},{"id":1,"ty":{"kind":"bool"},"op":{"kind":"un","fun":"is-some","arg":0}}],"result":1}}]);
            let whole = json!([{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"record","members":{"active":{"kind":"bool"}}},"op":{"kind":"read","path":{"alias":"slice","property":"row"}}},{"id":1,"ty":{"kind":"list","elem":{"kind":"record","members":{"active":{"kind":"bool"}}},"maxLen":1},"op":{"kind":"list","items":[0]}},{"id":2,"ty":{"kind":"int","lo":0,"hi":1},"op":{"kind":"un","fun":"len","arg":1}},{"id":3,"ty":{"kind":"int","lo":0,"hi":0},"op":{"kind":"const","value":{"kind":"int","value":0}}},{"id":4,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"gt","lhs":2,"rhs":3}}],"result":4}}]);
            match case {
                "public-guard" => payload["preconditions"] = json!([row_active]),
                "public-derive" => {
                    payload["derive"] = json!([{"field":"active","expression":row_active}]);
                }
                "guard" => payload["preconditions"] = guard,
                "whole" => payload["preconditions"] = whole,
                "row-policy" => payload["sliceReadPolicy"] = json!("explicit_grant"),
                _ => {}
            }
        }
        docs.push(action);
    }
    let filter = (case == "row-policy").then_some(("active", AccessLiteral::Bool(true)));
    let write_rule = serde_json::from_value(
        json!({"ruleId":"write_item","actions":["demo.seed","demo.link","demo.patch"],"resourceType":"demo.Item","scope":{"dimensions":["org","environment"]},"allOf":[{"role":{"anyOf":["member"]}}]}),
    )?;
    let mut rules = vec![read_rule("visible", &["member"], filter), write_rule];
    if matches!(case, "guard" | "whole") {
        rules.push(serde_json::from_value(json!({"ruleId":"reveal_contact","actions":["norn.reveal"],"resourceType":"norn.Marking","scope":{"dimensions":["org","environment"]},"allOf":[{"role":{"anyOf":["member"]}},{"marking":{"anyOf":["pii.contact"]}}]}))?);
    }
    docs.push(item_policy(rules)?);
    Ok(docs)
}
proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(3))]
    #[test]
    fn local_action_link_and_patch_lineage(generated in "first[a-z]{4}@example[.]test") {
        let check = || -> TestResult {
            use norn_cell::engine::{NativeEngine, SqlEngine as _};
            let mut public = Vec::new();
            let private =
            ["public-guard", "public-derive", "guard", "whole", "identity", "occurrence", "row-policy", "missing"];
            let public_cases = [false, true]
                .into_iter()
                .flat_map(|flag| [generated.as_str(), "second@example.test"].map(|email| ("public", email, flag)));
            let who = actor("reader", &["member"]);
            let cases = public_cases.chain(private.map(|case| (case, "private", false)));
            for (case, email, explicit) in cases {
                let dir = tempfile::tempdir()?;
                let path = dir.path().join("cell.db");
                let raw = lineage_documents(case, explicit)?;
                let docs = raw_docs(&raw)?;
                let cell = open_scoped_file(&path, &docs)?;
                let inv = |a: &str, i| call_in(&cell, &who, &format!("demo.{a}"), a, i);
                let person = json!({"item_id":"person","active":true,"email":email});
                inv("seed", person).map_err(rerr)?;
                if case == "missing" {
                    let sql = "DELETE FROM _norn_marking_snapshot WHERE id = 'person' AND is_current = 0";
                    NativeEngine::open(&path, norn_cell::StoreOptions::default())?.execute(sql, &[])?;
                }
                let img = || -> TestResult<_> { Ok(cell.host.cell().map_err(rerr)?.owner().image()?) };
                let before = img()?;
                let child = json!({"item_id":"child","active":true,"parent_id":"person"});
                let lnk = || inv("link", child.clone());
                if !case.starts_with("public") {
                    let r = lnk().err().ok_or("classified link was accepted")?;
                    let got = (r.status, r.code.as_str());
                    assert_eq!(got, (422, "commit.classified_link_mutation"), "{case}");
                    assert_eq!(img()?, before, "{case}");
                    continue;
                }
                let upd = || inv("patch", json!({"item_id":"person","active":false}));
                let mut rcs = Vec::new();
                let seq = [
                    (lnk(), ActionCallOutcome::Committed),
                    (upd(), ActionCallOutcome::Committed),
                    (lnk(), ActionCallOutcome::Replayed),
                    (upd(), ActionCallOutcome::Replayed),
                ];
                for (res, out) in seq {
                    let ActionAnswer::Receipt(rc) = res.map_err(rerr)? else {
                        return Err("missing receipt".into());
                    };
                    assert_eq!((rc.outcome, rc.receipt.receipt_hash.len()), (out, 64));
                    rcs.push((rc.outcome, rc.object_id, rc.version, rc.receipt.commit_seq));
                }
                let view = cell.get_object(&scope_query(), Some(&who), "demo.Item", "person");
                verify_restored_patch(&cell, dir.path(), email)?;
                public.push((serde_json::to_value(view.map_err(rerr)?)?, rcs));
            }
            assert!(public.windows(2).all(|pair| pair.first() == pair.last()));
            Ok(())
        };
        check().expect("boundary law");
    }
}
fn verify_restored_patch(cell: &LocalCell, dir: &std::path::Path, email: &str) -> TestResult {
    let held = cell.host.cell().map_err(rerr)?;
    let (dst, opts) = (dir.join("restored.db"), norn_cell::StoreOptions::default());
    let (src, jrnl) = (dir.join("cell.db"), dir.join("journal"));
    norn_cell::HostStore::restore_proven_prefix_sync(&src, &dst, &jrnl, None, opts)?;
    let restored = norn_cell::HostStore::open(&dst, held.owner().model().clone(), opts)?;
    let rd = restored.read();
    let marks = rd.effective_markings("main", "demo.Item", "person", Some(2))?;
    let marks = marks.ok_or("snap")?;
    assert_eq!(marks.get("active").map(Vec::len), Some(0));
    assert_eq!(marks.get("email"), Some(&vec!["pii.contact".to_owned()]));
    let p = rd.object("main", "demo.Item", "person")?.ok_or("person")?;
    assert_eq!(p.values.get("email"), Some(&RuntimeValue::from(email)));
    assert_eq!(p.values.get("active"), Some(&RuntimeValue::Bool(false)));
    let links = rd.links("main", "demo.Item", "parent", "child")?;
    assert!(links.len() == 1 && links.first().is_some_and(|l| l.target == "person"));
    Ok(())
}
fn subtype(upsert: &Value) -> (Value, Value) {
    let sp_pl = json!({"entityVersion":"2.0","objectType":{"name":"demo.SpecialItem","extends":"demo.Item","properties":[]}});
    let mut sp = demo_artifact("demo.SpecialItem.entity", "entity", "SpecialItem", &sp_pl);
    sp["dependencies"] = json!([{"artifactId":"demo.Item.entity","kind":"entity","version":"0.1.0","required":true}]);
    let mut sp_up = upsert.clone();
    sp_up["artifactId"] = json!("demo.special.upsert.action");
    sp_up["payload"]["actionId"] = json!("demo.special.upsert");
    sp_up["payload"]["effectProgram"]["objectKind"] = json!("demo.SpecialItem");
    sp_up["payload"]["effectProgram"]["entityArtifactId"] = json!("demo.SpecialItem.entity");
    sp_up["payload"]["writes"] = json!([{"change":"created","entityKind":"demo.SpecialItem"},{"change":"modified","entityKind":"demo.SpecialItem"}]);
    (sp, sp_up)
}
proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(6))]
    #[test]
    fn subtype_rows_obey_every_declared_read_policy_in_their_lineage(generated in "law_[a-z]{4,10}") {
        let check =
        || -> TestResult {
            let (item, upsert) = item_with_field("flag", "boolean", "boolean")?;
            let (sp, sp_up) = subtype(&upsert);
            let base = flagged_read("visible");
            let mut child = read_rule("child", &["member", "reviewer"], None);
            child.resource_type = ObjectTypeName("demo.SpecialItem".into());
            let pol = item_policy(vec![base, child])?;
            let docs = [item, sp, upsert, sp_up, pol];
            let arts: Vec<_> = serde_json::from_value(json!(docs))?;
            let empty_reg = BTreeSet::new();
            let ctx = norn_checker::EntityArtifactSetContext { registry: &empty_reg, base: &[], tenant: None };
            let diags = norn_checker::check_entity_artifacts(&arts, &ctx);
            let warn = norn_ir::DiagnosticSeverity::Warning;
            let code = "artifact_set.access.subtype_read_intersection";
            assert!(diags.iter().any(|d| d.code.as_str() == code
                    && d.severity == warn
                    && d.message.contains("demo.Item (reviewer)")));
            let (cell, mem, sq) = (open_cell(&docs)?, actor("m", &["member"]), scope_query());
            let seed = [
                ("demo.special.upsert", "hidden", false, generated.as_str()),
                ("demo.special.upsert", "shown", true, "subtype-visible"),
                ("demo.item.upsert", "base-hidden", false, "base-secret"),
            ];
            for (act, id, flag, tier) in seed {
                let i = json!({"item_id":id,"tier":tier,"priority":1,"flag":flag});
                call_in(&cell, &mem, act, id, i).map_err(rerr)?;
            }
            let qp = crate::object_query::ObjectQueryParams::default();
            for q in ["demo.Item", "demo.SpecialItem"] {
                let get = |id| cell.get_object(&sq, Some(&mem), q, id);
                let deny = |id| get(id).err().ok_or("expected hidden row");
                let hidden = serde_json::to_string(&deny("hidden")?)?;
                assert_eq!(hidden, serde_json::to_string(&deny("absent")?)?, "{q}");
                let shown = get("shown").map_err(rerr)?;
                assert!(serde_json::to_string(&shown)?.contains("subtype-visible"));
                let raw = cell.query_objects(&sq, Some(&mem), q, &qp).map_err(rerr)?;
                let page = serde_json::to_string(&raw)?;
                assert!(page.contains("subtype-visible"), "{q}: {page}");
                assert!(!page.contains(generated.as_str()) && !page.contains("base-secret"), "{q}: {page}");
            }
            Ok(())
        };
        check().expect("boundary law");
    }
}
proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(6))]
    #[test]
    fn aggregate_outcome_never_depends_on_rows_the_caller_cannot_read(generated in "law_[a-z]{4,10}") {
        let check = || -> TestResult {
            let (item, upsert) = item_with_field("flag", "boolean", "boolean")?;
            let mut cnt = upsert.clone();
            (cnt["artifactId"], cnt["payload"]["actionId"]) = (json!("demo.item.count.action"), json!("demo.item.count"));
            cnt["payload"]["sliceReadPolicy"] = json!("explicit_grant");
            cnt["payload"]["aggregates"] = json!([{"name":"rows","objectType":"demo.Item","filter":{"tier":"tier"},"aggregate":{"kind":"count"},"maxItems":10}]);
            cnt["payload"]["preconditions"] = json!([{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"int","lo":0,"hi":10},"op":{"kind":"read","path":{"alias":"aggregates","property":"rows"}}},{"id":1,"ty":{"kind":"int","lo":2,"hi":2},"op":{"kind":"const","value":{"kind":"int","value":2}}},{"id":2,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"eq","lhs":0,"rhs":1}}],"result":2}}]);
            let r1 = flagged_read("published");
            let pol = item_policy(vec![r1, read_rule("auditor", &["auditor"], None)])?;
            let cell = open_cell(&[item, upsert, cnt, pol])?;
            let mem = actor("m", &["member"]);
            let seed = |id, flag, key| {
                let input = json!({"item_id":id,"tier":"gold","priority":1,"flag":flag});
                call_in(&cell, &mem, "demo.item.upsert", key, input).map_err(rerr)
            };
            let count = |who, tier, key| {
                let input = json!({"item_id":"copy","tier":tier,"priority":1,"flag":true});
                call_in(&cell, who, "demo.item.count", key, input)
            };
            seed("published", true, "seed-published")?;
            let mut docs = Vec::new();
            for (t, k) in [("gold", "count-visible"), ("lead", "count-empty"), ("gold", "count-hidden")] {
                if k == "count-hidden" {
                    seed(generated.as_str(), false, "seed-unpub")?;
                }
                let r = count(&mem, t, k).err().ok_or("denied")?;
                assert_eq!(r.code, "authz.denied");
                docs.push(serde_json::to_string(&r)?);
            }
            assert!(docs.windows(2).all(|p| p.first() == p.last()));
            let auditor = actor("a", &["member", "auditor"]);
            count(&auditor, "gold", "count-full").map_err(rerr)?;
            Ok(())
        };
        check().expect("boundary law");
    }
}
fn role_read_documents(role: &str) -> TestResult<Vec<Value>> {
    let pol = item_policy(vec![read_rule("role", &[role], None)])?;
    Ok(vec![sample_entity_json(), sample_action_json(None), pol])
}
proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(6))]
    #[test]
    fn action_authority_and_commit_fence_share_one_definitions_version(generated in "race[a-z]{4,8}") {
        let check = || -> TestResult {
            let dir = tempfile::tempdir()?;
            let path = dir.path().join("raced.sqlite");
            let init = raw_docs(&role_read_documents("member")?)?;
            let (first, member) = (open_scoped_file(&path, &init)?, actor("m", &["member"]));
            let upsert =
            |k: &str| json!({"input":{"item_id":k,"tier":"gold","priority":5},"idempotencyKey":k}).to_string();
            for (role, pinned) in [("manager", false), ("member", true)] {
                let racer = open_scoped_file(&path, &[])?;
                let exp = installed(&first)?;
                let next = exp.saturating_add(1);
                let body = json!({"artifacts": role_read_documents(role)?, "expectedVersion": exp}).to_string();
                super::AFTER_ACTION_AUTHORITY.with(|slot| {
                        *slot.borrow_mut() = Some(Box::new(move |raced: &LocalCell| {
                                    let owner = LocalActor::owner("owner");
                                    let res = racer.apply_definitions(&scope_query(), Some(&owner), &body);
                                    assert!(res.is_ok(), "racing install: {:?}", res.err().map(rerr));
                                    assert!(raced.refresh_policies().is_ok());
                        }));
                });
                let key = format!("{generated}-{role}");
                let aq = action_query(pinned.then_some(next));
                let invoke = || first.call_action(&aq, Some(&member), "demo.item.upsert", &upsert(&key));
                let r = invoke().err().ok_or("stale")?;
                assert_eq!(r.code, "defs.stale", "{r:?}");
                assert_eq!(installed(&first)?, next);
                let ActionAnswer::Receipt(rc) = invoke().map_err(rerr)? else {
                    return Err("an ungated call commits".into());
                };
                assert_eq!(rc.outcome, ActionCallOutcome::Committed);
            }
            Ok(())
        };
        check().expect("boundary law");
    }
}
fn seed_approval_gate(cell: &LocalCell, id: &str, action: &str) -> TestResult {
    let canonical = json!({"action":action,"decider":{"roles":["admin"]},"question":"Approve this synthetic call?","risk":"high"}).to_string();
    let mut held = cell.host.cell().map_err(rerr)?;
    let active = held
        .owner()
        .read()
        .installed_definitions(None)?
        .ok_or("installed")?;
    let model = held.owner().model().clone();
    let input = norn_cell::InstalledDefinitionInput {
        canonical_set: active.canonical_set,
        registry: active.registry,
        receipt_sha256: active.receipt_sha256,
        admission_receipt: active.admission_receipt,
        readmission: None,
        diff: json!({}),
        installed_at: active.installed_at.saturating_add(1),
        layout: None,
    };
    let definition = json!({"kind": "approval", "id": id, "revision": 1, "lifecycle": "active", "title": action, "payloadSha256": norn_cell::retained::payload_sha256(&canonical), "payload": canonical});
    let change: norn_cell::retained::RetainedDefinitionChange =
        serde_json::from_value(json!({"definition": definition, "expectedRevision": null}))?;
    held.install_retained_definition(model, &input, Some(active.version), &change)?;
    Ok(())
}
proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(6))]
    #[test]
    fn unrelated_install_keeps_an_unpinned_parked_call_identity(generated in "law_[a-z]{4,10}") {
        let check = || -> TestResult {
            let mut other = sample_action_json(None);
            (other["artifactId"], other["payload"]["actionId"]) =
            (json!("demo.item.other.action"), json!("demo.item.other"));
            let cell = open_cell(&[sample_entity_json(), sample_action_json(None), other])?;
            seed_approval_gate(&cell, "gate.item.upsert", "demo.item.upsert")?;
            let mem = actor("m", &["member"]);
            let inp = json!({"item_id":generated.as_str(),"tier":"gold","priority":5});
            let parked = |c: &LocalCell| -> Result<crate::approvals::PendingAction, Box<dyn Error>> {
                match call_in(c, &mem, "demo.item.upsert", generated.as_str(), inp.clone()).map_err(rerr)? {
                    ActionAnswer::Pending(p) => Ok(p),
                    ActionAnswer::Receipt(_) => Err("a gated call parks".into()),
                }
            };
            let (before, first) = (cell.active_definitions_version().map_err(rerr)?, parked(&cell)?);
            seed_approval_gate(&cell, "gate.item.other", "demo.item.other")?;
            assert_ne!(before, cell.active_definitions_version().map_err(rerr)?);
            assert_eq!(parked(&cell)?, first);
            Ok(())
        };
        check().expect("boundary law");
    }
}
/// The catalog exposed for the same governed call a picker can park.
fn assert_pick_catalog(cell: &LocalCell, picker: &LocalActor) -> TestResult {
    let scope = demo_scope();
    let query = crate::action_catalog::ActionCatalogQuery {
        org_id: Some(scope.org_id),
        environment_id: Some(scope.environment_id),
        object_kind: Some("stock.Bin".into()),
        object_id: None,
    };
    let catalog = serde_json::to_value(cell.list_actions(&query, Some(picker)).map_err(rerr)?)?;
    let item = catalog.pointer("/items/0").ok_or("missing action")?;
    let qty = "/inputSchema/properties/input/properties/qty/type";
    let codes = json!(["stock.bin_blocked", "stock.short_pick"]);
    assert_eq!(item["actionId"], "stock.pick");
    assert_eq!(item["objectIdField"], "ids.bin");
    assert_eq!(item["effect"], "upsert_input_object");
    assert_eq!(item.pointer(qty), Some(&json!("integer")));
    assert_eq!(item["requiredConfirmation"], "click");
    assert_eq!(item["refusalCodes"], codes);
    assert!(item.get("consumption").is_none());
    Ok(())
}

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(6))]
    #[test]
    fn a_gated_v2_call_parks_then_commits_once_on_approval(generated in "law_[a-z]{4,10}") {
        let check = || -> TestResult {
            let cell = open_cell(&serde_json::from_str::<Vec<_>>(include_str!("../../../norn-checker/tests/fixtures/v2/stock.json"))?)?;
            let (bin, mut commit, values) = (FactKey::new("stock.Bin", "b1"), norn_kernel::CellCommit::empty(), serde_json::from_value(json!({"on_hand":10,"reserved":2,"blocked":false}))?);
            commit.writes.push(norn_kernel::FactWrite { key: bin.clone(), expected: norn_kernel::FactVersion(0), mutation: norn_kernel::FactMutation::Put { values } });
            cell.host.cell().map_err(rerr)?.commit(commit).map_err(|e| format!("{e:?}"))?;
            seed_approval_gate(&cell, "gate.stock.pick", "stock.pick")?;
            let (picker, pick) = (actor("p1", &["picker"]), json!({"ids":{"bin":"b1"},"input":{"qty":3}}));
            let on_hand = |c: &LocalCell| -> Result<_, Box<dyn Error>> { Ok(c.host.cell().map_err(rerr)?.load(&bin).map_err(|e| format!("{e:?}"))?.values.and_then(|v| v.get("on_hand").cloned())) };
            let ActionAnswer::Pending(parked) = call_in(&cell, &picker, "stock.pick", generated.as_str(), pick.clone()).map_err(rerr)? else { return Err("a gated v2 call parks".into()) };
            assert_pick_catalog(&cell, &picker)?;
            assert_eq!(parked.outcome, "pending");
            let ((_, snapshot), scope, body) = (cell.prepare_read().map_err(rerr)?, scope_query(), crate::decisions::DecideRequest { choice: crate::approvals::APPROVE.into(), note: None, idempotency_key: "d1".into() });
            let decide = crate::decisions::DecideCall { scope: &scope, actor: Some("boss"), id: &parked.decision.id, body: &body, now: cell.clock.now() };
            super::policy::with_authority(Some(&actor("boss", &["admin"])), &cell.policies, &snapshot, || crate::decisions::decide(&cell.host, &decide, &|_, _| unreachable!("a call decision reads no run"), &cell.disclosure, &|_, _| None)).map_err(|r| rerr(r.refusal))?;
            assert_eq!(on_hand(&cell)?, Some(RuntimeValue::from(10)), "parking and deciding run nothing");
            for outcome in [ActionCallOutcome::Committed, ActionCallOutcome::Replayed] {
                let ActionAnswer::Receipt(rc) = call_in(&cell, &picker, "stock.pick", generated.as_str(), pick.clone()).map_err(rerr)? else { return Err("an approved v2 call commits on retry".into()) };
                assert_eq!((rc.outcome, on_hand(&cell)?), (outcome, Some(RuntimeValue::from(7))));
            }
            Ok(())
        };
        check().expect("boundary law");
    }
}
proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(2))]
    #[test]
    fn app_packs_above_the_request_bound_install_through_a_stage_within_its_cap(generated in 0_usize..128) {
        let check = || -> TestResult {
            let (docs, mut versions) = (serde_json::from_str::<Vec<serde_json::Value>>(include_str!("../../../norn-checker/tests/fixtures/v2/stock.json"))?, Vec::new());
            for (pad, refused) in [(generated, ""), (crate::provision::MAX_PROVISION_BYTES, ""), (crate::definition_staging::MAX_STAGE_TOTAL_BYTES, "stage.bundle_too_large")] {
                let arts = docs.iter().map(|doc| RawValue::from_string(doc.to_string().replacen('{', &format!("{{{}", " ".repeat(pad.checked_div(docs.len()).unwrap_or(0))), 1))).collect::<Result<Vec<_>, _>>()?;
                match LocalCell::open_in_memory(demo_scope(), DEFAULT_LOCAL_CLOCK_MS, &LocalCellPacks { base_artifacts: &[], app_artifacts: &arts }) { Ok(cell) if refused.is_empty() => versions.push(cell.active_definitions_version().map_err(rerr)?), Err(refusal) if refusal.code == refused => {}, other => return Err(format!("pad {pad}: {:?}", other.map(drop).map_err(rerr)).into()) }
            }
            assert!(matches!(versions.as_slice(), [Some(fast), Some(staged)] if fast == staged && *fast > 1), "{versions:?}"); Ok(())
        };
        check().expect("boundary law");
    }
}
const RECEIPT_MANIFEST: &str =
    "sha256:5f1c0a54b8f0e5d6a1d3c2b4e6f8091a2b3c4d5e6f708192a3b4c5d6e7f80910";
fn receipt_set() -> TestResult<Vec<Box<RawValue>>> {
    let arts: Vec<Value> =
        serde_json::from_str(include_str!("../../tests/function_receipt_set.json"))?;
    raw_docs(&arts)
}
struct AllowResults;
mod rr {
    pub(super) use norn_ir::function::{Digest, FunctionReceipt};
    pub(super) use norn_kernel::result_reconciliation::{
        DispatchedCommand, InvalidReceipt, ReceiptValidator, ResultAuthorizer, ResultAuthzRequest,
        ResultDenial,
    };
}
impl rr::ResultAuthorizer for AllowResults {
    fn authorize(&self, _: &rr::ResultAuthzRequest<'_>) -> Result<(), rr::ResultDenial> {
        Ok(())
    }
}
impl rr::ReceiptValidator for AllowResults {
    fn validate(
        &self,
        _: &rr::DispatchedCommand,
        _: &rr::FunctionReceipt,
    ) -> Result<(), rr::InvalidReceipt> {
        Ok(())
    }
}
fn dispatched_week(tenant: &str) -> Result<rr::DispatchedCommand, Box<dyn Error>> {
    let v = json!({"tenant":tenant,"world":"main","authority":{"id":"svc.roster-solver","kind":"service"},"commandId":"week-1/solve","run":{"id":"week-1","generation":1},"manifest":RECEIPT_MANIFEST,"inputs":{"week":"week-1"},"blobs":{},"provenanceCommit":1,"dependency":{"facts":[],"predicates":[],"collections":[]},"freshness":"relevant_state","destination":null,"deadlineMillis":u64::MAX,"retry":{"maxAttempts":1,"maxCostUnits":1},"fencing":{"cancellationGeneration":0,"token":"fence-week-1"}});
    Ok(rr::DispatchedCommand::pin(
        serde_json::from_value(v)?,
        rr::Digest::from_hex(&"7".repeat(64)),
    )?)
}
fn receipt_of(d: &rr::DispatchedCommand) -> Result<rr::FunctionReceipt, Box<dyn Error>> {
    let sum = RuntimeObject::from([("assignment".to_owned(), RuntimeValue::from("S1:worker-a"))]);
    let digest = norn_ir::function::output_manifest_digest(&[], &sum)?;
    let v = json!({"commandId":d.invocation.command_id,"run":d.invocation.run,"attempt":1,"dispatch":d.dispatch,"manifest":d.invocation.manifest,"executionProfile":d.execution_profile,"inputIdentity":d.input_identity,"dependencyToken":d.dependency_token,"outcome":{"success":{"outputManifest":digest,"outputs":[],"summary":sum}},"provenance":{"executor":"pool.roster","placement":"pool/node-1","runtime":format!("sha256:{}", "5".repeat(64))},"resources":{"cpuMillis":1,"wallMillis":1,"peakMemoryBytes":0,"outputBytes":0,"fuel":null},"cache":{"miss":{}}});
    Ok(serde_json::from_value(v)?)
}
fn install_without_function_commands(path: &std::path::Path, set: &[Box<RawValue>]) -> TestResult {
    let cell = open_scoped_file(path, &[])?;
    let active = cell
        .host
        .active_definitions()
        .map_err(rerr)?
        .ok_or("provisioned")?;
    let tenant = super::decode_base_artifacts(set).map_err(rerr)?;
    let rec = active.admission_receipt.as_deref();
    let adm = crate::kernel_set::admit_over(&active.canonical_set, rec, &tenant)
        .map_err(|e| format!("{e:?}"))?;
    let ret = crate::kernel_set::retained_artifacts(&adm.canonical_set)?;
    let proj = crate::kernel_set::kernel_model(&ret).map_err(|e| format!("{e:?}"))?;
    let legacy = crate::action_admission::prepare_action_model(&proj).map_err(rerr)?;
    assert!(!crate::action_admission::Serving::of(&legacy).function_commands);
    let input = norn_cell::InstalledDefinitionInput {
        canonical_set: adm.canonical_set,
        registry: Vec::new(),
        receipt_sha256: adm.receipt_sha256,
        admission_receipt: Some(adm.receipt),
        readmission: None,
        diff: json!({}),
        installed_at: active.installed_at.saturating_add(1),
        layout: None,
    };
    let mut held = cell.host.cell().map_err(rerr)?;
    let _inst = held.install_definitions(legacy, input, Some(active.version))?;
    Ok(())
}
proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(3))]
    #[test]
    fn a_receipt_cell_installed_before_function_commands_reopens_and_then_accepts_a_receipt(generated in "law_[a-z]{4,10}") {
        let check = || -> TestResult {
            use norn_cell::engine::NativeEngine;
            use norn_cell::function_receipt::{FUNCTION_COMMAND_TYPE, FUNCTION_PAYLOAD_TYPE};
            use norn_kernel::result_reconciliation::{CommandState, Completion, ResultChecks};
            use norn_kernel::{
                CellCommit, CellHost as _, Command, Effect, FactMutation, FactVersion, FactWrite, IdempotencyKey,
            };
            let dir = tempfile::tempdir()?;
            let (path, set) = (dir.path().join("cell.sqlite"), receipt_set()?);
            install_without_function_commands(&path, &set)?;
            let reopened = open_scoped_file(&path, &set)?;
            assert!(reopened.host.serving().map_err(rerr)?.function_commands);
            let eng = NativeEngine::open(&path, norn_cell::StoreOptions::default())?;
            let active = norn_cell::HostStore::read_active_definitions(&eng)?.ok_or("installed")?;
            let ret = crate::kernel_set::retained_artifacts(&active.canonical_set)?;
            let model = crate::kernel_set::serving_model_installed(&ret, &active.model_hash)?;
            let store = norn_cell::HostStore::from_engine(eng, model)?;
            let tenant = demo_scope().key();
            let d = dispatched_week(&tenant)?;
            let rc = receipt_of(&d)?;
            let RuntimeValue::Object(ans) = norn_ir::runtime::encode(&rc)? else {
                return Err("a receipt encodes as an object".into());
            };
            let mut cell = crate::host::ActionCell::<NativeEngine>::new(store, &tenant, move |_| ans.clone())?;
            let st = norn_ir::runtime::encode(&CommandState::dispatched(&d))?;
            let inv = norn_ir::runtime::encode(&d.invocation)?;
            let key = FactKey::new(FUNCTION_COMMAND_TYPE, &d.invocation.command_id);
            let values = RuntimeObject::from([("state".into(), st)]);
            let write = FactWrite { key, expected: FactVersion::ABSENT, mutation: FactMutation::Put { values } };
            let payload = RuntimeObject::from([
                    ("type".into(), RuntimeValue::from(FUNCTION_PAYLOAD_TYPE)),
                    ("invocation".into(), inv),
            ]);
            let cmd = Command {
                id: d.command_id(),
                generation: d.generation(),
                idempotency_key: IdempotencyKey(generated.as_str().into()),
                freshness: d.freshness().ok_or("freshness")?,
                deadline: None,
                payload,
            };
            let commit = CellCommit { writes: vec![write], effects: vec![Effect::Perform(cmd)], ..CellCommit::empty() };
            let _enq = cell.commit(commit).map_err(|e| e.to_string())?;
            assert!(cell.perform()?.is_some());
            let command = d.command_id();
            let comp = Completion {
                receipt: &rc,
                command: &command,
                generation: d.generation(),
                authenticated_executor: Some("pool.roster"),
            };
            let checks = ResultChecks { authorizer: &AllowResults, validator: &AllowResults };
            let dig = cell.retain_function_receipt(&d, &comp, &checks).map_err(|e| e.to_string())?;
            assert_eq!(dig, rc.content_digest()?);
            Ok(())
        };
        check().expect("boundary law");
    }
}
fn envelopes_of(path: &std::path::Path) -> Result<Vec<norn_ir::ArtifactEnvelope>, String> {
    let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    let val = RuntimeValue::from_json_text(&text).map_err(|e| e.to_string())?;
    match &val {
        RuntimeValue::Array(items) => items.iter().map(norn_ir::runtime::decode).collect(),
        _ => norn_ir::runtime::decode(&val).map(|one| vec![one]),
    }
}
fn json_files(dir: &std::path::Path, suffix: &str, found: &mut Vec<std::path::PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for p in entries.filter_map(Result::ok).map(|e| e.path()) {
        if p.is_dir() {
            json_files(&p, suffix, found);
        } else if p.to_string_lossy().ends_with(suffix) {
            found.push(p);
        }
    }
}
type EnvelopeSet = Result<Vec<norn_ir::ArtifactEnvelope>, String>;
fn golden_rows(repo: &Path) -> Vec<(String, EnvelopeSet)> {
    let rel = |p: &Path| {
        p.strip_prefix(repo)
            .unwrap_or(p)
            .to_string_lossy()
            .into_owned()
    };
    let (mut rows, mut fixtures, mut dirs) = (Vec::new(), Vec::new(), Vec::new());
    let ts = repo.join("tools/norn-ts/fixtures");
    json_files(&ts, ".ir.json", &mut fixtures);
    fixtures.push(repo.join("crates/norn-api/tests/function_receipt_set.json"));
    if let Ok(es) = std::fs::read_dir(repo.join("registry/packs")) {
        dirs.extend(
            es.filter_map(Result::ok)
                .map(|e| e.path().join("artifacts"))
                .filter(|p| p.is_dir()),
        );
    }
    dirs.push(repo.join("registry/core/artifacts"));
    for dir in dirs {
        let mut fs = Vec::new();
        json_files(&dir, ".json", &mut fs);
        fs.sort();
        let sets: Result<Vec<_>, _> = fs.iter().map(|f| envelopes_of(f)).collect();
        rows.push((rel(&dir), sets.map(|s| s.into_iter().flatten().collect())));
    }
    rows.extend(fixtures.iter().map(|f| (rel(f), envelopes_of(f))));
    rows.sort_by(|a, b| a.0.cmp(&b.0));
    rows
}
#[test]
fn oracle_only_sets_that_accept_function_receipts_change_their_served_model() -> TestResult {
    use crate::{action_admission as aa, kernel_set as ks};
    let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let gpath = manifest.join("tests/serving_model_hashes.json");
    let rows = golden_rows(&manifest.join("../.."));
    let mh = |m: &norn_cell::Model| json!({"model": m.model_hash(), "ddl": m.ddl_hash()});
    let plain = |m: &norn_cell::Model| {
        aa::prepare_action_model(m)
            .map(|m| mh(&m))
            .map_err(|e| e.message)
    };
    let hash = |a: &EnvelopeSet| match a
        .as_deref()
        .map_err(String::clone)
        .and_then(ks::serving_model)
    {
        Ok(m) => mh(&m),
        Err(e) => json!({"error": e}),
    };
    let cur: serde_json::Map<String, serde_json::Value> =
        rows.iter().map(|(n, a)| (n.clone(), hash(a))).collect();
    if std::env::var("NORN_BLESS").as_deref() == Ok("1") {
        std::fs::write(&gpath, format!("{}\n", serde_json::to_string_pretty(&cur)?))?;
        return Ok(());
    }
    let golden: serde_json::Map<String, serde_json::Value> =
        serde_json::from_str(&std::fs::read_to_string(&gpath)?)?;
    let mut receipt_rows = Vec::new();
    let changed = [
        "registry/core/artifacts",
        "registry/packs/agreements/artifacts",
        "registry/packs/goals/artifacts",
        "registry/packs/governance/artifacts",
        "registry/packs/place/artifacts",
        "registry/packs/rea/artifacts",
        "tools/norn-ts/fixtures/definitions/pack.ir.json",
    ];
    for (name, arts) in &rows {
        let now = cur.get(name).ok_or("current row")?;
        if changed.contains(&name.as_str()) {
            let v = arts.as_ref().map_err(String::clone)?;
            assert!(!aa::accepts_function_receipts(v));
            match ks::kernel_model(v) {
                Ok(k) => assert_eq!(*now, plain(&k)?, "{name}"),
                Err(_) => assert!(now.get("error").is_some(), "{name}"),
            }
            continue;
        }
        let then = golden.get(name).ok_or_else(|| format!("{name} missing"))?;
        let rec = then.get("model").and_then(serde_json::Value::as_str);
        let acc = arts.as_deref().is_ok_and(aa::accepts_function_receipts);
        let map = arts
            .as_ref()
            .is_ok_and(|s| s.iter().any(|e| e.kind() == norn_ir::ArtifactKind::Mapping));
        let (Some(rec), true, Ok(v)) = (rec, acc || map, arts) else {
            assert_eq!(now, then, "{name}");
            continue;
        };
        let served = ks::serving_model(v)?;
        let srv = aa::Serving::of(&served);
        if acc {
            receipt_rows.push(name.as_str());
            assert!(srv.function_commands, "{name}");
        }
        assert!(!map || srv.serves_observed_tombstone(), "{name}");
        assert_ne!(served.model_hash(), rec, "{name}");
        let installed = ks::serving_model_installed(v, rec).map_err(|error| {
            let legacy = ks::kernel_model(v).as_ref().ok().map(plain);
            format!("{name}: {error}; pre-receipt ACTIONS baseline: {legacy:?}")
        })?;
        assert_eq!(mh(&installed), *then, "{name}");
    }
    assert!(receipt_rows.contains(&"crates/norn-api/tests/function_receipt_set.json"));
    assert!(golden.keys().all(|name| cur.contains_key(name)));
    Ok(())
}
proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(6))]
    #[test]
    fn policy_enforces_resource_type_and_scope_dimensions_fail_closed(generated in "law_[a-z]{4,10}") {
        let check = || -> TestResult {
            let who = actor("u1", &["editor"]);
            let role = read_rule("editor", &["editor"], None).all_of;
            let (scope, mut spoofed) = (demo_scope_map(), demo_scope_map());
            spoofed.insert("tenantId".into(), generated.as_str().into());
            let mut wrong = base_rule(role.clone());
            wrong.resource_type = ObjectTypeName("demo.Other".into());
            let mut tenant = base_rule(role);
            tenant.scope.dimensions.push(ScopeDimension::Tenant);
            let cs = demo_scope();
            let (empty, tgt) = (RuntimeObject::new(), FactKey::new("demo.Item", "i-1"));
            for (rule, pre, scopes) in [(wrong, false, &[&scope][..]), (tenant, true, &[&scope, &spoofed])] {
                let (pol, action) = build_policy_from_rule(rule)?;
                with_actor(Some(&who), || {
                        if pre {
                            let operation = Operation::CallAction("demo.item.upsert".into());
                            let req = AccessRequest { scope: &cs, actor: Some("u1"), operation };
                            assert!(pol.authorize(&req).is_err());
                        }
                        for s in scopes {
                            let r = ActionAuthzRequest {
                                action: &action,
                                scope: s,
                                actor: "u1",
                                input: &empty,
                                target: &tgt,
                                target_values: None,
                            };
                            assert!(matches!(pol.action(&r), Err(ActionDenial::Forbidden { .. })));
                        }
                });
            }
            for dim in ["tenantId", "workspaceId", "businessUnitId", "unknown"] {
                let mut extra = scope.clone();
                extra.insert(dim.into(), "foreign".into());
                assert!(super::access_eval::kernel_scope_matches_cell(&cs, &extra).is_err());
            }
            assert!(super::access_eval::kernel_scope_matches_cell(&cs, &scope).is_ok());
            Ok(())
        };
        check().expect("boundary law");
    }
}
proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(6))]
    #[test]
    fn wave2_hub_ifc_precondition_clearance_and_action_governed_slices(generated in "555-1[0-9]{3}") {
        let check = || -> TestResult {
            let raw = include_str!("../../tests/fixtures/wave2_hub_ifc.json");
            let (cell, sq) = (open_cell(&serde_json::from_str::<Vec<_>>(raw)?)?, scope_query());
            let av = norn_kernel::authz::AttrValue::String("P-1".into());
            let ops = actor("ops-1", &["ops"]).with_attributes(BTreeMap::from([("allowed_party".into(), av)]));
            let (pay, aud) = (actor("pay-1", &["payroll"]), actor("aud-1", &["auditor"]));
            let seed = [("seed-p1", "P-1", generated.as_str(), 250), ("seed-p2", "P-2", "555-0200", 50)];
            for (k, id, ph, s) in seed {
                let i = json!({"party_id":id,"active":true,"phone":ph,"salary":s});
                call_in(&cell, &ops, "hr.seed_party", k, i).map_err(rerr)?;
            }
            assert!(cell.get_object(&sq, Some(&ops), "hr.Party", "P-1").is_err());
            let ops_links = [
                ("hr.link_create", "c1", "C-1"),
                ("hr.link_upsert", "c2", "C-2"),
                ("hr.link_update", "c3", "C-1"),
                ("hr.link_activate", "c4", "C-1"),
                ("hr.link_opt", "c6", "C-6"),
                ("hr.link_scoped", "c7", "C-7"),
            ];
            for (a, k, c) in ops_links {
                call_in(&cell, &ops, a, k, json!({"contract_id":c,"party_id":"P-1"})).map_err(rerr)?;
            }
            for (lbl, id, r) in [("wrong-role", "intruder", "viewer"), ("missing-attr", "ops-2", "ops")] {
                let inp = json!({"contract_id":"C-DENY","party_id":"P-1"});
                let e = call_in(&cell, &actor(id, &[r]), "hr.link_scoped", lbl, inp).err().ok_or("d")?;
                assert!(matches!(e.status, 403 | 404), "{lbl}");
            }
            for (id, m) in [("n-ok", "ok"), ("n-no", "nope")] {
                let i = json!({"note_id":id,"party_id":"P-1","memo":m});
                call_in(&cell, &pay, "hr.payroll_note", id, i).map_err(rerr)?;
            }
            assert!(cell.get_object(&sq, Some(&pay), "hr.PayrollNote", "n-ok").is_ok());
            let h = cell.get_object(&sq, Some(&aud), "hr.PayrollNote", "n-ok").err().ok_or("h")?;
            assert_eq!(h.status, 404);
            let checks = [
                ("cleared-check", "n-ok", &pay, true),
                ("uncleared-true", "n-ok", &aud, false),
                ("uncleared-false", "n-no", &aud, false),
            ];
            for (lbl, src, w, ok) in checks {
                let i = json!({"note_id":lbl,"source_note_id":src,"party_id":"P-1","memo":"checked"});
                let res = call_in(&cell, w, "hr.check_note", lbl, i);
                if ok {
                    res.map_err(rerr)?;
                } else {
                    let e = res.err().ok_or("r")?;
                    assert_eq!((e.status, e.code.as_str()), (403, "authz.denied"), "{lbl}");
                }
            }
            Ok(())
        };
        check().expect("boundary law");
    }
}
#[cfg(kernel_trace)]
#[path = "../../../../verification/kernel-v2/drivers/visibility.rs"]
mod visibility_trace;
const REVEAL_LINK_EXTRA: &str = include_str!("../../tests/fixtures/reveal_link_extra.json");
fn reveal_documents() -> TestResult<Vec<Value>> {
    let mut docs = lineage_documents("public", false)?;
    docs.pop();
    if let Some(ent) = docs.first_mut() {
        ent["payload"]["objectType"]["implements"] = json!(["norn.SourceEvidence"]);
        let ps = ent["payload"]["objectType"]["properties"]
            .as_array_mut()
            .ok_or("p")?;
        ps.push(json!({"id":"score","type":{"kind":"integer"},"constraints":{"nullable":true}}));
        ps.push(json!({"id":"status","default":"open","type":{"kind":"enum","values":[{"value":"open"},{"value":"linked"}]}}));
        ent["payload"]["objectType"]["lifecycles"] = json!([{"property":"status","initial":["open"],"terminal":["linked"],"transitions":[{"id":"attach","from":["open"],"to":"linked"}],"endings":[{"state":"linked","outcome":"completed"}]}]);
    }
    docs.extend(serde_json::from_str::<Vec<serde_json::Value>>(
        REVEAL_LINK_EXTRA,
    )?);
    Ok(docs)
}
proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(6))]
    #[test]
    fn reveal_survives_integer_literal_policy_and_cleared_update_link_gates_reads(generated in "law_[a-z]{4,10}") {
        let check = || -> TestResult {
            use crate::object_links as ol;
            let docs = reveal_documents()?;
            let (cell, sq) = (open_cell(&docs)?, scope_query());
            let clr = actor("lead", &["cleared", "admin", "member"]);
            let unc = actor(generated.as_str(), &["admin", "member"]);
            for (id, em) in [("parent", "secret@example.test"), ("child", "c@example.test")] {
                let inp = json!({"item_id":id,"active":true,"email":em});
                call_in(&cell, &clr, "demo.seed", &format!("s-{id}"), inp).map_err(rerr)?;
            }
            let a = json!({"item_id":"child","parent_id":"parent"});
            call_in(&cell, &clr, "demo.attach_cleared", "att-1", a).map_err(rerr)?;
            for i in 0_u8..64 {
                let inp = json!({"item_id":format!("pub-{i:02}"),"active":true,"parent_id":"parent"});
                call_in(&cell, &clr, "demo.link", &format!("l-{i:02}"), inp).map_err(rerr)?;
            }
            let held = cell.host.cell().map_err(rerr)?;
            let rd = held.owner().read();
            let prow = rd.object("main", "demo.Item", "parent")?.ok_or("parent")?;
            let m_ch = rd.link_markings("main", "demo.Item", "parent", "child", "parent")?;
            let m_pb = rd.link_markings("main", "demo.Item", "parent", "pub-00", "parent")?;
            drop(held);
            assert!(m_ch == BTreeSet::from(["pii.contact".to_owned()]) && m_pb.is_empty());
            let (lp, dir, h) = (ol::ObjectLinkParams::default(), norn_cell::read::LinkDirection::In, &cell.host);
            for (lbl, who, rev, exp_l) in [("cleared", &clr, true, 1_usize), ("uncleared", &unc, false, 0)] {
                let obj = cell.get_object(&sq, Some(who), "demo.Item", "parent").map_err(rerr)?;
                let raw = serde_json::to_value(obj)?;
                let got = (raw.pointer("/values/email"), raw.pointer("/masked/email/revealable"));
                assert_eq!(got, (Some(&json!("•••")), Some(&json!(rev))), "{lbl}");
                let (property, purpose, idempotency_key) = ("email".into(), Some("audit".into()), format!("rev-{lbl}"));
                let req = crate::privacy::NornRevealRequest { property, purpose, idempotency_key };
                let res = cell.reveal_object_property(&sq, Some(who), "demo.Item", "parent", &req);
                if rev {
                    let out = res.map_err(rerr)?;
                    assert_eq!(out.value, RuntimeValue::from("secret@example.test"));
                    assert_eq!(out.receipt.markings, vec!["pii.contact".to_owned()]);
                } else {
                    assert_eq!(res.err().ok_or("denied")?.status, 403, "{lbl}");
                }
                let (version, snap) = cell.prepare_read().map_err(rerr)?;
                let (uid, snapshot) = (who.user_id.as_str(), Arc::clone(&snap));
                let acc = super::policy::LocalObjectAccess { snapshot, host: h, version };
                let out = super::policy::with_authority(Some(who), &cell.policies, &snap, || {
                        let pg = ol::get_object_links(h, &sq, Some(uid), "demo.Item", "child", &lp, &acc)?;
                        use crate::object_review::get_object_findings;
                        let f = get_object_findings(h, &sq, Some(uid), "demo.Item", "parent", &acc)?;
                        let (mut s1, mut s2) = (None, None);
                        let nb = crate::inbox::neighbors((h, &acc, uid), &prow, &mut s1)?;
                        let flt = ol::VisibleLinkFilter::default();
                        let target = ("demo.Item", "parent");
                        let vis = ol::visible_links_touching((h, &acc, uid), target, dir, 64, &mut s2, flt)?;
                        Ok::<_, Refusal>((pg, f, nb, vis))
                });
                let (pg, f, (nb, ev, _), vis) = out.map_err(rerr)?;
                let hf = f.evidence.iter().any(|e| e.id == "child");
                let he = ev.iter().any(|r| r.id == "child");
                let hv = vis.items.iter().any(|l| l.source.id == "child");
                let page = (pg.items.len(), f.evidence.len(), hf);
                let links = (nb.is_none(), he, vis.items.len(), vis.has_more, hv);
                assert_eq!(page, (exp_l, if rev { 65 } else { 64 }, rev), "{lbl}");
                assert_eq!(links, (rev, rev, 64, rev, rev), "{lbl}");
                if let Some(rows) = nb {
                    assert_eq!(rows.len(), 64, "{lbl}");
                    assert!(rows.iter().all(|r| r.id != "child"), "{lbl}");
                }
            }
            Ok(())
        };
        check().expect("boundary law");
    }
}
#[rustfmt::skip]
#[test]
fn oracle_access_eval_matches_cedar_pdp_across_rule_matrix() -> TestResult {
    use norn_kernel::authz::{
        self as az, AccessRequest as AR, ActorKind as AK, AttrValue as AV, Binding as Bi,
        CapabilityGrant as CG, PdpDecision as PD, ResourceInput as RI, ScopeKey as SK,
        UnboundProfile as UP, VerifiedPrincipal as VP, cedar_projection as cp,
    };
    let (up, rev) = ("demo.item.upsert", "norn.reveal");
    let mut ent = sample_entity_json();
    let ps = ent["payload"]["objectType"]["properties"]
        .as_array_mut()
        .ok_or("p")?;
    ps.push(json!({"id":"active","type":{"kind":"boolean"}}));
    let act_j = sample_action_json(Some("demo.item.access.policy"));
    let ir_v = json!({"accessVersion":"0.1","policyId":"demo.item.access","rules":[
        {"ruleId":"r_mem","actions":[up],"resourceType":"demo.Item","scope":{"dimensions":["org","environment"]},"allOf":[{"role":{"anyOf":["member"]}},{"resource":{"name":"priority","op":"ge","value":5}},{"resource":{"name":"tier","op":"eq","value":"gold"}},{"resource":{"name":"active","op":"eq","value":true}}]},
        {"ruleId":"r_aud","actions":[up],"resourceType":"demo.Item","scope":{"dimensions":["org","environment"]},"allOf":[{"role":{"anyOf":["auditor"]}},{"resource":{"name":"priority","op":"lt","value":0}},{"resource":{"name":"tier","op":"ne","value":"blocked"}}]},
        {"ruleId":"r_rev","actions":[rev],"resourceType":"norn.Marking","scope":{"dimensions":["org","environment"]},"allOf":[{"role":{"anyOf":["cleared"]}},{"marking":{"anyOf":["pii.contact"]}}]}
    ]});
    let ir: AccessIr = serde_json::from_value(ir_v)?;
    let canon = serde_json::to_string(&json!([ent, act_j, policy_artifact_json(&ir)?]))?;
    let snap = PolicySnapshot::from_canonical_set(&canon).map_err(rerr)?;
    let ot: norn_ir::ObjectTypeDef = serde_json::from_value(ent["payload"]["objectType"].clone())?;
    let act: norn_ir::ActionRoot = serde_json::from_value(act_j["payload"].clone())?;
    let proj = cp::project_cedar_schema_with_catalog(std::slice::from_ref(&ot), &[], &[], &[act]);
    let host_s = cp::project_host_access_schema(&[ot]);
    let schema = az::AuthzSchema::from_projected_cedarschema_fragments(&[&proj.schema, &host_s])?;
    let sk = |o: &str| SK {
        org: o.into(),
        environment: Some("dev".into()),
        tenant: None,
        workspace: None,
        business_unit: None,
    };
    let (home, other, cs) = (sk("org_demo"), sk("org_other"), demo_scope());
    let caps = vec![up.into(), rev.into()];
    let mk_g = |s| CG {
        subject_id: "u1".into(),
        actor_kind: AK::User,
        agent_session_id: None,
        scope: Some(s),
        capabilities: caps.clone(),
        binding: None,
    };
    let pdp = az::Pdp::new(
        az::compile_all_projected(&schema, &[ir], &proj)?,
        &[mk_g(home.clone()), mk_g(other.clone())],
    )?;
    let omap: BTreeMap<String, String> = [("orgId", "org_other"), ("environmentId", "dev")].map(|(k, v)| (k.into(), v.into())).into();
    let req = |pr: &VP, s: &SK, op: &str, attributes, u| AR::new(pr, Some(s.clone()), op, op, RI { object_type: "demo.Item".into(), id: "i1".into(), scope: home.clone(), attributes }, BTreeMap::new(), Bi::Unbound(u));
    let (mut sa, mut sd, mut ra, mut rd) = (false, false, false, false);
    for role in ["member", "auditor", "viewer", "cleared"] {
        let (who, pr) = (actor("u1", &[role]), VP::new("u1", AK::User, None, vec![role.into()], BTreeMap::new()));
        for (rsk, rmap) in [(&home, demo_scope_map()), (&other, omap.clone())] {
            for (p, t, a) in [(5_i64, "gold", true), (4, "gold", true), (5, "silver", true), (5, "gold", false), (-1, "ok", false), (-1, "blocked", false)] {
                let vals = RuntimeObject::from([("item_id".into(), "i1".into()), ("tier".into(), t.into()), ("priority".into(), p.into()), ("active".into(), RuntimeValue::Bool(a))]);
                let st = super::access_eval::EvalStage::Kernel { cell_scope: &cs, request_scope: &rmap, target_type: "demo.Item", target_values: Some(&vals) };
                let loc = snap.authorize_action(&who, up, &st).is_ok();
                let at = BTreeMap::from([("item_id".into(), AV::String("i1".into())), ("tier".into(), AV::String(t.into())), ("priority".into(), AV::Long(p)), ("active".into(), AV::Bool(a))]);
                let ced = pdp.decide(&req(&pr, rsk, up, at, UP::HostedAction)) == PD::Allow;
                assert_eq!(loc, ced, "role={role} org={} p={p} t={t} a={a}", rsk.org);
                (sa, sd) = (sa || loc, sd || !loc);
            }
        }
        let rq = req(&pr, &home, rev, BTreeMap::new(), UP::MarkingDecision);
        for m in ["pii.contact", "pii.other"] {
            let (loc, ced) = (snap.authorize_reveal(&who, m, &cs), pdp.decide_marking(&rq, m, rev) == PD::Allow);
            assert_eq!(loc, ced, "role={role} m={m}");
            (ra, rd) = (ra || loc, rd || !loc);
        }
    }
    assert!(sa && sd && ra && rd);
    Ok(())
}

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(6))]
    #[test]
    fn synchronous_rule_narrowed_slice_preserves_unmarked_lineage(generated in "law_[a-z]{4,10}") {
        let check = || -> Result<(), Box<dyn std::error::Error>> {
            for (include_secret, expect_blind_ok) in [(false, true), (true, false)] {
                let (insp_props, insp_req) = if include_secret { (r#"{"id":{"type":"string"},"status":{"type":"string"},"secret":{"type":"string"}}"#, r#"["id","status","secret"]"#) } else { (r#"{"id":{"type":"string"},"status":{"type":"string"}}"#, r#"["id","status"]"#) };
                let sc = r#""scope":{"orgId":"org_demo","environmentId":"dev"},"provenance":{"source":"authoring_sdk"},"irVersion":"0.1","namespace":"demo","version":"0.1.0","lifecycle":"draft""#;
                let bundle = format!(concat!(
                        r#"[{{"artifactId":"demo.markings","kind":"entity","name":"M",{sc},"dependencies":[],"payload":{{"entityVersion":"2.0","markings":[{{"id":"sec","label":"S","severity":"high","category":"confidential","mask":{{"kind":"redacted"}}}}]}}}},"#,
                        r#"{{"artifactId":"demo.Acct.entity","kind":"entity","name":"A",{sc},"dependencies":[],"payload":{{"entityVersion":"2.0","objectType":{{"name":"demo.Acct","properties":[{{"id":"id","type":{{"kind":"text"}}}},{{"id":"bal","type":{{"kind":"integer"}}}},{{"id":"shift_status","type":{{"kind":"enum","values":[{{"value":"counted"}},{{"value":"closed"}}]}},"default":"counted"}}],"identity":[{{"name":"primary","properties":["id"]}}],"lifecycles":[{{"property":"shift_status","initial":["counted"],"terminal":[],"transitions":[{{"id":"close","from":["counted"],"to":"closed"}},{{"id":"reopen","from":["closed"],"to":"counted"}}]}}]}}}}}},"#,
                        r#"{{"artifactId":"demo.Insp.entity","kind":"entity","name":"I",{sc},"dependencies":[{{"artifactId":"demo.markings","version":"0.1.0","kind":"entity","required":true}}],"payload":{{"entityVersion":"2.0","objectType":{{"name":"demo.Insp","properties":[{{"id":"id","type":{{"kind":"text"}}}},{{"id":"status","type":{{"kind":"enum","values":[{{"value":"reconciled"}},{{"value":"closed"}}]}},"default":"reconciled"}},{{"id":"secret","type":{{"kind":"text"}},"markings":["sec"]}}],"identity":[{{"name":"primary","properties":["id"]}}],"lifecycles":[{{"property":"status","initial":["reconciled"],"terminal":["closed"],"transitions":[{{"id":"close","from":["reconciled"],"to":"closed"}}]}}]}}}}}},"#,
                        r#"{{"artifactId":"demo.close.rule","kind":"rule","name":"R",{sc},"dependencies":[{{"artifactId":"demo.Acct.entity","version":"0.1.0","kind":"entity","required":true}},{{"artifactId":"demo.Insp.entity","version":"0.1.0","kind":"entity","required":true}}],"payload":{{"ruleVersion":"2.0","ruleId":"demo.close.rule","contract":"decide","scopeRequired":["orgId","environmentId"],"inputSchema":{{"type":"object","additionalProperties":false,"required":["slice","event"],"properties":{{"slice":{{"type":"object","additionalProperties":false,"required":["acct","insp"],"properties":{{"acct":{{"type":"object","additionalProperties":false,"required":["id","shift_status"],"properties":{{"id":{{"type":"string"}},"shift_status":{{"type":"string"}}}}}},"insp":{{"type":"object","additionalProperties":false,"required":{insp_req},"properties":{insp_props}}}}}}},"event":{{"type":"object","additionalProperties":false,"required":["input","actor","operationId"],"properties":{{"actor":{{"type":"string"}},"operationId":{{"type":"string"}},"input":{{"type":"object","additionalProperties":false,"required":["id","acct_id"],"properties":{{"id":{{"type":"string"}},"acct_id":{{"type":"string"}}}}}}}}}}}}}},"outputSchema":{{"type":"object","additionalProperties":false,"required":["facts","commands","timers"],"properties":{{"facts":{{"type":"array","items":{{"type":"object","additionalProperties":false,"required":["op","objectType","key","lifecycle","transition"],"properties":{{"op":{{"type":"string","enum":["transition"]}},"objectType":{{"type":"string","enum":["demo.Acct"]}},"key":{{"type":"string"}},"lifecycle":{{"type":"string","enum":["shift_status"]}},"transition":{{"type":"string","enum":["close"]}}}}}}}},"commands":{{"type":"array","items":{{"type":"object","additionalProperties":false,"properties":{{}}}}}},"timers":{{"type":"array","items":{{"type":"object","additionalProperties":false,"properties":{{}}}}}}}}}},"graph":{{"contentType":"application/vnd.gorules.decision","nodes":[{{"id":"in","name":"in","type":"inputNode"}},{{"id":"d","name":"d","type":"decisionTableNode","content":{{"hitPolicy":"first","inputs":[{{"id":"c","name":"c","type":"expression"}}],"outputs":[{{"id":"f","field":"facts","name":"f"}},{{"id":"cm","field":"commands","name":"cm"}},{{"id":"t","field":"timers","name":"t"}}],"rules":[{{"_id":"r0","f":{{"params":[],"body":{{"lets":[{{"id":0,"ty":{{"kind":"text","maxBytes":64}},"op":{{"kind":"const","value":{{"kind":"text","value":"transition"}}}}}},{{"id":1,"ty":{{"kind":"text","maxBytes":64}},"op":{{"kind":"const","value":{{"kind":"text","value":"demo.Acct"}}}}}},{{"id":2,"ty":{{"kind":"text","maxBytes":256}},"op":{{"kind":"read","path":{{"alias":"slice","hops":["acct"],"property":"id"}}}}}},{{"id":3,"ty":{{"kind":"text","maxBytes":64}},"op":{{"kind":"const","value":{{"kind":"text","value":"shift_status"}}}}}},{{"id":4,"ty":{{"kind":"text","maxBytes":64}},"op":{{"kind":"const","value":{{"kind":"text","value":"close"}}}}}},{{"id":5,"ty":{{"kind":"record","members":{{"key":{{"kind":"text","maxBytes":256}},"lifecycle":{{"kind":"text","maxBytes":64}},"objectType":{{"kind":"text","maxBytes":64}},"op":{{"kind":"text","maxBytes":64}},"transition":{{"kind":"text","maxBytes":64}}}}}},"op":{{"kind":"record","fields":{{"key":2,"lifecycle":3,"objectType":1,"op":0,"transition":4}}}}}},{{"id":6,"ty":{{"kind":"list","elem":{{"kind":"record","members":{{"key":{{"kind":"text","maxBytes":256}},"lifecycle":{{"kind":"text","maxBytes":64}},"objectType":{{"kind":"text","maxBytes":64}},"op":{{"kind":"text","maxBytes":64}},"transition":{{"kind":"text","maxBytes":64}}}}}},"maxLen":1}},"op":{{"kind":"list","items":[5]}}}}],"result":6}}}},"cm":{{"params":[],"body":{{"lets":[{{"id":0,"ty":{{"kind":"list","elem":{{"kind":"text","maxBytes":16}},"maxLen":0}},"op":{{"kind":"list","items":[]}}}}],"result":0}}}},"t":{{"params":[],"body":{{"lets":[{{"id":0,"ty":{{"kind":"list","elem":{{"kind":"text","maxBytes":16}},"maxLen":0}},"op":{{"kind":"list","items":[]}}}}],"result":0}}}}}}]}}}},{{"id":"out","name":"out","type":"outputNode"}}],"edges":[{{"id":"e0","sourceId":"in","targetId":"d"}},{{"id":"e1","sourceId":"d","targetId":"out"}}]}}}}}}]"#
                    ), sc = sc, insp_req = insp_req, insp_props = insp_props);
                let pd = r#"{"artifactId":"demo.access.policy","version":"0.1.0","kind":"policy","required":true}"#;
                let access_and_actions = format!(concat!(
                        r#"[{{"artifactId":"demo.access.policy","kind":"policy","name":"P",{sc},"dependencies":[],"payload":{{"accessVersion":"0.1","policyId":"demo.access","rules":[{{"ruleId":"s_acct","actions":["norn.read.slice"],"resourceType":"demo.Acct","scope":{{"dimensions":["org","environment"]}},"allOf":[{{"role":{{"anyOf":["reconciler","cashier"]}}}}]}},{{"ruleId":"r_acct","actions":["norn.read"],"resourceType":"demo.Acct","scope":{{"dimensions":["org","environment"]}},"allOf":[{{"role":{{"anyOf":["reconciler"]}}}},{{"resource":{{"name":"shift_status","op":"eq","value":"closed"}}}}]}},{{"ruleId":"s_insp","actions":["norn.read.slice","norn.read"],"resourceType":"demo.Insp","scope":{{"dimensions":["org","environment"]}},"allOf":[{{"role":{{"anyOf":["reconciler"]}}}}]}},{{"ruleId":"r_rev","actions":["norn.reveal"],"resourceType":"norn.Marking","scope":{{"dimensions":["org","environment"]}},"allOf":[{{"role":{{"anyOf":["reconciler"]}}}},{{"marking":{{"anyOf":["sec"]}}}}]}},{{"ruleId":"a_sa","actions":["demo.seed_acct"],"resourceType":"demo.Acct","scope":{{"dimensions":["org","environment"]}},"allOf":[{{"role":{{"anyOf":["reconciler"]}}}}]}},{{"ruleId":"a_si","actions":["demo.seed_insp"],"resourceType":"demo.Insp","scope":{{"dimensions":["org","environment"]}},"allOf":[{{"role":{{"anyOf":["reconciler"]}}}}]}},{{"ruleId":"a_ca","actions":["demo.close"],"resourceType":"demo.Acct","scope":{{"dimensions":["org","environment"]}},"allOf":[{{"role":{{"anyOf":["reconciler"]}}}}]}},{{"ruleId":"a_ci","actions":["demo.close"],"resourceType":"demo.Insp","scope":{{"dimensions":["org","environment"]}},"allOf":[{{"role":{{"anyOf":["reconciler"]}}}}]}},{{"ruleId":"a_ns","actions":["demo.next_shift"],"resourceType":"demo.Acct","scope":{{"dimensions":["org","environment"]}},"allOf":[{{"role":{{"anyOf":["cashier"]}}}}]}}]}}}},"#,
                        r#"{{"artifactId":"demo.seed_acct.action","kind":"action","name":"SA",{sc},"dependencies":[{{"artifactId":"demo.Acct.entity","version":"0.1.0","kind":"entity","required":true}},{pd}],"payload":{{"actionId":"demo.seed_acct","title":"SA","scopeRequired":["orgId","environmentId"],"idempotent":true,"ledgered":true,"inputSchema":{{"type":"object","additionalProperties":false,"required":["id","bal"],"properties":{{"id":{{"type":"string"}},"bal":{{"type":"integer"}}}}}},"outputSchema":{{"type":"object","additionalProperties":false,"required":["id"],"properties":{{"id":{{"type":"string"}}}}}},"writes":[{{"entityKind":"demo.Acct","change":"created"}}],"effectProgram":{{"kind":"upsert_input_object","objectKind":"demo.Acct","objectIdField":"id","entityArtifactId":"demo.Acct.entity","entityArtifactVersion":"0.1.0","writeMode":{{"kind":"create_only"}}}},"access":{{"artifactId":"demo.access.policy","version":"0.1.0"}}}}}},"#,
                        r#"{{"artifactId":"demo.seed_insp.action","kind":"action","name":"SI",{sc},"dependencies":[{{"artifactId":"demo.Insp.entity","version":"0.1.0","kind":"entity","required":true}},{pd}],"payload":{{"actionId":"demo.seed_insp","title":"SI","scopeRequired":["orgId","environmentId"],"idempotent":true,"ledgered":true,"inputSchema":{{"type":"object","additionalProperties":false,"required":["id","secret"],"properties":{{"id":{{"type":"string"}},"secret":{{"type":"string"}}}}}},"outputSchema":{{"type":"object","additionalProperties":false,"required":["id"],"properties":{{"id":{{"type":"string"}}}}}},"writes":[{{"entityKind":"demo.Insp","change":"created"}}],"effectProgram":{{"kind":"upsert_input_object","objectKind":"demo.Insp","objectIdField":"id","entityArtifactId":"demo.Insp.entity","entityArtifactVersion":"0.1.0","writeMode":{{"kind":"create_only"}}}},"access":{{"artifactId":"demo.access.policy","version":"0.1.0"}}}}}},"#,
                        r#"{{"artifactId":"demo.close.action","kind":"action","name":"C",{sc},"dependencies":[{{"artifactId":"demo.Acct.entity","version":"0.1.0","kind":"entity","required":true}},{{"artifactId":"demo.Insp.entity","version":"0.1.0","kind":"entity","required":true}},{{"artifactId":"demo.close.rule","version":"0.1.0","kind":"rule","required":true}},{pd}],"payload":{{"actionId":"demo.close","title":"C","scopeRequired":["orgId","environmentId"],"idempotent":true,"ledgered":true,"inputSchema":{{"type":"object","additionalProperties":false,"required":["id","acct_id"],"properties":{{"id":{{"type":"string"}},"acct_id":{{"type":"string"}}}}}},"outputSchema":{{"type":"object","additionalProperties":false,"required":["id"],"properties":{{"id":{{"type":"string"}}}}}},"slice":[{{"name":"acct","objectType":"demo.Acct","key":{{"property":{{"from":"input","property":"acct_id"}}}}}},{{"name":"insp","objectType":"demo.Insp","key":{{"property":{{"from":"input","property":"id"}}}}}}],"preconditions":[{{"params":[],"body":{{"lets":[{{"id":0,"ty":{{"kind":"enum","values":["closed","counted"]}},"op":{{"kind":"read","path":{{"alias":"slice","hops":["acct"],"property":"shift_status"}}}}}},{{"id":1,"ty":{{"kind":"enum","values":["closed","counted"]}},"op":{{"kind":"const","value":{{"kind":"enum","value":"counted"}}}}}},{{"id":2,"ty":{{"kind":"bool"}},"op":{{"kind":"bin","fun":"eq","lhs":0,"rhs":1}}}},{{"id":3,"ty":{{"kind":"enum","values":["closed","reconciled"]}},"op":{{"kind":"read","path":{{"alias":"slice","hops":["insp"],"property":"status"}}}}}},{{"id":4,"ty":{{"kind":"enum","values":["closed","reconciled"]}},"op":{{"kind":"const","value":{{"kind":"enum","value":"reconciled"}}}}}},{{"id":5,"ty":{{"kind":"bool"}},"op":{{"kind":"bin","fun":"eq","lhs":3,"rhs":4}}}},{{"id":6,"ty":{{"kind":"bool"}},"op":{{"kind":"bin","fun":"and","lhs":2,"rhs":5}}}}],"result":6}}}}],"writes":[{{"entityKind":"demo.Insp","change":"modified"}},{{"entityKind":"demo.Acct","change":"modified"}}],"effectProgram":{{"kind":"fire_transition","objectKind":"demo.Insp","objectIdField":"id","entityArtifactId":"demo.Insp.entity","entityArtifactVersion":"0.1.0","lifecycle":"status","transition":"close"}},"synchronousRule":{{"artifactId":"demo.close.rule","version":"0.1.0"}},"access":{{"artifactId":"demo.access.policy","version":"0.1.0"}}}}}},"#,
                        r#"{{"artifactId":"demo.next_shift.action","kind":"action","name":"N",{sc},"dependencies":[{{"artifactId":"demo.Acct.entity","version":"0.1.0","kind":"entity","required":true}},{pd}],"payload":{{"actionId":"demo.next_shift","title":"N","scopeRequired":["orgId","environmentId"],"idempotent":true,"ledgered":true,"inputSchema":{{"type":"object","additionalProperties":false,"required":["id"],"properties":{{"id":{{"type":"string"}}}}}},"outputSchema":{{"type":"object","additionalProperties":false,"required":["id"],"properties":{{"id":{{"type":"string"}}}}}},"slice":[{{"name":"acct","objectType":"demo.Acct","key":{{"property":{{"from":"input","property":"id"}}}}}}],"preconditions":[{{"params":[],"body":{{"lets":[{{"id":0,"ty":{{"kind":"enum","values":["closed","counted"]}},"op":{{"kind":"read","path":{{"alias":"slice","hops":["acct"],"property":"shift_status"}}}}}},{{"id":1,"ty":{{"kind":"enum","values":["closed","counted"]}},"op":{{"kind":"const","value":{{"kind":"enum","value":"closed"}}}}}},{{"id":2,"ty":{{"kind":"bool"}},"op":{{"kind":"bin","fun":"eq","lhs":0,"rhs":1}}}}],"result":2}}}}],"writes":[{{"entityKind":"demo.Acct","change":"modified"}}],"effectProgram":{{"kind":"fire_transition","objectKind":"demo.Acct","objectIdField":"id","entityArtifactId":"demo.Acct.entity","entityArtifactVersion":"0.1.0","lifecycle":"shift_status","transition":"reopen"}},"access":{{"artifactId":"demo.access.policy","version":"0.1.0"}}}}}}]"#
                    ), sc = sc, pd = pd);
                let mut raw: Vec<Box<RawValue>> = serde_json::from_str(&bundle)?;
                raw.extend(serde_json::from_str::<Vec<Box<RawValue>>>(&access_and_actions)?);
                let packs = LocalCellPacks { base_artifacts: &[], app_artifacts: &raw };
                let cell = LocalCell::open_in_memory(demo_scope(), DEFAULT_LOCAL_CLOCK_MS, &packs).map_err(rerr)?;
                let (rec, cash, q) = (actor(generated.as_str(), &["reconciler"]), actor("c1", &["cashier"]), ActionQuery { org_id: Some("org_demo".into()), environment_id: Some("dev".into()), version: None });
                cell.call_action(&q, Some(&rec), "demo.seed_acct", r#"{"input":{"id":"t1","bal":42},"idempotencyKey":"k1"}"#).map_err(rerr)?;
                cell.call_action(&q, Some(&rec), "demo.seed_insp", r#"{"input":{"id":"i1","secret":"top"},"idempotencyKey":"k2"}"#).map_err(rerr)?;
                cell.call_action(&q, Some(&rec), "demo.close", r#"{"input":{"id":"i1","acct_id":"t1"},"idempotencyKey":"k3"}"#).map_err(rerr)?;
                let acct = cell.get_object(&scope_query(), Some(&rec), "demo.Acct", "t1").map_err(rerr)?;
                assert!(serde_json::to_string(&acct)?.contains("\"bal\":42"));
                let blind = cell.call_action(&q, Some(&cash), "demo.next_shift", r#"{"input":{"id":"t1"},"idempotencyKey":"k4"}"#);
                assert_eq!(blind.is_ok(), expect_blind_ok, "include_secret={include_secret}: {blind:?}");
            }
            Ok(())
        };
        check().expect("boundary law");
    }
    #[test]
    fn reference_eligibility_and_read_decisions(generated in "law_[a-z]{4,10}") {
        let check = || -> TestResult {
            #[derive(serde::Deserialize)]
            struct Case {
                name: String,
                rules: Vec<AccessRule>,
                target: Option<String>,
                eligible: bool,
                direct: [bool; 2],
                slice: [bool; 2],
            }
            let mut act = sample_action_json(None);
            act["payload"]["sliceReadPolicy"] = json!("explicit_grant");
            let (mut child, sub) = subtype(&act);
            child["payload"]["objectType"]["implements"] = json!(["demo.Tagged"]);
            let pl = json!({"entityVersion":"2.0","interface":{"name":"demo.Tagged","properties":[{"id":"tier","type":{"kind":"text"}}]}});
            let tag = demo_artifact("demo.Tagged.interface", "entity", "Tagged", &pl);
            let action = |a: &Value| serde_json::from_value(a["payload"].clone());
            let actions = [action(&act)?, action(&sub)?];
            let who = actor(generated.as_str(), &["member"]);
            let raw = include_str!("../../tests/fixtures/reference_reads.json");
            let cases: Vec<Case> = serde_json::from_str(raw)?;
            assert_eq!(cases.len(), 12);
            for case in cases {
                let name = case.name;
                let policy = item_policy(case.rules)?;
                let canon = json!([sample_entity_json(), tag, child, act, sub, policy]).to_string();
                let snap = PolicySnapshot::from_canonical_set(&canon).map_err(rerr)?;
                let pinned = snap.for_revision((1, "installed".into()), Some(1));
                for action in &actions {
                    assert!(!snap.supports_reference_lineage(action));
                    let eligible = pinned.supports_reference_lineage(action);
                    assert_eq!(eligible, case.eligible, "{name}");
                }
                let target_type = case.target.as_deref().unwrap_or("demo.Item");
                for (i, tier) in [(0, "gold"), (1, "silver")] {
                    let values = RuntimeObject::from([("tier".into(), tier.into())]);
                    let stage = super::access_eval::EvalStage::Read {
                        scope: &demo_scope(),
                        target_type,
                        target_values: Some(&values),
                        relations: None,
                    };
                    let direct = pinned.authorize_read(&who, target_type, &stage).ok();
                    let slice = pinned.authorize_slice_read(&who, target_type, &stage).ok();
                    assert_eq!(direct, case.direct[i].then_some(true), "{name} {tier}");
                    assert_eq!(slice, case.slice[i].then_some(true), "{name} {tier}");
                }
            }
            Ok(())
        };
        check().expect("boundary law");
    }
}
