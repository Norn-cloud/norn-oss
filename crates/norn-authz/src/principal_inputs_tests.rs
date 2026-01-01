//! PRINCIPAL-INPUT-1 (#1091): the shared catalog, the PDP-decided
//! `holdsRole` and the fail-closed resolver.

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::RuntimeValue;
use norn_ir::access::{AccessIr, PrincipalAttributeCatalog, ScopeDimension};
use norn_ir::rule::PrincipalInputDeclaration;
use norn_projections::CedarPrincipalAttribute;
use serde_json::{Value, json};

use crate::{
    ActorKind, AttrValue, AuthzCode, CapabilityGrant, Delegation, HOLDS_ROLE_ACTION, HoldsRolePdp,
    HoldsRolePolicy, PrincipalContext, PrincipalInput, ScopeKey, admit_principal_catalog,
    holds_role_keys, principal_attribute_catalog, resolve_principal_inputs, scope_dimensions,
};

fn scope(org: &str) -> ScopeKey {
    ScopeKey {
        org: org.to_owned(),
        tenant: None,
        workspace: None,
        environment: Some("dev".to_owned()),
        business_unit: None,
    }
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

fn principal(subject: &str, kind: ActorKind, roles: &[&str]) -> PrincipalInput {
    PrincipalInput {
        subject_id: subject.to_owned(),
        actor_kind: kind,
        agent_session_id: (kind == ActorKind::Agent).then(|| "session-1".to_owned()),
        roles: roles.iter().map(|role| (*role).to_owned()).collect(),
        attributes: BTreeMap::from([
            ("id".to_owned(), AttrValue::String(subject.to_owned())),
            ("level".to_owned(), AttrValue::Long(3)),
            (
                "regions".to_owned(),
                AttrValue::Set(vec![
                    AttrValue::String("north".to_owned()),
                    AttrValue::String("east".to_owned()),
                ]),
            ),
        ]),
    }
}

fn pdp(who: &PrincipalInput, org: &str, declared: &[PrincipalInputDeclaration]) -> HoldsRolePdp {
    let keys = holds_role_keys(&catalog(), declared, &scope_dimensions(&scope(org)));
    HoldsRolePolicy::compile(&keys)
        .expect("holdsRole policy")
        .pdp(&[CapabilityGrant {
            subject_id: who.subject_id.clone(),
            actor_kind: who.actor_kind,
            agent_session_id: who.agent_session_id.clone(),
            scope: Some(scope(org)),
            capabilities: vec![HOLDS_ROLE_ACTION.to_owned()],
            binding: None,
        }])
        .expect("pdp")
}

fn resolve(
    who: &PrincipalInput,
    subject_org: &str,
    delegation: &Delegation,
) -> Result<BTreeMap<String, RuntimeValue>, String> {
    let declared = declared();
    let request_scope = scope("org_demo");
    let subject_scope = scope(subject_org);
    resolve_principal_inputs(
        &catalog(),
        &pdp(who, "org_demo", &declared),
        &PrincipalContext {
            principal: who,
            request_scope: &request_scope,
            subject_scope: &subject_scope,
            delegation,
        },
        &declared,
    )
    .map_err(|unavailable| unavailable.input)
}

fn strings(values: &[&str]) -> RuntimeValue {
    RuntimeValue::Array(
        values
            .iter()
            .map(|value| RuntimeValue::String((*value).to_owned()))
            .collect(),
    )
}

#[test]
fn principal_inputs_resolve_by_scope_role_and_delegation() {
    let reviewer = principal("user:rana", ActorKind::User, &["reviewer", "member"]);
    let resolved = resolve(&reviewer, "org_demo", &Delegation::Direct).expect("resolved");
    assert_eq!(
        resolved,
        BTreeMap::from([
            ("isReviewer".to_owned(), RuntimeValue::Bool(true)),
            ("reviewsHere".to_owned(), RuntimeValue::Bool(true)),
            ("editorRoles".to_owned(), strings(&["reviewer"])),
            (
                "subject".to_owned(),
                RuntimeValue::String("user:rana".into())
            ),
            ("level".to_owned(), RuntimeValue::Number(3_i64.into())),
            ("regions".to_owned(), strings(&["east", "north"])),
        ])
    );

    let member = principal("user:omar", ActorKind::User, &["member"]);
    let resolved = resolve(&member, "org_demo", &Delegation::Direct).expect("resolved");
    assert_eq!(resolved["isReviewer"], RuntimeValue::Bool(false));
    assert_eq!(resolved["editorRoles"], strings(&[]));
    assert_eq!(
        resolved["subject"],
        RuntimeValue::String("user:omar".into())
    );

    let cross_scope = resolve(&reviewer, "org_other", &Delegation::Direct).expect("resolved");
    assert_eq!(cross_scope["isReviewer"], RuntimeValue::Bool(false));
    assert_eq!(cross_scope["reviewsHere"], RuntimeValue::Bool(true));

    let agent = principal("agent:drafter", ActorKind::Agent, &["member"]);
    let agent_resolved = resolve(&agent, "org_demo", &Delegation::Direct).expect("resolved");
    assert_eq!(agent_resolved["isReviewer"], RuntimeValue::Bool(false));
    assert_eq!(agent_resolved["editorRoles"], strings(&[]));
    assert_eq!(
        agent_resolved["subject"],
        RuntimeValue::String("agent:drafter".into())
    );
    let token = Delegation::Biscuit("token".to_owned());
    assert_eq!(
        resolve(&agent, "org_demo", &token),
        Err("isReviewer".to_owned())
    );

    let tenant_declared = inputs(json!([
        {"name": "inTenant", "kind": {"holdsRole": {"role": "reviewer", "at": ["org", "tenant"]}}}
    ]));
    let keys = holds_role_keys(
        &catalog(),
        &tenant_declared,
        &scope_dimensions(&scope("org_demo")),
    );
    assert_eq!(
        keys.into_iter().collect::<Vec<_>>(),
        [(
            "reviewer".to_owned(),
            vec![ScopeDimension::Org, ScopeDimension::Tenant]
        )]
    );
    let request_scope = scope("org_demo");
    let missing_dim = resolve_principal_inputs(
        &catalog(),
        &pdp(&reviewer, "org_demo", &tenant_declared),
        &PrincipalContext {
            principal: &reviewer,
            request_scope: &request_scope,
            subject_scope: &request_scope,
            delegation: &Delegation::Direct,
        },
        &tenant_declared,
    )
    .expect("resolved");
    assert_eq!(missing_dim["inTenant"], RuntimeValue::Bool(false));
}

#[test]
fn principal_inputs_unavailable_duplicates_and_holds_role_edge_cases_fail_closed() {
    let reviewer = principal("user:rana", ActorKind::User, &["reviewer"]);
    let declared = declared();
    let request_scope = scope("org_demo");
    let context = PrincipalContext {
        principal: &reviewer,
        request_scope: &request_scope,
        subject_scope: &request_scope,
        delegation: &Delegation::Direct,
    };
    for bad_pdp in [
        pdp(&reviewer, "org_other", &declared),
        pdp(&reviewer, "org_demo", &declared[3..]),
    ] {
        let refused = resolve_principal_inputs(&catalog(), &bad_pdp, &context, &declared)
            .expect_err("unavailable");
        assert_eq!(refused.input, "isReviewer");
    }

    let granted = pdp(&reviewer, "org_demo", &declared);
    for attributes in [
        BTreeMap::new(),
        BTreeMap::from([("id".to_owned(), AttrValue::Long(41_772))]),
    ] {
        let mut unmapped = reviewer.clone();
        unmapped.attributes = attributes;
        let ctx = PrincipalContext {
            principal: &unmapped,
            ..context
        };
        let refused = resolve_principal_inputs(&catalog(), &granted, &ctx, &declared[3..])
            .expect_err("unavailable");
        assert_eq!(refused.input, "subject");
        assert!(!refused.to_string().contains("41772"));
    }

    let unknown = inputs(json!([
        {"name": "isOwner", "kind": {"holdsRole": {"role": "owner", "at": "resource"}}}
    ]));
    assert_eq!(
        resolve_principal_inputs(&catalog(), &granted, &context, &unknown)
            .expect_err("unavailable")
            .input,
        "isOwner"
    );

    let grant = |subject_id: &str| CapabilityGrant {
        subject_id: subject_id.to_owned(),
        actor_kind: ActorKind::User,
        agent_session_id: None,
        scope: Some(scope("org_demo")),
        capabilities: vec![HOLDS_ROLE_ACTION.to_owned()],
        binding: None,
    };
    let unsorted = BTreeSet::from([(
        "reviewer".to_owned(),
        vec![
            ScopeDimension::Environment,
            ScopeDimension::Org,
            ScopeDimension::Org,
        ],
    )]);
    let role_pdp = HoldsRolePolicy::compile(&unsorted)
        .expect("unsorted keys canonicalize")
        .pdp(&[grant(&reviewer.subject_id)])
        .expect("pdp");
    let one = inputs(json!([
        {"name": "isReviewer", "kind": {"holdsRole": {"role": "reviewer", "at": "resource"}}}
    ]));
    assert_eq!(
        resolve_principal_inputs(&catalog(), &role_pdp, &context, &one)
            .expect("canonicalized holdsRole resolves")["isReviewer"],
        RuntimeValue::Bool(true)
    );
    let empty_policy = HoldsRolePolicy::compile(&BTreeSet::new()).expect("empty");
    assert!(empty_policy.pdp(&[grant("*")]).is_err());

    let dup = inputs(json!([
        {"name": "dup", "kind": {"attribute": {"name": "id"}}},
        {"name": "dup", "kind": {"attribute": {"name": "level"}}}
    ]));
    assert_eq!(
        resolve_principal_inputs(&catalog(), &role_pdp, &context, &dup)
            .expect_err("duplicate input names must fail closed")
            .input,
        "dup"
    );
}

#[test]
fn principal_catalog_admission_agrees_with_access_rules_and_refuses_conflicts_or_reserved() {
    let declared =
        json!([{"name": "department", "type": "string", "source": {"kind": "attribute"}}]);
    let agreeing = BTreeMap::from([("department".to_owned(), CedarPrincipalAttribute::String)]);
    assert!(
        principal_attribute_catalog(&[access(&declared)], &agreeing)
            .expect("one catalog")
            .get("department")
            .is_some()
    );
    let disagreeing =
        BTreeMap::from([("department".to_owned(), CedarPrincipalAttribute::StringSet)]);
    assert!(
        principal_attribute_catalog(&[access(&declared)], &disagreeing)
            .expect_err("one name, two types")
            .has(AuthzCode::AccessPrincipalConflict)
    );
    let other = json!([{"name": "department", "type": "long", "source": {"kind": "attribute"}}]);
    assert!(
        principal_attribute_catalog(&[access(&declared), access(&other)], &BTreeMap::new())
            .expect_err("conflicting declarations")
            .has(AuthzCode::AccessPrincipalConflict)
    );
    assert!(
        principal_attribute_catalog(&[access(&declared), access(&declared)], &BTreeMap::new())
            .is_ok()
    );

    for invalid in [
        json!([{"name": "reviewer", "type": "long", "source": {"kind": "role"}}]),
        json!([{"name": "cost-centre", "type": "string", "source": {"kind": "attribute"}}]),
    ] {
        assert!(
            principal_attribute_catalog(&[access(&invalid)], &BTreeMap::new())
                .expect_err("invalid entry")
                .has(AuthzCode::AccessNameInvalid)
        );
    }
    for reserved in [
        "scope",
        "represents",
        "acted_by",
        "entitlement_kinds",
        "entitlement_roles",
        "entitlement_groups",
    ] {
        let entry = json!([{"name": reserved, "type": "string", "source": {"kind": "attribute"}}]);
        let error = principal_attribute_catalog(&[access(&entry)], &BTreeMap::new())
            .expect_err("reserved principal attribute must be refused");
        assert!(
            error.has(AuthzCode::AccessPrincipalReserved),
            "{reserved}: {error}"
        );
    }

    let object_type: norn_ir::ObjectTypeDef = serde_json::from_value(json!({
        "name": "review.Document",
        "properties": [{"id": "owner", "type": {"kind": "text"}}]
    }))
    .expect("object type");
    let admit = |catalog: Value| {
        let doc: AccessIr = serde_json::from_value(json!({
            "accessVersion": "0.1", "policyId": "review.access",
            "rules": [{"ruleId": "owners", "actions": ["review.approve"],
                "resourceType": "review.Document", "scope": {"dimensions": ["org"]},
                "allOf": [{"resource": {"name": "owner", "op": "eq",
                    "value": {"principalAttribute": "id"}}}]}],
            "principalCatalog": catalog
        }))
        .expect("access policy");
        admit_principal_catalog(&[doc], std::slice::from_ref(&object_type), &[], &[])
    };
    assert!(
        admit(json!([{"name": "id", "type": "string", "source": {"kind": "attribute"}}]))
            .expect("the declared type is the inferred one")
            .get("id")
            .is_some()
    );
    assert!(
        admit(json!([{"name": "id", "type": "long", "source": {"kind": "attribute"}}]))
            .expect_err("id is used as a string")
            .has(AuthzCode::AccessPrincipalConflict)
    );
    assert!(
        admit(json!([{"name": "cost-center", "type": "string", "source": {"kind": "attribute"}}]))
            .expect_err("not an identifier")
            .has(AuthzCode::AccessNameInvalid)
    );
}
