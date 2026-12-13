//! DIAG-DISCLOSE-1: actual scoped AccessIR/Cedar decisions, never endpoint grants.
#![allow(
    clippy::unwrap_used,
    reason = "policy setup must succeed before refusal assertions"
)]
use super::*;
use crate::scope::demo_scope as scope;
use crate::{authz::DenyAll, scope::CellScope};
use norn_kernel::authz::{
    ActorKind, AuthzSchema, Binding, CapabilityGrant, Delegation, PrincipalInput, ResourceInput,
    UnboundProfile, VerifiedPrincipal,
};
use std::collections::BTreeMap;

fn req(scope: &CellScope) -> RefusalDetailRequest<'_> {
    RefusalDetailRequest {
        scope,
        actor: "principal:operator",
        action_id: "inventory.cycle.receive",
    }
}
fn key() -> ScopeKey {
    ScopeKey {
        org: "org_demo".into(),
        environment: Some("dev".into()),
        tenant: None,
        workspace: None,
        business_unit: None,
    }
}
fn policy() -> norn_ir::access::AccessIr {
    let artifacts: Vec<norn_ir::ArtifactEnvelope> =
        serde_json::from_str(include_str!("../tests/fixtures/refusal-access.json")).unwrap();
    let policy = artifacts.first().unwrap().payload.to_json_value();
    serde_json::from_value(serde_json::to_value(policy).unwrap()).unwrap()
}
fn pdp(capabilities: &[&str], declared: bool) -> Pdp {
    let (entities, host) = include_str!("../tests/fixtures/refusal-access.cedarschema")
        .split_once("\n\n")
        .unwrap();
    let schema = AuthzSchema::from_projected_cedarschema_fragments(&[entities, host]).unwrap();
    let mut policy = policy();
    if !declared {
        policy.rules.clear();
    }
    Pdp::new(
        authz::compile(&schema, &policy).unwrap(),
        &[CapabilityGrant {
            subject_id: "principal:operator".into(),
            actor_kind: ActorKind::User,
            agent_session_id: None,
            scope: Some(key()),
            capabilities: capabilities.iter().map(|s| (*s).into()).collect(),
            binding: None,
        }],
    )
    .unwrap()
}
fn allow_pdp() -> Pdp {
    pdp(&[DISCLOSE_REFUSAL_DETAIL_ACTION], true)
}
/// The trusted mapper's claims, before they are sealed into a request; the
/// mutants below edit one claim each.
struct Claim {
    principal: PrincipalInput,
    scope: ScopeKey,
    capability: String,
    action_id: String,
    resource: ResourceInput,
    context: BTreeMap<String, AttrValue>,
    delegation: Delegation,
}
impl Claim {
    fn build(self) -> authz::AccessRequest {
        authz::AccessRequest::new(
            &VerifiedPrincipal::from_input(self.principal),
            Some(self.scope),
            self.capability,
            self.action_id,
            self.resource,
            self.context,
            Binding::Unbound(UnboundProfile::HostedRead),
        )
        .with_delegation(self.delegation)
    }
}
fn claim(request: &RefusalDetailRequest<'_>) -> Option<Claim> {
    if request.actor != "principal:operator" {
        return None;
    }
    let scope = request.scope.authz_key();
    Some(Claim {
        principal: PrincipalInput {
            subject_id: request.actor.into(),
            actor_kind: ActorKind::User,
            agent_session_id: None,
            roles: vec!["Operator".into()],
            attributes: BTreeMap::new(),
        },
        scope: scope.clone(),
        capability: DISCLOSE_REFUSAL_DETAIL_ACTION.into(),
        action_id: DISCLOSE_REFUSAL_DETAIL_ACTION.into(),
        resource: ResourceInput {
            object_type: REFUSAL_DETAIL_RESOURCE.into(),
            id: request.action_id.into(),
            scope,
            attributes: BTreeMap::new(),
        },
        context: BTreeMap::from([(
            "governedAction".into(),
            AttrValue::String(request.action_id.into()),
        )]),
        delegation: Delegation::Direct,
    })
}
fn claims(request: &RefusalDetailRequest<'_>) -> Option<authz::AccessRequest> {
    claim(request).map(Claim::build)
}
fn refused() -> norn_kernel::Refusal {
    let mut source = norn_kernel::Refusal::new(
        "core.laws.violated",
        norn_kernel::RefusalCategory::Precondition,
        "the proposed quantity violates the retained law",
    );
    source.reason = Some(norn_ir::RefusalReason {
        law: "demo.nonnegative".into(),
        subject: "inventory.CycleHolding/R1".into(),
        values: BTreeMap::from([(
            "quantity".into(),
            norn_ir::RuntimeValue::String("-1.000000".into()),
        )]),
        pin: Some(norn_ir::data_quality::DataQualityRuleRef::Law {
            artifact_id: "demo.quantity.law".into(),
            law_id: "demo.nonnegative".into(),
            version: "a".repeat(64),
        }),
    });
    source
}
proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(6))]
    #[test]
    fn explicit_grant_preserves_the_complete_shared_reason(generated in "private [a-z]{1,20}") {
        let scope = scope();
        let request = req(&scope);
        let authorizer = PdpRefusalAuthorizer::new(DenyAll, allow_pdp(), claims);
        assert!(authorizer.disclose_refusal_detail(&request));
        let mut source = refused();
        source.message.clone_from(&generated);
        let expected = source.reason.clone();
        let actual = project_refusal(&authorizer, &request, source);
        assert_eq!(actual.code, "core.laws.violated");
        assert_eq!(actual.reason.as_deref(), expected.as_ref());
        assert_eq!(actual.explanation, generated);
        for category in [norn_kernel::RefusalCategory::Visibility, norn_kernel::RefusalCategory::Internal] {
            let mut source = refused();
            source.category = category;
            assert!(project_refusal(&authorizer, &request, source).reason.is_none());
        }
    }
}
proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(6))]
    #[test]
    fn absent_capability_policy_role_principal_or_scope_stays_redacted(generated in "law_[a-z]{4,10}") {
        let scope = scope();
        let request = req(&scope);
        assert!(!DenyAll.disclose_refusal_detail(&request));
        for (capabilities, declared) in [(&["norn.read"][..], true), (&[DISCLOSE_REFUSAL_DETAIL_ACTION][..], false)] {
            let authorizer = PdpRefusalAuthorizer::new(DenyAll, pdp(capabilities, declared), claims);
            let actual = project_refusal(&authorizer, &request, refused());
            assert!(actual.reason.is_none());
            assert_eq!(actual.explanation, Refusal::UNPROVEN_DETAIL);
        }
        let authorizer = PdpRefusalAuthorizer::new(DenyAll, allow_pdp(), claims);
        let mut wrong = scope.clone();
        wrong.environment_id = generated.as_str().into();
        for (scope, actor, action_id) in [
            (&wrong, request.actor, request.action_id),
            (&scope, "unknown", request.action_id),
            (&scope, request.actor, "inventory.cycle.sell"),
        ] {
            let bad = RefusalDetailRequest { scope, actor, action_id };
            assert!(!authorizer.disclose_refusal_detail(&bad));
        }
        let viewer = PdpRefusalAuthorizer::new(DenyAll, allow_pdp(), |r: &RefusalDetailRequest<'_>| {
                let mut access = claim(r)?;
                access.principal.roles = vec!["Viewer".into()];
                Some(access.build())
        });
        assert!(!viewer.disclose_refusal_detail(&request));
    }
}
proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(6))]
    #[test]
    fn trusted_mapper_cannot_change_the_bound_identity_action_resource_or_scope(generated in "other_[a-z]{4,10}") {
        let scope = scope();
        let request = req(&scope);
        for field in 0..7 {
            let generated = generated.clone();
            let authorizer = PdpRefusalAuthorizer::new(DenyAll, allow_pdp(), move |r: &RefusalDetailRequest<'_>| {
                    let mut access = claim(r)?;
                    match field {
                        0 => access.principal.subject_id = generated.clone(),
                        1 => access.action_id = "norn.read".into(),
                        2 => access.resource.id = "inventory.cycle.transfer".into(),
                        3 => access.resource.scope.org = generated.clone(),
                        4 => access.context.clear(),
                        5 => access.capability = "norn.read".into(),
                        _ => access.delegation = Delegation::Biscuit("unverified".into()),
                    }
                    Some(access.build())
            });
            assert!(!authorizer.disclose_refusal_detail(&request));
        }
    }
}

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(64))]
    #[test]
    fn generated_foreign_scopes_never_inherit_demo_detail(foreign in "[a-z_]{1,12}") {
        proptest::prop_assume!(foreign != "org_demo");
        let scope = CellScope { org_id: foreign, environment_id: "dev".into() };
        let authorizer = PdpRefusalAuthorizer::new(DenyAll, allow_pdp(), claims);
        proptest::prop_assert!(!authorizer.disclose_refusal_detail(&req(&scope)));
    }
}

/// HOST-READ-1 decisions of the wrapped policy pass through unchanged: the
/// refusal-disclosure wrapper neither grants nor drops data-read capabilities.
#[test]
fn oracle_wrapped_read_decisions_are_the_inner_policy_decisions() {
    use crate::authz::{ReadCapability, ReadRequest};
    struct ValuesOnly;
    impl Authorizer for ValuesOnly {
        fn authorize(&self, request: &AccessRequest<'_>) -> Result<(), Refusal> {
            DenyAll.authorize(request)
        }
        fn read(&self, request: &ReadRequest<'_>) -> Result<(), Refusal> {
            if request.capability == ReadCapability::Values {
                Ok(())
            } else {
                Err(crate::authz::read_denied())
            }
        }
    }
    let scope = scope();
    let access = claims(&req(&scope)).unwrap();
    let wrapped = PdpRefusalAuthorizer::new(ValuesOnly, allow_pdp(), claims);
    for capability in [
        ReadCapability::Population,
        ReadCapability::Values,
        ReadCapability::Sources,
    ] {
        let request = ReadRequest {
            capability,
            access: &access,
        };
        assert_eq!(
            wrapped.read(&request),
            ValuesOnly.read(&request),
            "{capability:?}"
        );
    }
    let val_req = ReadRequest {
        capability: ReadCapability::Values,
        access: &access,
    };
    assert!(wrapped.read(&val_req).is_ok());
}
