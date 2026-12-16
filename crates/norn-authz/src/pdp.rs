#![doc = " The Cedar PDP and the AND rule."]
#![doc = ""]
#![doc = " A request is allowed only when **all** of these hold:"]
#![doc = ""]
#![doc = " 1. the request is well formed and carries an explicit scope;"]
#![doc = " 2. **capability**: some scoped capability grant matches exactly"]
#![doc = "    ([`crate::CapabilityGrant`], evaluated by Cedar over the grant set);"]
#![doc = " 3. **delegation (Biscuit slot)**: the principal acts directly; any"]
#![doc = "    presented token denies until Biscuit verification lands;"]
#![doc = " 4. **access**: the admitted `AccessIR` policy set permits the request."]
#![doc = ""]
#![doc = " Every error (malformed input, schema mismatch, evaluation error) denies."]
#![doc = " Cedar itself is default-deny with forbid-overrides-permit. The kernel calls"]
#![doc = " this PDP on every request (`norn_kernel::authz`); the gateway is never the"]
#![doc = " trust boundary."]

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::OnceLock;

use cedar_policy::{
    Authorizer, Context, Decision, Entities, Entity, EntityId, EntityTypeName, EntityUid, Request,
    Response, RestrictedExpression,
};

use crate::admit::ValidatedPolicySet;
use crate::base::RuntimeAuthzSchema;
use crate::diag::AuthzError;
use crate::entitlement::{
    EntitlementEvaluation, EntitlementMatches, evaluate_enforced_kinds, evaluate_entitlements,
};
use crate::grants::{
    CapabilityQuery, CompiledGrants, allows_direct_grant, allows_grants, cached_uid, scope_record,
};
use crate::lower::{
    ACTION_TYPE, ACTOR_TYPE, DECLASSIFY_ACTION_ID, MARKING_RESOURCE_TYPE, REVEAL_ACTION_ID,
    ROLE_TYPE, SCOPE_ATTRIBUTE, parse_cedar_type_name,
};
use crate::request::{
    AccessRequest, ActorKind, AttrValue, CapabilityGrant, Delegation, EntitlementInput, EntityRef,
    ResourceInput, ScopeKey, is_exact_value,
};

static ACTOR_NAME: OnceLock<Option<EntityTypeName>> = OnceLock::new();
static ROLE_NAME: OnceLock<Option<EntityTypeName>> = OnceLock::new();
static ACTION_NAME: OnceLock<Option<EntityTypeName>> = OnceLock::new();

#[doc = " Why the PDP denied. The decision is the contract; the reason is for audit."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum DenyReason {
    #[doc = " Malformed request (empty or wildcard identity, reserved attribute)."]
    InvalidRequest,
    #[doc = " No request scope."]
    AbsentScope,
    #[doc = " No capability grant matches."]
    Capability,
    #[doc = " A delegated token was presented (unsupported until Biscuit lands)."]
    Delegation,
    #[doc = " The `AccessIR` policies do not permit the request."]
    Access,
    #[doc = " The request could not be evaluated against the access schema (for"]
    #[doc = " example an entity that does not conform), or evaluation errored."]
    AccessError,
}

impl DenyReason {
    #[doc = " Stable code."]
    #[must_use]
    pub const fn code(self) -> &'static str {
        match self {
            Self::InvalidRequest => "authz.deny.invalid_request",
            Self::AbsentScope => "authz.deny.absent_scope",
            Self::Capability => "authz.deny.capability",
            Self::Delegation => "authz.deny.delegation",
            Self::Access => "authz.deny.access",
            Self::AccessError => "authz.deny.access_error",
        }
    }
}

#[doc = " The PDP's decision."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PdpDecision {
    #[doc = " Every conjunct of the AND rule holds."]
    Allow,
    #[doc = " At least one conjunct fails (the first failing one is named)."]
    Deny(DenyReason),
}

impl PdpDecision {
    #[doc = " Whether the request is allowed."]
    #[must_use]
    pub const fn is_allow(self) -> bool {
        matches!(self, Self::Allow)
    }
}

#[doc = " Outcome of one conjunct in the PDP's ordered authorization path."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ConjunctOutcome {
    #[doc = " The conjunct passed."]
    Allow,
    #[doc = " The conjunct denied the request."]
    Deny,
    #[doc = " The conjunct could not be evaluated safely."]
    Error,
    #[doc = " The production path stopped before evaluating this conjunct."]
    NotEvaluated,
}

#[doc = " An `AccessIR` policy that Cedar reports as contributing to its decision."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeterminingPolicy {
    #[doc = " Exact Cedar policy id used by the admitted policy set."]
    pub cedar_policy_id: String,
    #[doc = " Source `AccessIR` policy id, when the Cedar id maps to a compiled rule."]
    pub policy_id: Option<String>,
    #[doc = " Source `AccessIR` rule id, when the Cedar id maps to a compiled rule."]
    pub rule_id: Option<String>,
}

#[doc = " Decision and diagnostics from one evaluation of the production PDP path."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PdpExplanation {
    #[doc = " The same fail-closed decision returned by [`Pdp::decide`]."]
    pub decision: PdpDecision,
    #[doc = " Request shape and explicit-scope admission."]
    pub scope: ConjunctOutcome,
    #[doc = " Scoped capability-grant conjunct."]
    pub capability: ConjunctOutcome,
    #[doc = " Direct/delegated-principal envelope."]
    pub delegation: ConjunctOutcome,
    #[doc = " Admitted AccessIR/Cedar conjunct."]
    pub access: ConjunctOutcome,
    #[doc = " Cedar policies that contributed to the access decision."]
    pub determining_policies: Vec<DeterminingPolicy>,
    #[doc = " Cedar evaluation errors or request-lowering diagnostics."]
    pub diagnostics: Vec<String>,
    #[doc = " Typed entitlement evidence and shadow-mode comparison."]
    pub entitlement_evaluation: EntitlementEvaluation,
}

#[doc = " The policy decision point: admitted `AccessIR` policies plus the"]
#[doc = " compiled capability grants of one authorization epoch."]
#[derive(Debug, Clone)]
pub struct Pdp {
    access: ValidatedPolicySet,
    grants: CompiledGrants,
    entitlements: Vec<EntitlementInput>,
}

impl Pdp {
    #[doc = " Build a PDP from an admitted policy set and the current grants."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = ""]
    #[doc = " `authz.grant.invalid` for a malformed grant (empty or wildcard"]
    #[doc = " subject, scope dimension, session, or capability), or a schema or"]
    #[doc = " policy code if a grant cannot be compiled. The caller must deny while"]
    #[doc = " it has no PDP."]
    pub fn new(access: ValidatedPolicySet, grants: &[CapabilityGrant]) -> Result<Self, AuthzError> {
        Ok(Self {
            access,
            grants: CompiledGrants::compile(grants)?,
            entitlements: Vec::new(),
        })
    }

    #[doc = " The admitted policy set, retained when refreshing capability grants."]
    #[must_use]
    pub const fn policy_set(&self) -> &ValidatedPolicySet {
        &self.access
    }

    #[doc = " Attach a trusted immutable entitlement snapshot to this PDP. A later"]
    #[doc = " per-call snapshot passed to `decide_with_entitlements` or"]
    #[doc = " `explain_with_entitlements` replaces these rows for that evaluation."]
    #[must_use]
    pub fn with_entitlements(mut self, entitlements: Vec<EntitlementInput>) -> Self {
        self.entitlements = entitlements;
        self
    }

    #[doc = " Decide one request under the AND rule. Never errors: anything that"]
    #[doc = " cannot be evaluated is a denial."]
    #[must_use]
    pub fn decide(&self, request: &AccessRequest) -> PdpDecision {
        self.decide_with_entitlements(request, &self.entitlements)
    }

    #[doc = " Decide with one trusted immutable entitlement snapshot."]
    #[must_use]
    pub fn decide_with_entitlements(
        &self,
        request: &AccessRequest,
        entitlements: &[EntitlementInput],
    ) -> PdpDecision {
        self.decide_inner(request, entitlements, |capability, scope| {
            self.grants.allows(capability, scope)
        })
    }

    #[doc = " Decide one request against explicit `grants` (replacing this PDP's"]
    #[doc = " compiled grants for this evaluation), using the exact same fail-closed"]
    #[doc = " grant validation and AND rule as [`Pdp::new`] + [`Pdp::decide`]."]
    #[must_use]
    pub fn decide_with_grants(
        &self,
        request: &AccessRequest,
        grants: &[CapabilityGrant],
    ) -> PdpDecision {
        self.decide_inner(request, &self.entitlements, |capability, scope| {
            allows_grants(grants, capability, scope)
        })
    }

    #[doc = " Decide one request against a single unbound, session-less scoped grant"]
    #[doc = " without allocating a [`CapabilityGrant`] or [`Pdp`]."]
    #[must_use]
    pub fn decide_with_direct_grant(
        &self,
        request: &AccessRequest,
        subject_id: &str,
        actor_kind: ActorKind,
        grant_scope: &ScopeKey,
        capabilities: &[&str],
    ) -> PdpDecision {
        self.decide_inner(request, &self.entitlements, |capability, scope| {
            allows_direct_grant(
                subject_id,
                actor_kind,
                grant_scope,
                capabilities,
                capability,
                scope,
            )
        })
    }

    fn decide_inner(
        &self,
        request: &AccessRequest,
        entitlements: &[EntitlementInput],
        capability_ok: impl FnOnce(&CapabilityQuery<'_>, &ScopeKey) -> bool,
    ) -> PdpDecision {
        if !is_well_formed(request) {
            return PdpDecision::Deny(DenyReason::InvalidRequest);
        }
        let Some(scope) = &request.scope else {
            return PdpDecision::Deny(DenyReason::AbsentScope);
        };
        let capability = capability_query(request);
        if !capability_ok(&capability, scope) {
            return PdpDecision::Deny(DenyReason::Capability);
        }
        if request.delegation != Delegation::Direct {
            return PdpDecision::Deny(DenyReason::Delegation);
        }
        let scope_expr = scope_record(scope);
        let enforced_kinds = if self.access.uses_entitlements() && !entitlements.is_empty() {
            evaluate_enforced_kinds(request, scope, entitlements)
        } else {
            BTreeSet::new()
        };
        access_decision(
            self.access_evaluation(request, scope, scope_expr.as_ref(), &enforced_kinds, false)
                .outcome,
        )
    }

    #[doc = " Explain one request using the same ordered, fail-closed path as"]
    #[doc = " [`Pdp::decide`]. Later conjuncts remain [`ConjunctOutcome::NotEvaluated`]"]
    #[doc = " after an earlier conjunct denies, matching production short-circuiting."]
    #[must_use]
    pub fn explain(&self, request: &AccessRequest) -> PdpExplanation {
        self.explain_with_entitlements(request, &self.entitlements)
    }

    #[doc = " Explain one request against a trusted immutable entitlement snapshot."]
    #[doc = " The supplied snapshot replaces the optional builder snapshot."]
    #[must_use]
    pub fn explain_with_entitlements(
        &self,
        request: &AccessRequest,
        entitlements: &[EntitlementInput],
    ) -> PdpExplanation {
        let mut explanation = PdpExplanation {
            decision: PdpDecision::Deny(DenyReason::InvalidRequest),
            scope: ConjunctOutcome::NotEvaluated,
            capability: ConjunctOutcome::NotEvaluated,
            delegation: ConjunctOutcome::NotEvaluated,
            access: ConjunctOutcome::NotEvaluated,
            determining_policies: Vec::new(),
            diagnostics: Vec::new(),
            entitlement_evaluation: EntitlementEvaluation::not_evaluated(),
        };

        if !is_well_formed(request) {
            explanation.scope = ConjunctOutcome::Error;
            explanation.decision = PdpDecision::Deny(DenyReason::InvalidRequest);
            return explanation;
        }
        explanation.scope = ConjunctOutcome::Allow;
        let Some(scope) = &request.scope else {
            explanation.scope = ConjunctOutcome::Deny;
            explanation.decision = PdpDecision::Deny(DenyReason::AbsentScope);
            return explanation;
        };
        let entitlement_matches = evaluate_entitlements(request, scope, entitlements);
        explanation.entitlement_evaluation = entitlement_matches.evaluation.clone();

        let capability = capability_query(request);
        if !self.grants.allows(&capability, scope) {
            explanation.capability = ConjunctOutcome::Deny;
            explanation.decision = PdpDecision::Deny(DenyReason::Capability);
            explanation.entitlement_evaluation.outcome = ConjunctOutcome::NotEvaluated;
            set_shadow_counterfactual(&mut explanation, false, &entitlement_matches);
            return explanation;
        }
        explanation.capability = ConjunctOutcome::Allow;
        if request.delegation != Delegation::Direct {
            explanation.delegation = ConjunctOutcome::Deny;
            explanation.decision = PdpDecision::Deny(DenyReason::Delegation);
            explanation.entitlement_evaluation.outcome = ConjunctOutcome::NotEvaluated;
            set_shadow_counterfactual(&mut explanation, false, &entitlement_matches);
            return explanation;
        }
        explanation.delegation = ConjunctOutcome::Allow;

        let scope_expr = scope_record(scope);

        let access = self.access_evaluation(
            request,
            scope,
            scope_expr.as_ref(),
            &entitlement_matches.enforced_kinds,
            true,
        );
        explanation.access = access.outcome;
        explanation.determining_policies = access.determining_policies;
        explanation.diagnostics = access.diagnostics;
        explanation.decision = access_decision(explanation.access);
        if entitlement_matches.has_relevant_shadow {
            let counterfactual = self.access_evaluation(
                request,
                scope,
                scope_expr.as_ref(),
                &entitlement_matches.all_kinds,
                false,
            );
            explanation.entitlement_evaluation.would_allow_if_enforced = Some(
                explanation.access != ConjunctOutcome::Error
                    && counterfactual.outcome == ConjunctOutcome::Allow,
            );
        }
        explanation
    }

    #[doc = " Explain whether `request`'s principal may use a marking action for one"]
    #[doc = " exact marking id. The ordinary PDP path evaluates the same scoped"]
    #[doc = " capability and `AccessIR` conjuncts against a synthetic `norn.Marking`"]
    #[doc = " resource, so marking checks retain the production fail-closed behavior."]
    #[must_use]
    pub fn explain_marking(
        &self,
        request: &AccessRequest,
        marking_id: &str,
        action_id: &str,
    ) -> PdpExplanation {
        let request = marking_request(request, marking_id, action_id);
        self.explain(&request)
    }

    #[doc = " Decide one exact marking action using the same scoped PDP path as"]
    #[doc = " [`Self::explain_marking`]."]
    #[must_use]
    pub fn decide_marking(
        &self,
        request: &AccessRequest,
        marking_id: &str,
        action_id: &str,
    ) -> PdpDecision {
        let request = marking_request(request, marking_id, action_id);
        self.decide(&request)
    }

    fn access_evaluation(
        &self,
        request: &AccessRequest,
        scope: &ScopeKey,
        scope_expr: Option<&RestrictedExpression>,
        entitlement_kinds: &BTreeSet<&'static str>,
        explain: bool,
    ) -> AccessEvaluation {
        let response = match self.cedar_response(request, scope, scope_expr, entitlement_kinds) {
            Ok(response) => response,
            Err(diagnostic) => {
                return AccessEvaluation {
                    outcome: ConjunctOutcome::Error,
                    determining_policies: Vec::new(),
                    diagnostics: if explain {
                        vec![diagnostic]
                    } else {
                        Vec::new()
                    },
                };
            }
        };

        let outcome = if response.diagnostics().errors().next().is_none() {
            match response.decision() {
                Decision::Allow => ConjunctOutcome::Allow,
                Decision::Deny => ConjunctOutcome::Deny,
            }
        } else {
            ConjunctOutcome::Error
        };

        if !explain {
            return AccessEvaluation {
                outcome,
                determining_policies: Vec::new(),
                diagnostics: Vec::new(),
            };
        }

        let mut diagnostics: Vec<_> = response
            .diagnostics()
            .errors()
            .map(ToString::to_string)
            .collect();
        diagnostics.sort();

        let mut determining_policies: Vec<_> = response
            .diagnostics()
            .reason()
            .map(|policy_id| {
                let cedar_policy_id: &str = policy_id.as_ref();
                let source_ids = self.access.source_ids(cedar_policy_id);
                DeterminingPolicy {
                    cedar_policy_id: cedar_policy_id.to_owned(),
                    policy_id: source_ids.map(|(policy_id, _)| policy_id.to_owned()),
                    rule_id: source_ids.map(|(_, rule_id)| rule_id.to_owned()),
                }
            })
            .collect();
        determining_policies
            .sort_by(|left, right| left.cedar_policy_id.cmp(&right.cedar_policy_id));

        AccessEvaluation {
            outcome,
            determining_policies,
            diagnostics,
        }
    }

    fn cedar_response(
        &self,
        request: &AccessRequest,
        scope: &ScopeKey,
        scope_expr: Option<&RestrictedExpression>,
        entitlement_kinds: &BTreeSet<&'static str>,
    ) -> Result<Response, String> {
        let authz_schema = self.access.schema();
        let schema = authz_schema.cedar();
        let scope_value =
            scope_expr.ok_or_else(|| "request scope could not be lowered to Cedar".to_owned())?;

        let principal_uid = cached_uid(&ACTOR_NAME, ACTOR_TYPE, &request.principal.subject_id)
            .ok_or_else(|| "principal could not be lowered to a Cedar entity id".to_owned())?;
        let mut entities = Vec::with_capacity(request.principal.roles.len().saturating_add(2));
        let mut parents = HashSet::with_capacity(request.principal.roles.len());
        for role in &request.principal.roles {
            let role_uid = cached_uid(&ROLE_NAME, ROLE_TYPE, role)
                .ok_or_else(|| "role could not be lowered to a Cedar entity id".to_owned())?;
            if parents.insert(role_uid.clone()) {
                entities.push(Entity::new_no_attrs(role_uid, HashSet::new()));
            }
        }
        let principal_attributes = build_attributes(
            authz_schema,
            scope_value,
            &request.principal.attributes,
            AttributeMode::Principal(self.access.uses_entitlements().then_some(entitlement_kinds)),
        )
        .ok_or_else(|| "principal attributes could not be lowered to Cedar".to_owned())?;
        let principal = Entity::new(principal_uid.clone(), principal_attributes, parents)
            .map_err(|error| error.to_string())?;
        entities.push(principal);

        let resource_type = resolve_entity_type(authz_schema, &request.resource.object_type)?;
        let resource_uid =
            EntityUid::from_type_name_and_id(resource_type, EntityId::new(&request.resource.id));
        let owned_resource_scope;
        let resource_scope_expr = if &request.resource.scope == scope {
            scope_value
        } else {
            owned_resource_scope = scope_record(&request.resource.scope)
                .ok_or_else(|| "resource attributes could not be lowered to Cedar".to_owned())?;
            &owned_resource_scope
        };
        let resource_attributes = build_attributes(
            authz_schema,
            resource_scope_expr,
            &request.resource.attributes,
            AttributeMode::Resource,
        )
        .ok_or_else(|| "resource attributes could not be lowered to Cedar".to_owned())?;
        let resource = Entity::new(resource_uid.clone(), resource_attributes, HashSet::new())
            .map_err(|error| error.to_string())?;
        entities.push(resource);

        let entities =
            Entities::from_entities(entities, Some(schema)).map_err(|error| error.to_string())?;

        let mut pairs = Vec::with_capacity(request.context.len().saturating_add(1));
        pairs.push((SCOPE_ATTRIBUTE.to_owned(), scope_value.clone()));
        for (name, value) in &request.context {
            pairs.push((
                name.clone(),
                restricted(authz_schema, value).ok_or_else(|| {
                    format!("context value '{name}' could not be lowered to Cedar")
                })?,
            ));
        }
        let context = Context::from_pairs(pairs).map_err(|error| error.to_string())?;
        let action = cached_uid(&ACTION_NAME, ACTION_TYPE, &request.action_id)
            .ok_or_else(|| "action could not be lowered to a Cedar entity id".to_owned())?;
        let cedar_request =
            Request::new(principal_uid, action, resource_uid, context, Some(schema))
                .map_err(|error| error.to_string())?;

        Ok(
            Authorizer::new().is_authorized(
                &cedar_request,
                self.access.cedar_policies(),
                &entities,
            ),
        )
    }
}

fn capability_query(request: &AccessRequest) -> CapabilityQuery<'_> {
    let principal = &request.principal;
    CapabilityQuery {
        subject_id: &principal.subject_id,
        actor_kind: principal.actor_kind,
        agent_session_id: principal.agent_session_id.as_deref(),
        capability: &request.capability,
        binding: request.binding(),
    }
}

const fn access_decision(outcome: ConjunctOutcome) -> PdpDecision {
    match outcome {
        ConjunctOutcome::Allow => PdpDecision::Allow,
        ConjunctOutcome::Deny => PdpDecision::Deny(DenyReason::Access),
        ConjunctOutcome::Error | ConjunctOutcome::NotEvaluated => {
            PdpDecision::Deny(DenyReason::AccessError)
        }
    }
}

fn resolve_entity_type(
    schema: &RuntimeAuthzSchema,
    object_type: &str,
) -> Result<EntityTypeName, String> {
    if let Some(cached) = schema.lookup_entity_type(object_type) {
        return Ok(cached.clone());
    }
    let mut diagnostics = Vec::new();
    parse_cedar_type_name(object_type, &mut diagnostics).ok_or_else(|| {
        diagnostics
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("; ")
    })
}

fn marking_request(request: &AccessRequest, marking_id: &str, action_id: &str) -> AccessRequest {
    let valid_action = matches!(action_id, REVEAL_ACTION_ID | DECLASSIFY_ACTION_ID);
    if !valid_action || !crate::lower::canonical_marking_id(marking_id) {
        let mut invalid = request.clone();
        invalid.capability.clear();
        return invalid;
    }

    AccessRequest {
        principal: request.principal.clone(),
        scope: request.scope.clone(),
        capability: action_id.to_owned(),
        action_id: action_id.to_owned(),
        resource: ResourceInput {
            object_type: MARKING_RESOURCE_TYPE.to_owned(),
            id: marking_id.to_owned(),
            scope: request.resource.scope.clone(),
            attributes: BTreeMap::from([(
                "id".to_owned(),
                AttrValue::String(marking_id.to_owned()),
            )]),
        },
        context: BTreeMap::new(),
        binding: crate::request::Binding::Unbound(crate::request::UnboundProfile::MarkingDecision),
        delegation: request.delegation.clone(),
    }
}

fn set_shadow_counterfactual(
    explanation: &mut PdpExplanation,
    outer_gates_allow: bool,
    entitlement_matches: &EntitlementMatches,
) {
    if entitlement_matches.has_relevant_shadow {
        explanation.entitlement_evaluation.would_allow_if_enforced = Some(outer_gates_allow);
    }
}

struct AccessEvaluation {
    outcome: ConjunctOutcome,
    determining_policies: Vec<DeterminingPolicy>,
    diagnostics: Vec<String>,
}

#[derive(Clone, Copy)]
enum AttributeMode<'a> {
    Principal(Option<&'a BTreeSet<&'static str>>),
    Resource,
}

#[doc = " Pre-decision checks, the reserved `scope`"]
#[doc = " attribute, and target consistency: a commit binding must name the same"]
#[doc = " action and resource the access conjunct evaluates, so a grant bound to one"]
#[doc = " target can never authorize another."]
fn is_well_formed(request: &AccessRequest) -> bool {
    let principal = &request.principal;
    is_exact_value(&principal.subject_id)
        && principal
            .agent_session_id
            .as_deref()
            .is_none_or(is_exact_value)
        && is_exact_value(&request.capability)
        && is_exact_value(&request.action_id)
        && request.scope.as_ref().is_none_or(ScopeKey::is_exact)
        && request.resource.scope.is_exact()
        && !principal.attributes.contains_key(SCOPE_ATTRIBUTE)
        && !principal.attributes.contains_key("entitlement_kinds")
        && !request.resource.attributes.contains_key(SCOPE_ATTRIBUTE)
        && !request.context.contains_key(SCOPE_ATTRIBUTE)
        && request.binding().is_none_or(|binding| {
            binding.action_id == request.action_id
                && binding.resource_kind == request.resource.object_type
                && binding.resource_id == request.resource.id
                && binding
                    .required()
                    .iter()
                    .all(|(_, value)| is_exact_value(value))
                && binding
                    .artifact_version
                    .as_deref()
                    .is_none_or(is_exact_value)
        })
}

fn build_attributes(
    schema: &RuntimeAuthzSchema,
    scope_expr: &RestrictedExpression,
    values: &BTreeMap<String, AttrValue>,
    mode: AttributeMode<'_>,
) -> Option<HashMap<String, RestrictedExpression>> {
    let extra = match mode {
        AttributeMode::Principal(Some(_)) => 2_usize,
        AttributeMode::Principal(None) | AttributeMode::Resource => 1_usize,
    };
    let mut out = HashMap::with_capacity(values.len().saturating_add(extra));
    out.insert(SCOPE_ATTRIBUTE.to_owned(), scope_expr.clone());
    let skip_entitlement_meta = matches!(mode, AttributeMode::Principal(_));
    for (name, value) in values {
        if skip_entitlement_meta
            && matches!(name.as_str(), "entitlement_roles" | "entitlement_groups")
        {
            continue;
        }
        out.insert(name.clone(), restricted(schema, value)?);
    }
    if let AttributeMode::Principal(Some(kinds)) = mode {
        out.insert(
            "entitlement_kinds".to_owned(),
            RestrictedExpression::new_set(
                kinds
                    .iter()
                    .map(|kind| RestrictedExpression::new_string((*kind).to_owned())),
            ),
        );
    }
    Some(out)
}

fn restricted(schema: &RuntimeAuthzSchema, value: &AttrValue) -> Option<RestrictedExpression> {
    Some(match value {
        AttrValue::Bool(value) => RestrictedExpression::new_bool(*value),
        AttrValue::Long(value) => RestrictedExpression::new_long(*value),
        AttrValue::String(value) => RestrictedExpression::new_string(value.clone()),
        AttrValue::Entity(reference) => {
            RestrictedExpression::new_entity_uid(entity_ref(schema, reference)?)
        }
        AttrValue::Set(items) => RestrictedExpression::new_set(
            items
                .iter()
                .map(|item| restricted(schema, item))
                .collect::<Option<Vec<_>>>()?,
        ),
        AttrValue::Record(fields) => RestrictedExpression::new_record(
            fields
                .iter()
                .map(|(name, value)| restricted(schema, value).map(|value| (name.clone(), value)))
                .collect::<Option<Vec<_>>>()?,
        )
        .ok()?,
    })
}

fn entity_ref(schema: &RuntimeAuthzSchema, reference: &EntityRef) -> Option<EntityUid> {
    match reference {
        EntityRef::Actor(id) => cached_uid(&ACTOR_NAME, ACTOR_TYPE, id),
        EntityRef::Object { object_type, id } => {
            let type_name = resolve_entity_type(schema, object_type).ok()?;
            Some(EntityUid::from_type_name_and_id(
                type_name,
                EntityId::new(id),
            ))
        }
    }
}
