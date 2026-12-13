//! PRINCIPAL-INPUT-1: the shared catalog, the PDP-decided
//! `holdsRole` and the fail-closed resolver.

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::RuntimeValue;
use norn_ir::access::{AccessIr, PrincipalAttributeCatalog, ScopeDimension};
use norn_ir::rule::PrincipalInputDeclaration;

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
            actor_kind: who.actor_kind,
            agent_session_id: who.agent_session_id.clone(),
            ..grant(&who.subject_id, scope(org), &[HOLDS_ROLE_ACTION])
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
    crate::check_property(["user:rana", "user:omar", "user:kim"], |subject| {
        let reviewer = principal(subject, ActorKind::User, &["reviewer", "member"]);
        let resolved = resolve(&reviewer, "org_demo", &Delegation::Direct).expect("resolved");
        assert_eq!(
            resolved,
            BTreeMap::from([
                ("isReviewer".to_owned(), RuntimeValue::Bool(true)),
                ("reviewsHere".to_owned(), RuntimeValue::Bool(true)),
                ("editorRoles".to_owned(), strings(&["reviewer"])),
                ("subject".to_owned(), RuntimeValue::String(subject.into())),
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
    });
}

#[test]
fn principal_inputs_unavailable_duplicates_and_holds_role_edge_cases_fail_closed() {
    crate::check_property(["user:rana", "user:omar", "user:kim"], |subject| {
        let reviewer = principal(subject, ActorKind::User, &["reviewer"]);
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

        let holds_grant =
            |subject_id: &str| grant(subject_id, scope("org_demo"), &[HOLDS_ROLE_ACTION]);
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
            .pdp(&[holds_grant(&reviewer.subject_id)])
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
        assert!(empty_policy.pdp(&[holds_grant("*")]).is_err());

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
    });
}
