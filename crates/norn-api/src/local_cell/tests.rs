use super::access_eval::PolicySnapshot;
use super::{DEFAULT_LOCAL_CLOCK_MS, LocalActor, LocalCell, LocalCellPacks};
use crate::actions::{ActionAnswer, ActionQuery};
use crate::refusal::Refusal;
use crate::scope::{ScopeQuery, demo_scope};
use hegel::generators as gs;
use norn_ir::access::{
    AccessCondition, AccessIr, AccessLiteral, AccessRule, AccessScope, PolicyRoot,
    ResourceCompareOp, ResourceCondition, ResourceOperand, RoleCondition, ScopeDimension,
};
use norn_ir::{ObjectTypeName, RuntimeObject, RuntimeValue};
use serde_json::value::RawValue;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::error::Error;
#[cfg(feature = "scenario-harness")]
#[path = "evidence_tests.rs"]
mod evidence_tests;
#[cfg(kernel_trace)]
use std::sync::Arc;
type TestResult<T = ()> = Result<T, Box<dyn Error>>;
fn rerr(r: Refusal) -> String {
    let detail = format!("{r:?}");
    let Refusal { code, message, .. } = r;
    format!("{code}: {message} {detail}")
}
fn actor(id: &str, roles: &[&str]) -> LocalActor {
    LocalActor::new(id, roles.iter().map(|&r| r.into()).collect())
}
fn call_in(
    c: &LocalCell,
    a: &LocalActor,
    act: &str,
    k: &str,
    inp: Value,
) -> Result<ActionAnswer, Refusal> {
    let mut body = json!({"idempotencyKey": k});
    body["input"] = inp;
    let ScopeQuery {
        org_id,
        environment_id,
    } = scope_query();
    let query = ActionQuery {
        org_id,
        environment_id,
        version: None,
    };
    c.call_action(&query, Some(a), act, &body.to_string())
}
fn demo_scope_map() -> BTreeMap<String, String> {
    [("orgId", "org_demo"), ("environmentId", "dev")]
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .into()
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
fn read_rule(roles: &[&str], res: Option<(&str, AccessLiteral)>) -> AccessRule {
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
    AccessRule {
        rule_id: "read".into(),
        actions: vec!["norn.read".into()],
        resource_type: ObjectTypeName("demo.Item".into()),
        scope: AccessScope {
            dimensions: vec![ScopeDimension::Org, ScopeDimension::Environment],
        },
        all_of,
    }
}
fn scope_query() -> ScopeQuery {
    let cell = demo_scope();
    ScopeQuery {
        org_id: Some(cell.org_id),
        environment_id: Some(cell.environment_id),
    }
}
fn open_cell_at(path: Option<&std::path::Path>, documents: &[Value]) -> TestResult<LocalCell> {
    let raw = |d: &Value| RawValue::from_string(d.to_string());
    let app_artifacts = documents.iter().map(raw).collect::<Result<Vec<_>, _>>()?;
    let packs = LocalCellPacks {
        base_artifacts: &[],
        app_artifacts: &app_artifacts,
    };
    let opened = match path {
        Some(db) => LocalCell::open_file(db, demo_scope(), DEFAULT_LOCAL_CLOCK_MS, &packs),
        None => LocalCell::open_in_memory(demo_scope(), DEFAULT_LOCAL_CLOCK_MS, &packs),
    };
    Ok(opened.map_err(rerr)?)
}
fn open_cell(documents: &[Value]) -> TestResult<LocalCell> {
    open_cell_at(None, documents)
}
fn roles_in(mask: u8, names: &[&'static str]) -> Vec<&'static str> {
    names
        .iter()
        .copied()
        .zip(0_u32..)
        .filter(|&(_, bit)| mask.checked_shr(bit).is_some_and(|m| m & 1 == 1))
        .map(|(role, _)| role)
        .collect()
}
#[hegel::test(crate::hegel_cases(12))]
fn declared_object_reads_match_the_role_and_resource_grant_model(tc: hegel::TestCase) {
    let all = ["member", "manager", "viewer", "admin", "auditor"];
    let granted = roles_in(tc.draw(crate::ints::<u8>(1, 31)), &all);
    let held = roles_in(tc.draw(crate::ints::<u8>(0, 31)), &all);
    let limit = tc.draw(gs::optional(crate::ints::<i64>(0, 2)));
    let priority = tc.draw(crate::ints::<i64>(0, 2));
    let check = || -> TestResult {
        let cond = limit.map(|l| ("priority", AccessLiteral::Long(l)));
        let ir = AccessIr::with_rules("demo.item.access", vec![read_rule(&granted, cond)]);
        let docs = [
            sample_entity_json(),
            sample_action_json(None),
            policy_artifact_json(&ir)?,
        ];
        let cell = open_cell(&docs)?;
        let inp = json!({"item_id":"seeded-row","tier":"gold","priority":priority});
        let writer = actor("writer", &["member"]);
        call_in(&cell, &writer, "demo.item.upsert", "seed", inp).map_err(rerr)?;
        let (sq, reader) = (scope_query(), actor("reader", &held));
        let role_ok = held.iter().any(|r| granted.contains(r));
        let visible = role_ok && limit.is_none_or(|l| l == priority);
        let model = format!("{granted:?} {held:?} {limit:?} {priority}");
        let get = |id| cell.get_object(&sq, Some(&reader), "demo.Item", id);
        assert_eq!(get("seeded-row").is_ok(), visible, "{model}");
        let qp = crate::object_query::ObjectQueryParams::default();
        let list = cell.query_objects(&sq, Some(&reader), "demo.Item", &qp);
        assert_eq!(list.is_ok(), role_ok, "{model}");
        if let Ok(page) = list {
            let shown = serde_json::to_string(&page)?.contains("seeded-row");
            assert_eq!(shown, visible, "{model}");
        }
        if role_ok && !visible {
            let hidden = serde_json::to_string(&get("seeded-row").err().ok_or("hidden")?)?;
            let absent = serde_json::to_string(&get("absent-row").err().ok_or("absent")?)?;
            assert_eq!(hidden, absent, "{model}");
        }
        Ok(())
    };
    check().expect("read grant model");
}
#[hegel::test(crate::hegel_cases(32))]
fn access_eval_matches_cedar_pdp(tc: hegel::TestCase) {
    access_eval_matches_cedar(&tc).expect("cedar oracle");
}
type CedarFixture = (
    PolicySnapshot,
    norn_kernel::authz::Pdp,
    [norn_kernel::authz::ScopeKey; 2],
);
fn cedar_fixture(up: &str, rev: &str) -> TestResult<CedarFixture> {
    use norn_kernel::authz::{
        self as az, ActorKind as AK, CapabilityGrant as CG, ScopeKey as SK, cedar_projection as cp,
    };
    let mut ent = sample_entity_json();
    ent["payload"]["objectType"]["properties"]
        .as_array_mut()
        .ok_or("p")?
        .push(json!({"id":"active","type":{"kind":"boolean"}}));
    let act_j = sample_action_json(Some("demo.item.access.policy"));
    let ir_v = json!({"accessVersion":"0.1","policyId":"demo.item.access","rules":[
        {"ruleId":"r_mem","actions":[up],"resourceType":"demo.Item","scope":{"dimensions":["org","environment"]},"allOf":[{"role":{"anyOf":["member"]}},{"resource":{"name":"priority","op":"ge","value":5}},{"resource":{"name":"tier","op":"eq","value":"gold"}},{"resource":{"name":"active","op":"eq","value":true}}]},
        {"ruleId":"r_aud","actions":[up],"resourceType":"demo.Item","scope":{"dimensions":["org","environment"]},"allOf":[{"role":{"anyOf":["auditor"]}},{"resource":{"name":"priority","op":"lt","value":0}},{"resource":{"name":"tier","op":"ne","value":"blocked"}}]},
        {"ruleId":"r_rev","actions":[rev],"resourceType":"norn.Marking","scope":{"dimensions":["org","environment"]},"allOf":[{"role":{"anyOf":["cleared"]}},{"marking":{"anyOf":["pii.contact"]}}]}
    ]});
    let ir: AccessIr = serde_json::from_value(ir_v)?;
    let canon = json!([ent, act_j, policy_artifact_json(&ir)?]).to_string();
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
    let [home, other] = [sk("org_demo"), sk("org_other")];
    let mk_g = |s| CG {
        subject_id: "u1".into(),
        actor_kind: AK::User,
        agent_session_id: None,
        scope: Some(s),
        capabilities: vec![up.into(), rev.into()],
        binding: None,
    };
    let compiled = az::compile_all_projected(&schema, &[ir], &proj)?;
    let pdp = az::Pdp::new(compiled, &[mk_g(home.clone()), mk_g(other.clone())])?;
    Ok((snap, pdp, [home, other]))
}
fn access_eval_matches_cedar(tc: &hegel::TestCase) -> TestResult {
    use norn_kernel::authz::{
        ActorKind as AK, AttrValue as AV, Binding as Bi, PdpDecision as PD, ResourceInput as RI,
        ScopeKey as SK, UnboundProfile as UP, VerifiedPrincipal as VP,
    };
    let (up, rev) = ("demo.item.upsert", "norn.reveal");
    let (snap, pdp, [home, other]) = cedar_fixture(up, rev)?;
    let cs = demo_scope();
    let omap: BTreeMap<String, String> = [("orgId", "org_other"), ("environmentId", "dev")]
        .map(|(k, v)| (k.into(), v.into()))
        .into();
    let role = tc.draw(gs::from_regex("member|auditor|viewer|cleared|[a-z]{1,6}"));
    let who = actor("u1", &[role.as_str()]);
    let pr = VP::new("u1", AK::User, None, vec![role.clone()], BTreeMap::new());
    let (rsk, rmap) = if tc.draw(gs::booleans()) {
        (&home, demo_scope_map())
    } else {
        (&other, omap)
    };
    let p = tc.draw(crate::ints::<i64>(-3, 8));
    let t = tc.draw(gs::from_regex("gold|silver|ok|blocked|[a-z]{1,6}"));
    let a = tc.draw(gs::booleans());
    let vals = RuntimeObject::from([
        ("item_id".into(), "i1".into()),
        ("tier".into(), t.as_str().into()),
        ("priority".into(), p.into()),
        ("active".into(), RuntimeValue::Bool(a)),
    ]);
    let st = super::access_eval::EvalStage::Kernel {
        cell_scope: &cs,
        request_scope: &rmap,
        target_type: "demo.Item",
        target_values: Some(&vals),
    };
    let loc = snap.authorize_action(&who, up, &st).is_ok();
    let at = BTreeMap::from([
        ("item_id".into(), AV::String("i1".into())),
        ("tier".into(), AV::String(t.clone())),
        ("priority".into(), AV::Long(p)),
        ("active".into(), AV::Bool(a)),
    ]);
    let req = |s: &SK, op: &str, attributes, u| {
        let res = RI {
            object_type: "demo.Item".into(),
            id: "i1".into(),
            scope: home.clone(),
            attributes,
        };
        norn_kernel::authz::AccessRequest::new(
            &pr,
            Some(s.clone()),
            op,
            op,
            res,
            BTreeMap::new(),
            Bi::Unbound(u),
        )
    };
    let ced = pdp.decide(&req(rsk, up, at, UP::HostedAction)) == PD::Allow;
    assert_eq!(loc, ced, "role={role} org={} p={p} t={t} a={a}", rsk.org);
    let rq = req(&home, rev, BTreeMap::new(), UP::MarkingDecision);
    let m = tc.draw(gs::from_regex(
        "pii[.](contact|other)|[a-z]{1,6}[.][a-z]{1,6}",
    ));
    let local = snap.authorize_reveal(&who, &m, &cs);
    assert_eq!(
        local,
        pdp.decide_marking(&rq, &m, rev) == PD::Allow,
        "role={role} m={m}"
    );
    Ok(())
}
#[cfg(kernel_trace)]
#[path = "../../../../verification/kernel-v2/drivers/visibility.rs"]
mod visibility_trace;
#[cfg(kernel_trace)]
fn reveal_documents() -> TestResult<Vec<Value>> {
    let mut entity = sample_entity_json();
    let mut catalog = entity.clone();
    catalog["artifactId"] = json!("demo.labels.entity");
    catalog["payload"] = json!({"entityVersion":"2.0","markings":[{
        "id":"pii.contact","label":"Contact","category":"contact","severity":"high","mask":{"kind":"redacted"}}]});
    let object = &mut entity["payload"]["objectType"];
    object["properties"] = json!([
        {"id":"item_id","type":{"kind":"text"}},{"id":"active","type":{"kind":"boolean"}},
        {"id":"email","type":{"kind":"text"},"constraints":{"nullable":true},"markings":["pii.contact"]},
        {"id":"parent_id","type":{"kind":"text"},"constraints":{"nullable":true}},
        {"id":"score","type":{"kind":"integer"},"constraints":{"nullable":true}},
        {"id":"status","default":"open","type":{"kind":"enum","values":[{"value":"open"},{"value":"linked"}]}}]);
    object["links"] =
        json!([{"id":"parent","target":"demo.Item","cardinality":{"from":"many","to":"one"}}]);
    object["implements"] = json!(["norn.SourceEvidence"]);
    object["lifecycles"] = json!([{"property":"status","initial":["open"],"terminal":["linked"],"transitions":[{"id":"attach","from":["open"],"to":"linked"}],"endings":[{"state":"linked","outcome":"completed"}]}]);
    let mut docs = vec![entity, catalog];
    for (name, mode, change) in [
        ("seed", "create_only", "created"),
        ("link", "create_only", "created"),
        ("patch", "update_only", "modified"),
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
        if name == "link" {
            payload["slice"] = json!([{"name":"row","objectType":"demo.Item","key":{"property":{"from":"input","property":"parent_id"}}}]);
            payload["createLinks"] =
                json!([{"link":"parent","targetType":"demo.Item","targetIdField":"parent_id"}]);
        }
        docs.push(action);
    }
    let extra = include_str!("../../tests/fixtures/reveal_link_extra.json");
    docs.extend(serde_json::from_str::<Vec<Value>>(extra)?);
    Ok(docs)
}
