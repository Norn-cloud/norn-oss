use std::collections::{BTreeMap, BTreeSet};

use norn_ir::RuntimeValue;
use norn_ir::access::{AccessIr, PrincipalAttributeCatalog, ScopeDimension};
use norn_ir::rule::PrincipalInputDeclaration;

use norn_testkit::hegel::{Hegel, Settings, generators as gs};
use serde_json::{Value, json};

use crate::tests::{grant, scope_key};
use crate::{
    ActorKind, AttrValue, CapabilityGrant, Delegation, HOLDS_ROLE_ACTION, HoldsRolePdp,
    HoldsRolePolicy, PrincipalContext, PrincipalInput, ScopeKey, holds_role_keys,
    principal_attribute_catalog, resolve_principal_inputs, scope_dimensions,
};

fn scope(org: &str) -> ScopeKey {
    scope_key(org, None, Some("dev"))
}

fn access(entries: &Value) -> AccessIr {
    serde_json::from_value(json!({
        "accessVersion": "0.1", "policyId": "review.access", "rules": [],
        "principalCatalog": entries
    }))
    .expect("access policy")
}

fn catalog() -> PrincipalAttributeCatalog {
    let entries = json!([
        {"name": "reviewer", "type": "bool", "source": {"kind": "role"}},
        {"name": "editors", "type": "stringSet",
         "source": {"kind": "roleProfile", "roles": ["reviewer", "publisher"]}},
        {"name": "id", "type": "string", "source": {"kind": "attribute"}},
        {"name": "level", "type": "long", "source": {"kind": "attribute"}},
        {"name": "regions", "type": "stringSet", "source": {"kind": "attribute"}}
    ]);
    principal_attribute_catalog(&[access(&entries)], &BTreeMap::new()).expect("catalog")
}

fn inputs(declared: Value) -> Vec<PrincipalInputDeclaration> {
    serde_json::from_value(declared).expect("principal inputs")
}

fn declared() -> Vec<PrincipalInputDeclaration> {
    inputs(json!([
        {"name": "isReviewer", "kind": {"holdsRole": {"role": "reviewer", "at": "resource"}}},
        {"name": "reviewsHere", "kind": {"holdsRole": {"role": "reviewer", "at": ["org", "environment"]}}},
        {"name": "editorRoles", "kind": {"roleProfile": {"profile": "editors"}}},
        {"name": "subject", "kind": {"attribute": {"name": "id"}}},
        {"name": "level", "kind": {"attribute": {"name": "level"}}},
        {"name": "regions", "kind": {"attribute": {"name": "regions"}}}
    ]))
}

fn pdp(who: &PrincipalInput, org: &str, declared: &[PrincipalInputDeclaration]) -> HoldsRolePdp {
    let keys = holds_role_keys(&catalog(), declared, &scope_dimensions(&scope(org)));
    HoldsRolePolicy::compile(&keys)
        .expect("holdsRole policy")
        .pdp(&[CapabilityGrant {
            actor_kind: who.actor_kind,
            agent_session_id: who.agent_session_id.clone(),
            ..grant(&who.subject_id, scope(org), &[HOLDS_ROLE_ACTION])
        }])
        .expect("pdp")
}

fn strings<'a>(values: impl IntoIterator<Item = &'a str>) -> RuntimeValue {
    let values: BTreeSet<&str> = values.into_iter().collect();
    RuntimeValue::Array(
        values
            .into_iter()
            .map(|value| RuntimeValue::String(value.to_owned()))
            .collect(),
    )
}

#[test]
fn principal_inputs_resolve_by_scope_role_and_delegation() {
    Hegel::new(|tc| {
        let flag = || tc.draw(gs::booleans());
        let kind = if flag() { ActorKind::User } else { ActorKind::Agent };
        let subject = format!("{}:{}", kind.as_str(), tc.draw(gs::integers::<u32>()));
        let roles: Vec<&str> = ["reviewer", "publisher", "member"].into_iter().filter(|_| flag()).collect();
        let regions: Vec<&str> = ["north", "east", "south"].into_iter().filter(|_| flag()).collect();
        let level = tc.draw(gs::integers::<i64>());
        let stray = tc.draw(gs::integers::<i64>().min_value(1_000_000));
        let id = [None, Some(AttrValue::String(subject.clone())), Some(AttrValue::Long(stray))]
            [tc.draw(gs::integers::<usize>().max_value(2))].clone();
        let region_set = regions.iter().map(|region| AttrValue::String((*region).to_owned()));
        let attributes = [("level", Some(AttrValue::Long(level))), ("regions", Some(AttrValue::Set(region_set.collect()))), ("id", id.clone())];
        let who = PrincipalInput {
            subject_id: subject.clone(),
            actor_kind: kind,
            agent_session_id: (kind == ActorKind::Agent).then(|| "session-1".to_owned()),
            roles: roles.iter().map(|role| (*role).to_owned()).collect(),
            attributes: attributes.into_iter().filter_map(|(name, value)| Some((name.to_owned(), value?))).collect(),
        };
        let (home, delegated, full_keys, pdp_home) = (flag(), flag(), flag(), flag());
        let declared = declared();
        let (request_scope, subject_scope) = (scope("org_demo"), scope(["org_other", "org_demo"][usize::from(home)]));
        let delegation = if delegated { Delegation::Biscuit("token".to_owned()) } else { Delegation::Direct };
        let context = PrincipalContext { principal: &who, request_scope: &request_scope, subject_scope: &subject_scope, delegation: &delegation };
        let granted = pdp(&who, ["org_other", "org_demo"][usize::from(pdp_home)], &declared[if full_keys { 0 } else { 3 }..]);
        let decided = !delegated && full_keys && pdp_home;
        let reviewer = roles.contains(&"reviewer");
        let held = |name: &str| {
            let profile = roles.iter().copied().filter(|role| ["reviewer", "publisher"].contains(role));
            [("isReviewer", RuntimeValue::Bool(reviewer && home)), ("reviewsHere", RuntimeValue::Bool(reviewer)), ("editorRoles", strings(profile))]
                .into_iter().find(|(input, _)| *input == name).map(|(_, value)| value).filter(|_| decided)
        };
        let mapped = |name: &str| match (name, &id) {
            ("subject", Some(AttrValue::String(text))) => Some(RuntimeValue::String(text.clone())),
            ("level", _) => Some(RuntimeValue::Number(level.into())),
            ("regions", _) => Some(strings(regions.iter().copied())),
            _ => None,
        };
        for from in 0..=declared.len() {
            let mut expected = BTreeMap::new();
            let mut refused = None;
            for input in &declared[from..] {
                if let Some(value) = held(&input.name).or_else(|| mapped(&input.name)) {
                    expected.insert(input.name.clone(), value);
                } else {
                    refused = Some(input.name.clone());
                    break;
                }
            }
            let found = resolve_principal_inputs(&catalog(), &granted, &context, &declared[from..]);
            match refused {
                Some(name) => {
                    let error = found.expect_err("unavailable");
                    assert_eq!(error.input, name);
                    assert!(!error.to_string().contains(&stray.to_string()));
                }
                None => assert_eq!(found.expect("resolved"), expected),
            }
        }
        let resolve_one = |pdp: &HoldsRolePdp, declared: Value| {
            resolve_principal_inputs(&catalog(), pdp, &context, &inputs(declared)).map_err(|refused| refused.input)
        };
        let owner = json!([{"name": "isOwner", "kind": {"holdsRole": {"role": "owner", "at": "resource"}}}]);
        assert_eq!(resolve_one(&granted, owner), Err("isOwner".to_owned()));
        let at = json!(["org", "tenant"]);
        let tenant = json!([{"name": "inTenant", "kind": {"holdsRole": {"role": "reviewer", "at": at}}}]);
        let keys = holds_role_keys(&catalog(), &inputs(tenant.clone()), &scope_dimensions(&request_scope));
        let pair = ("reviewer".to_owned(), vec![ScopeDimension::Org, ScopeDimension::Tenant]);
        assert_eq!(keys, BTreeSet::from([pair]));
        let tenant_pdp = pdp(&who, "org_demo", &inputs(tenant.clone()));
        let in_tenant = resolve_one(&tenant_pdp, tenant).map(|resolved| resolved["inTenant"].clone());
        assert_eq!(in_tenant.is_ok(), !delegated);
        assert_ne!(in_tenant, Ok(RuntimeValue::Bool(true)));
        let dims: Vec<ScopeDimension> = tc.draw(gs::vecs(gs::booleans()).max_size(4)).into_iter()
            .map(|org| if org { ScopeDimension::Org } else { ScopeDimension::Environment }).collect();
        let canonical = dims.contains(&ScopeDimension::Org) && dims.contains(&ScopeDimension::Environment);
        let wildcard = flag();
        let grantee = if wildcard { "*" } else { &subject };
        let holds_grant = CapabilityGrant { actor_kind: kind, agent_session_id: who.agent_session_id.clone(), ..grant(grantee, scope("org_demo"), &[HOLDS_ROLE_ACTION]) };
        let empty = HoldsRolePolicy::compile(&BTreeSet::new()).expect("empty");
        assert_eq!(empty.pdp(std::slice::from_ref(&holds_grant)).is_err(), wildcard);
        let has_org = dims.contains(&ScopeDimension::Org);
        let policy = HoldsRolePolicy::compile(&BTreeSet::from([("reviewer".to_owned(), dims)]));
        assert_eq!(policy.is_ok(), has_org);
        let one = json!([{"name": "isReviewer", "kind": {"holdsRole": {"role": "reviewer", "at": "resource"}}}]);
        let Ok(role_pdp) = policy.and_then(|policy| policy.pdp(&[holds_grant])) else { return assert!(wildcard || !has_org) };
        assert!(!wildcard);
        let expected = (canonical && !delegated).then_some(RuntimeValue::Bool(reviewer && home));
        assert_eq!(resolve_one(&role_pdp, one).ok().map(|resolved| resolved["isReviewer"].clone()), expected);
        let dup = json!([{"name": "dup", "kind": {"attribute": {"name": "level"}}}, {"name": "dup", "kind": {"attribute": {"name": "level"}}}]);
        assert_eq!(resolve_one(&role_pdp, dup), Err("dup".to_owned()));
    })
    .settings(Settings::new().test_cases(96))
    .run();
}
