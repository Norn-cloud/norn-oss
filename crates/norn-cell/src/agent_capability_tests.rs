//! Unit tests for Ring-0 capability-closed agent step enforcement
//! ([`norn_kernel::agent_capability`]).

use std::collections::{BTreeMap, BTreeSet};

use norn_checker::tool_effect::Effect as ToolEffect;
use norn_kernel::agent_capability::{
    AgentCapabilityKind, AgentCapabilityRefusal, AgentInvocationRequest,
    AgentStepCapabilityManifest, ArtifactSliceKind, ConnectorEffectGate, HiddenActingPrincipal,
    HumanRatificationToken, PhaseIsolationMode, authorize_agent_invocation,
};

fn set(items: &[&str]) -> BTreeSet<String> {
    items.iter().map(|item| (*item).to_owned()).collect()
}

fn req(capability: AgentCapabilityKind, target: &str) -> AgentInvocationRequest {
    AgentInvocationRequest {
        capability,
        target: target.to_owned(),
        artifact_slice: None,
        prompt_supplied_fields: BTreeMap::new(),
        human_ratification: None,
        connector_effect: None,
    }
}

fn fixture() -> (AgentStepCapabilityManifest, HiddenActingPrincipal) {
    (
        AgentStepCapabilityManifest {
            step_id: "step-triage".to_owned(),
            allowed_actions: set(&["invoice.approve", "invoice.wire_funds"]),
            allowed_views: set(&["invoice.summary_slice"]),
            allowed_connectors: set(&["bank.transfer"]),
            allowed_subflows: set(&["subflow.audit"]),
            phase_isolation: PhaseIsolationMode::Synthesize,
            delegated_ai_session: true,
            require_human_signoff_for_actions: set(&["invoice.wire_funds"]),
        },
        HiddenActingPrincipal {
            org_id: "org-1".to_owned(),
            tenant_id: "tenant-a".to_owned(),
            environment_id: "prod".to_owned(),
            actor_id: "user-42".to_owned(),
            roles: set(&["analyst"]),
            session_id: "sess-99".to_owned(),
            delegated_by_agent: true,
        },
    )
}

#[test]
fn enforces_capability_closure_and_anti_spoofing() -> Result<(), Box<dyn std::error::Error>> {
    let (manifest, acting) = fixture();
    assert_eq!(manifest.manifest_digest()?.len(), 64);

    let mut ok_req = req(AgentCapabilityKind::Action, "invoice.approve");
    ok_req
        .prompt_supplied_fields
        .insert("invoiceId".to_owned(), "inv-1".to_owned());
    let allowed = authorize_agent_invocation(&manifest, &acting, &ok_req)?;
    assert_eq!(allowed.acting, acting);
    assert_eq!(allowed.invocation_digest.len(), 64);

    for (cap, target) in [
        (AgentCapabilityKind::Action, "invoice.delete"),
        (AgentCapabilityKind::View, "salary.table"),
        (AgentCapabilityKind::Connector, "email.send"),
        (AgentCapabilityKind::Subflow, "subflow.admin"),
    ] {
        assert!(matches!(
            authorize_agent_invocation(&manifest, &acting, &req(cap, target)),
            Err(AgentCapabilityRefusal::CapabilityNotDeclared { .. })
        ));
    }
    for spoof in ["actor_id", "orgId", "roles", "acting.tenant_id"] {
        let mut bad = req(AgentCapabilityKind::Action, "invoice.approve");
        bad.prompt_supplied_fields
            .insert(spoof.to_owned(), "admin".to_owned());
        assert!(matches!(
            authorize_agent_invocation(&manifest, &acting, &bad),
            Err(AgentCapabilityRefusal::PrincipalSpoofAttempt { .. })
        ));
    }
    Ok(())
}

#[test]
fn enforces_human_signoff_phase_isolation_and_attenuation() -> Result<(), Box<dyn std::error::Error>>
{
    let (manifest, acting) = fixture();
    let mut high_risk = req(AgentCapabilityKind::Action, "invoice.wire_funds");
    assert!(matches!(
        authorize_agent_invocation(&manifest, &acting, &high_risk),
        Err(AgentCapabilityRefusal::HumanSignoffRequired { .. })
    ));
    high_risk.human_ratification = Some(HumanRatificationToken {
        approver_actor_id: "cfo-1".to_owned(),
        action_id: "invoice.wire_funds".to_owned(),
        session_id: "sess-99".to_owned(),
        approval_digest: "sha256:approved".to_owned(),
        verified: true,
    });
    assert!(authorize_agent_invocation(&manifest, &acting, &high_risk).is_ok());

    let mut ext = req(AgentCapabilityKind::Connector, "bank.transfer");
    ext.connector_effect = Some(ConnectorEffectGate::from_tool_effect(
        &ToolEffect::Command {
            provider_key: Some("idempotencyKey".to_owned()),
            reconcile: None,
        },
        true,
    ));
    assert!(matches!(
        authorize_agent_invocation(&manifest, &acting, &ext),
        Err(AgentCapabilityRefusal::HumanSignoffRequired { .. })
    ));

    let judge = AgentStepCapabilityManifest {
        phase_isolation: PhaseIsolationMode::ReviewJudge,
        ..manifest
    };
    let mut scratch = req(AgentCapabilityKind::View, "invoice.summary_slice");
    scratch.artifact_slice = Some(ArtifactSliceKind::ProposerScratchpad);
    assert!(matches!(
        authorize_agent_invocation(&judge, &acting, &scratch),
        Err(AgentCapabilityRefusal::PhaseIsolationViolation { .. })
    ));
    scratch.artifact_slice = Some(ArtifactSliceKind::GovernedArtifact);
    assert_eq!(
        authorize_agent_invocation(&judge, &acting, &scratch)?.phase_isolation,
        PhaseIsolationMode::ReviewJudge
    );

    let child = AgentStepCapabilityManifest {
        step_id: "child".to_owned(),
        allowed_actions: set(&["invoice.approve", "invoice.delete"]),
        allowed_views: set(&["invoice.summary_slice"]),
        allowed_connectors: set(&[]),
        allowed_subflows: set(&[]),
        phase_isolation: PhaseIsolationMode::Explore,
        delegated_ai_session: false,
        require_human_signoff_for_actions: set(&[]),
    };
    let att = judge.attenuate_subflow(&child);
    assert_eq!(att.allowed_actions, set(&["invoice.approve"]));
    assert!(att.phase_isolation == PhaseIsolationMode::ReviewJudge && att.delegated_ai_session);
    Ok(())
}
