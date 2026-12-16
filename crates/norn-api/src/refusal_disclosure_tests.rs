#![doc = " DIAG-DISCLOSE-1: actual scoped AccessIR/Cedar decisions, never endpoint grants."]
#![allow(
    clippy::unwrap_used,
    reason = "policy setup must succeed before refusal assertions"
)]
use super::*;
use crate::{authz::DenyAll, scope::CellScope};
use hegel::generators as gs;
use norn_kernel::authz::{
    ActorKind, AuthzSchema, Binding, CapabilityGrant, Delegation, PrincipalInput, ResourceInput,
    UnboundProfile, VerifiedPrincipal,
};
use std::collections::BTreeMap;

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
#[doc = " The trusted mapper's claims, before they are sealed into a request; the"]
#[doc = " mutants below edit one claim each."]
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
#[hegel::test(crate::hegel_cases(64))]
fn refusal_detail_discloses_only_the_exact_granted_operator_claim(tc: hegel::TestCase) {
    use norn_kernel::RefusalCategory as K;
    let grant = tc.draw(gs::booleans());
    let declared = tc.draw(gs::booleans());
    let operator = tc.draw(gs::booleans());
    let mutation = tc.draw(crate::ints::<u8>(0, 7));
    let org_id = tc.draw(gs::from_regex("org_demo|[a-z_]{1,12}"));
    let environment_id = tc.draw(gs::from_regex("dev|[a-z]{1,6}"));
    let actor = tc.draw(gs::from_regex("principal:operator|principal:[a-z]{1,8}"));
    let action_id = tc.draw(gs::from_regex(
        "inventory[.]cycle[.](receive|transfer|sell)",
    ));
    let kind = [
        K::Visibility,
        K::Permission,
        K::Precondition,
        K::Conflict,
        K::Invalid,
        K::Limit,
        K::Internal,
    ][tc.draw(crate::ints::<usize>(0, 6))];
    let message = tc.draw(gs::from_regex("[a-z ]{0,20}"));
    let capabilities: &[&str] = if grant {
        &[DISCLOSE_REFUSAL_DETAIL_ACTION]
    } else {
        &["norn.read"]
    };
    let authorizer = PdpRefusalAuthorizer::new(
        DenyAll,
        pdp(capabilities, declared),
        move |r: &RefusalDetailRequest<'_>| {
            let mut access = claim(r)?;
            access.principal.roles = vec![if operator { "Operator" } else { "Viewer" }.into()];
            match mutation {
                0 => access.principal.subject_id = "principal:mutant".into(),
                1 => access.action_id = "norn.read".into(),
                2 => access.resource.id = "inventory.cycle.mutant".into(),
                3 => access.resource.scope.org = "org_mutant".into(),
                4 => access.context.clear(),
                5 => access.capability = "norn.read".into(),
                6 => access.delegation = Delegation::Biscuit("unverified".into()),
                _ => {}
            }
            Some(access.build())
        },
    );
    let disclosed = grant
        && declared
        && operator
        && mutation == 7
        && org_id == "org_demo"
        && environment_id == "dev"
        && actor == "principal:operator"
        && action_id != "inventory.cycle.sell";
    let scope = CellScope {
        org_id,
        environment_id,
    };
    let request = RefusalDetailRequest {
        scope: &scope,
        actor: &actor,
        action_id: &action_id,
    };
    assert_eq!(authorizer.disclose_refusal_detail(&request), disclosed);
    let revealed = disclosed && !matches!(kind, K::Visibility | K::Internal);
    let mut source = refused();
    source.category = kind;
    source.message.clone_from(&message);
    let expected = source.reason.clone();
    let actual = project_refusal(&authorizer, &request, source);
    assert_eq!(actual.code, "core.laws.violated");
    assert_eq!(
        actual.reason.as_deref(),
        expected.as_ref().filter(|_| revealed)
    );
    let explanation = if revealed {
        message.as_str()
    } else {
        Refusal::UNPROVEN_DETAIL
    };
    assert_eq!(actual.explanation, explanation);
}
