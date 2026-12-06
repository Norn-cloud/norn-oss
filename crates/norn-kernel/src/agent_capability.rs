//! Capability-closed agent step manifests and hidden `Acting` principal
//! runtime enforcement (Ring 0, pure and WASM-compatible).
//!
//! AI agent workflow steps execute inside a strictly closed capability boundary
//! compiled into an [`AgentStepCapabilityManifest`]. Every invocation request
//! is checked by [`authorize_agent_invocation`], which enforces four fail-closed
//! invariants:
//!
//! 1. **Capability closure:** actions, views, connectors, and subflows absent
//!    from the step manifest are refused with
//!    [`AgentCapabilityRefusal::CapabilityNotDeclared`].
//! 2. **Hidden `Acting` principal anti-spoofing:** prompt- or tool-supplied
//!    identity overrides (`actor_id`, `org_id`, `tenant_id`, `roles`, etc.) are
//!    rejected with [`AgentCapabilityRefusal::PrincipalSpoofAttempt`], and the
//!    kernel stamps its immutable [`HiddenActingPrincipal`].
//! 3. **Delegated AI signoff guard:** autonomous sessions cannot invoke
//!    high-risk actions in `require_human_signoff_for_actions` (or escalated
//!    external commands) without a verified [`HumanRatificationToken`].
//! 4. **Phased isolation (`Explore` / `Synthesize` / `ReviewJudge`):**
//!    [`PhaseIsolationMode::ReviewJudge`] steps may read only governed artifact
//!    slices declared in `allowed_views` and are blocked from proposer
//!    scratchpads with [`AgentCapabilityRefusal::PhaseIsolationViolation`].

use std::collections::{BTreeMap, BTreeSet};

use norn_checker::tool_effect::Effect as ToolEffect;
use norn_ir::canonical::{HashProfile, canonical_json_of};
use serde::{Deserialize, Serialize};

const MANIFEST_DIGEST_DOMAIN: &str = "norn.agent-step.manifest/1";
const INVOCATION_DIGEST_DOMAIN: &str = "norn.agent-step.invocation/1";

const FORBIDDEN_PRINCIPAL_KEYS: &[&str] = &[
    "actor",
    "actor_id",
    "actorid",
    "acting",
    "acting_principal",
    "actingprincipal",
    "delegated_by_agent",
    "delegatedbyagent",
    "environment_id",
    "environmentid",
    "org",
    "org_id",
    "orgid",
    "principal",
    "role",
    "roles",
    "session_id",
    "sessionid",
    "tenant",
    "tenant_id",
    "tenantid",
];

/// Workflow phase governing what artifact slices an agent step may read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PhaseIsolationMode {
    /// Independent exploration phase.
    Explore,
    /// Synthesis phase combining prior results into candidate artifacts.
    Synthesize,
    /// Independent review or judge phase restricted strictly to governed
    /// artifact slices declared in `allowed_views`.
    ReviewJudge,
}

/// Static capability-closed manifest compiled for one agent workflow step.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentStepCapabilityManifest {
    /// Stable workflow step identifier.
    pub step_id: String,
    /// Closed set of Norn action identifiers reachable from this step.
    pub allowed_actions: BTreeSet<String>,
    /// Closed set of governed view or read-slice identifiers reachable here.
    pub allowed_views: BTreeSet<String>,
    /// Closed set of external connector bindings reachable from this step.
    pub allowed_connectors: BTreeSet<String>,
    /// Closed set of child subflows reachable from this step.
    pub allowed_subflows: BTreeSet<String>,
    /// Phase isolation regime enforced on reads for this step.
    pub phase_isolation: PhaseIsolationMode,
    /// Whether this step executes inside a delegated AI session policy profile.
    pub delegated_ai_session: bool,
    /// High-risk action identifiers requiring verified human ratification when
    /// invoked autonomously by a delegated AI agent.
    pub require_human_signoff_for_actions: BTreeSet<String>,
}

impl AgentStepCapabilityManifest {
    /// Compute the canonical Norn1 SHA-256 digest of this manifest.
    ///
    /// # Errors
    /// Returns [`AgentCapabilityRefusal::Encoding`] if canonical JSON encoding fails.
    pub fn manifest_digest(&self) -> Result<String, AgentCapabilityRefusal> {
        let bytes = canonical_json_of(&(MANIFEST_DIGEST_DOMAIN, self))
            .map_err(|err| AgentCapabilityRefusal::Encoding(err.to_string()))?;
        Ok(HashProfile::Norn1.hash_canonical_bytes(&bytes))
    }

    /// Derive a transitively attenuated child manifest that can never widen
    /// capabilities beyond this parent manifest.
    #[must_use]
    pub fn attenuate_subflow(&self, child: &Self) -> Self {
        let phase_isolation = match (self.phase_isolation, child.phase_isolation) {
            (PhaseIsolationMode::ReviewJudge, _) | (_, PhaseIsolationMode::ReviewJudge) => {
                PhaseIsolationMode::ReviewJudge
            }
            (PhaseIsolationMode::Synthesize, _) | (_, PhaseIsolationMode::Synthesize) => {
                PhaseIsolationMode::Synthesize
            }
            (PhaseIsolationMode::Explore, PhaseIsolationMode::Explore) => {
                PhaseIsolationMode::Explore
            }
        };
        Self {
            step_id: child.step_id.clone(),
            allowed_actions: self
                .allowed_actions
                .intersection(&child.allowed_actions)
                .cloned()
                .collect(),
            allowed_views: self
                .allowed_views
                .intersection(&child.allowed_views)
                .cloned()
                .collect(),
            allowed_connectors: self
                .allowed_connectors
                .intersection(&child.allowed_connectors)
                .cloned()
                .collect(),
            allowed_subflows: self
                .allowed_subflows
                .intersection(&child.allowed_subflows)
                .cloned()
                .collect(),
            phase_isolation,
            delegated_ai_session: self.delegated_ai_session || child.delegated_ai_session,
            require_human_signoff_for_actions: self
                .require_human_signoff_for_actions
                .union(&child.require_human_signoff_for_actions)
                .cloned()
                .collect(),
        }
    }
}

/// Immutable acting principal bound to the runtime execution context outside
/// any prompt or tool-argument payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HiddenActingPrincipal {
    /// Organization scope identifier.
    pub org_id: String,
    /// Tenant scope identifier.
    pub tenant_id: String,
    /// Runtime environment identifier.
    pub environment_id: String,
    /// Verified acting user or service principal identifier.
    pub actor_id: String,
    /// Effective roles granted by the trusted authorization boundary.
    pub roles: BTreeSet<String>,
    /// Durable run or session identifier binding ratifications.
    pub session_id: String,
    /// Whether this invocation is delegated to an autonomous AI agent.
    pub delegated_by_agent: bool,
}

/// Kind of capability an agent step attempts to invoke.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentCapabilityKind {
    /// A Norn domain action.
    Action,
    /// A governed read view or `norn.read.slice`.
    View,
    /// An external connector binding.
    Connector,
    /// A nested workflow subflow.
    Subflow,
}

/// Provenance class of an artifact slice requested by an agent step.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArtifactSliceKind {
    /// Governed, committed artifact slice safe for independent review.
    GovernedArtifact,
    /// Proposer working scratchpad forbidden from independent review/judge steps.
    ProposerScratchpad,
}

/// Policy escalation metadata derived from a connector's declared tool effect.
///
/// Reversibility or compensation declarations are treated strictly as policy
/// escalation gates, never as proof of external provider rollback.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConnectorEffectGate {
    /// Read-only connector query; never requires human escalation.
    Query,
    /// State-mutating connector command permitted without human ratification.
    AutonomousCommand,
    /// State-mutating connector command requiring human ratification before autonomous dispatch.
    HumanEscalatedCommand,
}

impl ConnectorEffectGate {
    /// Derive an invocation escalation gate from `norn_checker::tool_effect::Effect`.
    #[must_use]
    pub const fn from_tool_effect(effect: &ToolEffect, requires_human_escalation: bool) -> Self {
        match effect {
            ToolEffect::Query => Self::Query,
            ToolEffect::Command { .. } => {
                if requires_human_escalation {
                    Self::HumanEscalatedCommand
                } else {
                    Self::AutonomousCommand
                }
            }
        }
    }

    /// True when the connector binding mutates external state (`command`).
    #[must_use]
    pub const fn is_command(self) -> bool {
        matches!(self, Self::AutonomousCommand | Self::HumanEscalatedCommand)
    }

    /// True when policy requires human ratification before autonomous dispatch.
    #[must_use]
    pub const fn requires_human_escalation(self) -> bool {
        matches!(self, Self::HumanEscalatedCommand)
    }
}

/// Verified human ratification token authorizing a high-risk delegated action.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HumanRatificationToken {
    /// Verified human approver identifier.
    pub approver_actor_id: String,
    /// Exact action or connector target ratified by the approver.
    pub action_id: String,
    /// Session identifier that must match [`HiddenActingPrincipal::session_id`].
    pub session_id: String,
    /// Digest of the ratified approval artifact.
    pub approval_digest: String,
    /// Whether the host verified the ratification signature or proof.
    pub verified: bool,
}

/// Unchecked invocation request emitted by an agent step.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentInvocationRequest {
    /// Capability category being invoked.
    pub capability: AgentCapabilityKind,
    /// Target action, view, connector, or subflow identifier.
    pub target: String,
    /// Provenance classification for read slices.
    pub artifact_slice: Option<ArtifactSliceKind>,
    /// Raw arguments produced by the model/prompt boundary (scanned for
    /// forbidden principal override attempts).
    pub prompt_supplied_fields: BTreeMap<String, String>,
    /// Optional human ratification token for gated actions or commands.
    pub human_ratification: Option<HumanRatificationToken>,
    /// Optional connector effect escalation gate.
    pub connector_effect: Option<ConnectorEffectGate>,
}

/// Authorized invocation stamped with the kernel's immutable
/// [`HiddenActingPrincipal`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AuthorizedAgentInvocation {
    /// Authorizing workflow step identifier.
    pub step_id: String,
    /// Authorized capability kind.
    pub capability: AgentCapabilityKind,
    /// Authorized target identifier.
    pub target: String,
    /// Immutable runtime principal stamped by the kernel.
    pub acting: HiddenActingPrincipal,
    /// Phase isolation mode active for this invocation.
    pub phase_isolation: PhaseIsolationMode,
    /// Sanitized invocation arguments verified free of principal overrides.
    pub sanitized_arguments: BTreeMap<String, String>,
    /// Attached human ratification token when required or provided.
    pub human_ratification: Option<HumanRatificationToken>,
    /// Canonical Norn1 SHA-256 digest binding the authorized invocation record.
    pub invocation_digest: String,
}

/// Typed fail-closed refusal emitted by [`authorize_agent_invocation`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AgentCapabilityRefusal {
    /// Target capability is not explicitly declared in the step manifest.
    #[error("agent step `{step_id}` refused undeclared {capability:?} target `{target}`")]
    CapabilityNotDeclared {
        /// Step identifier from the manifest.
        step_id: String,
        /// Requested capability kind.
        capability: AgentCapabilityKind,
        /// Undeclared target identifier.
        target: String,
    },
    /// Prompt or tool arguments attempted to spoof or override `HiddenActingPrincipal`.
    #[error("agent step `{step_id}` rejected principal spoof field `{forbidden_field}`")]
    PrincipalSpoofAttempt {
        /// Step identifier from the manifest.
        step_id: String,
        /// Forbidden argument key detected in the request.
        forbidden_field: String,
    },
    /// Autonomous delegated execution requires a verified human ratification token.
    #[error("agent step `{step_id}` requires verified human signoff for `{target}`")]
    HumanSignoffRequired {
        /// Step identifier from the manifest.
        step_id: String,
        /// Gated action or connector target.
        target: String,
    },
    /// Read violated the step's [`PhaseIsolationMode`] boundary.
    #[error("agent step `{step_id}` violated {phase:?} phase isolation on `{target}`: {reason}")]
    PhaseIsolationViolation {
        /// Step identifier from the manifest.
        step_id: String,
        /// Active phase isolation mode.
        phase: PhaseIsolationMode,
        /// Requested target identifier.
        target: String,
        /// Static explanation of the isolation failure.
        reason: &'static str,
    },
    /// Manifest, principal, or request omitted a required non-blank identifier.
    #[error("invalid agent runtime context: `{field}` must not be blank")]
    InvalidContext {
        /// Name of the missing or blank context field.
        field: &'static str,
    },
    /// Canonical digest encoding failed.
    #[error("agent capability encoding error: {0}")]
    Encoding(String),
}

impl AgentCapabilityRefusal {
    /// Stable machine-readable refusal code.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::CapabilityNotDeclared { .. } => "agent.capability_not_declared",
            Self::PrincipalSpoofAttempt { .. } => "agent.principal_spoof_attempt",
            Self::HumanSignoffRequired { .. } => "agent.human_signoff_required",
            Self::PhaseIsolationViolation { .. } => "agent.phase_isolation_violation",
            Self::InvalidContext { .. } => "agent.invalid_context",
            Self::Encoding(_) => "agent.encoding_error",
        }
    }
}

/// Authorize one agent step invocation against its compiled
/// [`AgentStepCapabilityManifest`] and runtime [`HiddenActingPrincipal`].
///
/// # Errors
/// Returns a typed [`AgentCapabilityRefusal`] whenever capability closure,
/// principal anti-spoofing, phased isolation, or delegated human signoff fails.
pub fn authorize_agent_invocation(
    manifest: &AgentStepCapabilityManifest,
    acting: &HiddenActingPrincipal,
    request: &AgentInvocationRequest,
) -> Result<AuthorizedAgentInvocation, AgentCapabilityRefusal> {
    validate_context(manifest, acting, request)?;
    reject_principal_spoofing(&manifest.step_id, &request.prompt_supplied_fields)?;
    enforce_capability_closure(manifest, request)?;
    enforce_phase_isolation(manifest, request)?;
    enforce_human_signoff(manifest, acting, request)?;

    let sanitized_arguments = request.prompt_supplied_fields.clone();
    let digest_bytes = canonical_json_of(&(
        INVOCATION_DIGEST_DOMAIN,
        &manifest.step_id,
        request.capability,
        &request.target,
        acting,
        manifest.phase_isolation,
        &sanitized_arguments,
    ))
    .map_err(|err| AgentCapabilityRefusal::Encoding(err.to_string()))?;
    let invocation_digest = HashProfile::Norn1.hash_canonical_bytes(&digest_bytes);

    Ok(AuthorizedAgentInvocation {
        step_id: manifest.step_id.clone(),
        capability: request.capability,
        target: request.target.clone(),
        acting: acting.clone(),
        phase_isolation: manifest.phase_isolation,
        sanitized_arguments,
        human_ratification: request.human_ratification.clone(),
        invocation_digest,
    })
}

fn validate_context(
    manifest: &AgentStepCapabilityManifest,
    acting: &HiddenActingPrincipal,
    request: &AgentInvocationRequest,
) -> Result<(), AgentCapabilityRefusal> {
    if manifest.step_id.trim().is_empty() {
        return Err(AgentCapabilityRefusal::InvalidContext { field: "step_id" });
    }
    if request.target.trim().is_empty() {
        return Err(AgentCapabilityRefusal::InvalidContext { field: "target" });
    }
    if acting.org_id.trim().is_empty() {
        return Err(AgentCapabilityRefusal::InvalidContext { field: "org_id" });
    }
    if acting.tenant_id.trim().is_empty() {
        return Err(AgentCapabilityRefusal::InvalidContext { field: "tenant_id" });
    }
    if acting.environment_id.trim().is_empty() {
        return Err(AgentCapabilityRefusal::InvalidContext {
            field: "environment_id",
        });
    }
    if acting.actor_id.trim().is_empty() {
        return Err(AgentCapabilityRefusal::InvalidContext { field: "actor_id" });
    }
    if acting.session_id.trim().is_empty() {
        return Err(AgentCapabilityRefusal::InvalidContext {
            field: "session_id",
        });
    }
    Ok(())
}

fn reject_principal_spoofing(
    step_id: &str,
    prompt_fields: &BTreeMap<String, String>,
) -> Result<(), AgentCapabilityRefusal> {
    for raw_key in prompt_fields.keys() {
        if is_forbidden_principal_key(raw_key) {
            return Err(AgentCapabilityRefusal::PrincipalSpoofAttempt {
                step_id: step_id.to_owned(),
                forbidden_field: raw_key.clone(),
            });
        }
    }
    Ok(())
}

fn is_forbidden_principal_key(raw_key: &str) -> bool {
    let trimmed = raw_key.trim();
    if trimmed.is_empty() {
        return false;
    }
    for segment in trimmed.split(['.', '/', ':']) {
        let normalized = segment.trim().to_ascii_lowercase();
        if FORBIDDEN_PRINCIPAL_KEYS.contains(&normalized.as_str()) {
            return true;
        }
    }
    false
}

fn enforce_capability_closure(
    manifest: &AgentStepCapabilityManifest,
    request: &AgentInvocationRequest,
) -> Result<(), AgentCapabilityRefusal> {
    let allowed = match request.capability {
        AgentCapabilityKind::Action => manifest.allowed_actions.contains(&request.target),
        AgentCapabilityKind::View => manifest.allowed_views.contains(&request.target),
        AgentCapabilityKind::Connector => manifest.allowed_connectors.contains(&request.target),
        AgentCapabilityKind::Subflow => manifest.allowed_subflows.contains(&request.target),
    };
    if !allowed {
        return Err(AgentCapabilityRefusal::CapabilityNotDeclared {
            step_id: manifest.step_id.clone(),
            capability: request.capability,
            target: request.target.clone(),
        });
    }
    Ok(())
}

fn enforce_phase_isolation(
    manifest: &AgentStepCapabilityManifest,
    request: &AgentInvocationRequest,
) -> Result<(), AgentCapabilityRefusal> {
    if manifest.phase_isolation != PhaseIsolationMode::ReviewJudge {
        return Ok(());
    }
    if request.artifact_slice == Some(ArtifactSliceKind::ProposerScratchpad) {
        return Err(AgentCapabilityRefusal::PhaseIsolationViolation {
            step_id: manifest.step_id.clone(),
            phase: manifest.phase_isolation,
            target: request.target.clone(),
            reason: "review_judge steps must never read proposer scratchpads",
        });
    }
    if request.capability == AgentCapabilityKind::View
        && request.artifact_slice != Some(ArtifactSliceKind::GovernedArtifact)
    {
        return Err(AgentCapabilityRefusal::PhaseIsolationViolation {
            step_id: manifest.step_id.clone(),
            phase: manifest.phase_isolation,
            target: request.target.clone(),
            reason: "review_judge views must declare governed_artifact slice provenance",
        });
    }
    Ok(())
}

fn enforce_human_signoff(
    manifest: &AgentStepCapabilityManifest,
    acting: &HiddenActingPrincipal,
    request: &AgentInvocationRequest,
) -> Result<(), AgentCapabilityRefusal> {
    let delegated = acting.delegated_by_agent || manifest.delegated_ai_session;
    if !delegated {
        return Ok(());
    }
    let action_requires_signoff = request.capability == AgentCapabilityKind::Action
        && manifest
            .require_human_signoff_for_actions
            .contains(&request.target);
    let connector_requires_signoff = request.capability == AgentCapabilityKind::Connector
        && request
            .connector_effect
            .is_some_and(ConnectorEffectGate::requires_human_escalation);
    if !action_requires_signoff && !connector_requires_signoff {
        return Ok(());
    }
    let ratified = request.human_ratification.as_ref().is_some_and(|token| {
        token.verified
            && !token.approver_actor_id.trim().is_empty()
            && !token.approval_digest.trim().is_empty()
            && token.action_id == request.target
            && token.session_id == acting.session_id
    });
    if !ratified {
        return Err(AgentCapabilityRefusal::HumanSignoffRequired {
            step_id: manifest.step_id.clone(),
            target: request.target.clone(),
        });
    }
    Ok(())
}
