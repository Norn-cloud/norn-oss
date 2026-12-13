//! Unit tests for Ring-0 capability-closed agent step enforcement
//! ([`norn_kernel::agent_capability`]).

use std::collections::{BTreeMap, BTreeSet};

use norn_checker::Effect as ToolEffect;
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

proptest::proptest! {
    #[test]
    fn capabilities_are_closed_over_the_hidden_principal(
        target in "undeclared[0-9]+", value in ".{0,32}", prefix in "[a-z]{0,8}[.:/]",
        verified in proptest::bool::ANY, same_session in proptest::bool::ANY, same_action in proptest::bool::ANY,
        grants in proptest::collection::btree_set("invoice\\.[a-z]{1,8}",0..8),
    ) {
        use AgentCapabilityKind::{Action,View,Connector,Subflow};
        let (manifest,acting)=fixture();
        let mut allowed=req(Action,"invoice.approve");
        allowed.prompt_supplied_fields.insert("invoiceId".into(),value.clone());
        let result=authorize_agent_invocation(&manifest,&acting,&allowed);
        assert!(matches!(result,Ok(ref invocation) if invocation.acting==acting));
        for cap in [Action,View,Connector,Subflow] {
            assert!(matches!(authorize_agent_invocation(&manifest,&acting,&req(cap,&target)),Err(AgentCapabilityRefusal::CapabilityNotDeclared{..})));
        }
        for field in ["actor_id","orgId","roles","acting.tenant_id"] {
            for spoof in [field.to_owned(),format!("{prefix} {} ",field.to_uppercase())] {
                let mut bad=req(Action,"invoice.approve");
                bad.prompt_supplied_fields.insert(spoof,value.clone());
                assert!(matches!(authorize_agent_invocation(&manifest,&acting,&bad),Err(AgentCapabilityRefusal::PrincipalSpoofAttempt{..})));
            }
        }
        let mut transfer=req(Connector,"bank.transfer");
        transfer.connector_effect=Some(ConnectorEffectGate::from_tool_effect(&ToolEffect::Command{provider_key:Some("idempotencyKey".into()),reconcile:None},true));
        for mut request in [req(Action,"invoice.wire_funds"),transfer] {
            assert!(matches!(authorize_agent_invocation(&manifest,&acting,&request),Err(AgentCapabilityRefusal::HumanSignoffRequired{..})));
            request.human_ratification=Some(HumanRatificationToken{
                approver_actor_id:"cfo".into(),approval_digest:"sha256:approved".into(),verified,
                session_id:if same_session {acting.session_id.clone()} else {target.clone()},
                action_id:if same_action {request.target.clone()} else {target.clone()},
            });
            assert_eq!(authorize_agent_invocation(&manifest,&acting,&request).is_ok(),verified&&same_session&&same_action);
        }
        let judge=AgentStepCapabilityManifest{phase_isolation:PhaseIsolationMode::ReviewJudge,..manifest};
        let mut view=req(View,"invoice.summary_slice");
        view.artifact_slice=Some(ArtifactSliceKind::ProposerScratchpad);
        assert!(matches!(authorize_agent_invocation(&judge,&acting,&view),Err(AgentCapabilityRefusal::PhaseIsolationViolation{..})));
        view.artifact_slice=Some(ArtifactSliceKind::GovernedArtifact);
        assert!(matches!(authorize_agent_invocation(&judge,&acting,&view),Ok(invocation) if invocation.phase_isolation==PhaseIsolationMode::ReviewJudge));
        let mut child=judge.clone();
        child.phase_isolation=PhaseIsolationMode::Explore;
        child.delegated_ai_session=false;
        child.allowed_actions=grants;
        child.allowed_actions.insert("invoice.approve".into());
        child.allowed_actions.insert(target);
        let attenuated=judge.attenuate_subflow(&child);
        assert_eq!(attenuated.allowed_actions,child.allowed_actions.intersection(&judge.allowed_actions).cloned().collect::<BTreeSet<_>>());
        assert!(attenuated.delegated_ai_session && attenuated.phase_isolation==PhaseIsolationMode::ReviewJudge);
    }
}
