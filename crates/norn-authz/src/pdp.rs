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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum DenyReason {
    InvalidRequest,
    AbsentScope,
    Capability,
    Delegation,
    Access,
    AccessError,
}

impl DenyReason {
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PdpDecision {
    Allow,
    Deny(DenyReason),
}

impl PdpDecision {
    #[must_use]
    pub const fn is_allow(self) -> bool {
        matches!(self, Self::Allow)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ConjunctOutcome {
    Allow,
    Deny,
    Error,
    NotEvaluated,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeterminingPolicy {
    pub cedar_policy_id: String,
    pub policy_id: Option<String>,
    pub rule_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PdpExplanation {
    pub decision: PdpDecision,
    pub scope: ConjunctOutcome,
    pub capability: ConjunctOutcome,
    pub delegation: ConjunctOutcome,
    pub access: ConjunctOutcome,
    pub determining_policies: Vec<DeterminingPolicy>,
    pub diagnostics: Vec<String>,
    pub entitlement_evaluation: EntitlementEvaluation,
}

#[derive(Default)]
pub struct RequestEntities(Option<Box<PreparedEntities>>);

#[cfg(test)]
impl RequestEntities {
    pub(crate) fn replace_scope(&mut self, scope: ScopeKey) {
        self.0.as_mut().expect("cached entities").scope = scope;
    }

    pub(crate) fn replace_kinds(&mut self, kinds: BTreeSet<&'static str>) {
        self.0.as_mut().expect("cached entities").kinds = Some(kinds);
    }

    pub(crate) fn identity(&self) -> Option<*const ()> {
        self.0.as_deref().map(|v| std::ptr::from_ref(v).cast())
    }
}

struct PreparedEntities {
    access: ValidatedPolicySet,
    principal: crate::request::PrincipalInput,
    resource: ResourceInput,
    scope: ScopeKey,
    kinds: Option<BTreeSet<&'static str>>,
    lowered: LoweredEntities,
    scope_expr: RestrictedExpression,
    empty_context: Context,
}

struct LoweredEntities {
    principal: EntityUid,
    resource: EntityUid,
    entities: Entities,
}

#[derive(Debug, Clone)]
pub struct Pdp {
    access: ValidatedPolicySet,
    grants: CompiledGrants,
    entitlements: Vec<EntitlementInput>,
}

impl AccessRequest {
    #[must_use]
    pub fn matches_direct_entitlement(
        &self,
        grant: &CapabilityGrant,
        entitlement: &EntitlementInput,
    ) -> bool {
        let Some(scope) = &self.scope else {
            return false;
        };
        is_well_formed(self)
            && self.delegation == Delegation::Direct
            && matches!(
                entitlement.entitlement.grantee,
                norn_ir::entitlement::EntitlementGrantee::Principal { .. }
            )
            && allows_grants(std::slice::from_ref(grant), &capability_query(self), scope)
            && !evaluate_enforced_kinds(self, scope, std::slice::from_ref(entitlement)).is_empty()
    }
}

impl Pdp {
    pub fn new(access: ValidatedPolicySet, grants: &[CapabilityGrant]) -> Result<Self, AuthzError> {
        Ok(Self {
            access,
            grants: CompiledGrants::compile(grants)?,
            entitlements: Vec::new(),
        })
    }

    #[must_use]
    pub const fn policy_set(&self) -> &ValidatedPolicySet {
        &self.access
    }

    #[must_use]
    pub fn with_entitlements(mut self, entitlements: Vec<EntitlementInput>) -> Self {
        self.entitlements = entitlements;
        self
    }

    #[must_use]
    pub fn decide(&self, request: &AccessRequest) -> PdpDecision {
        self.decide_with_entitlements(request, &self.entitlements)
    }

    #[must_use]
    pub fn decide_with_entitlements(
        &self,
        request: &AccessRequest,
        entitlements: &[EntitlementInput],
    ) -> PdpDecision {
        self.decide_inner(request, entitlements, None, |capability, scope| {
            self.grants.allows(capability, scope)
        })
    }

    #[must_use]
    pub fn decide_with_grants(
        &self,
        request: &AccessRequest,
        grants: &[CapabilityGrant],
    ) -> PdpDecision {
        self.decide_inner(request, &self.entitlements, None, |capability, scope| {
            allows_grants(grants, capability, scope)
        })
    }

    #[must_use]
    pub fn decide_with_direct_grant(
        &self,
        request: &AccessRequest,
        subject_id: &str,
        actor_kind: ActorKind,
        grant_scope: &ScopeKey,
        capabilities: &[&str],
    ) -> PdpDecision {
        self.decide_with_direct_grant_using(
            request,
            subject_id,
            actor_kind,
            grant_scope,
            capabilities,
            None,
        )
    }

    #[must_use]
    pub fn decide_with_direct_grant_using(
        &self,
        request: &AccessRequest,
        subject_id: &str,
        actor_kind: ActorKind,
        grant_scope: &ScopeKey,
        capabilities: &[&str],
        memo: Option<&mut RequestEntities>,
    ) -> PdpDecision {
        self.decide_inner(request, &self.entitlements, memo, |capability, scope| {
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
        memo: Option<&mut RequestEntities>,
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
        let enforced_kinds = if self.access.uses_entitlements() && !entitlements.is_empty() {
            evaluate_enforced_kinds(request, scope, entitlements)
        } else {
            BTreeSet::new()
        };
        access_decision(
            self.access_evaluation(request, scope, None, &enforced_kinds, false, memo)
                .outcome,
        )
    }

    #[must_use]
    pub fn explain(&self, request: &AccessRequest) -> PdpExplanation {
        self.explain_with_entitlements(request, &self.entitlements)
    }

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
            None,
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
                None,
            );
            explanation.entitlement_evaluation.would_allow_if_enforced = Some(
                explanation.access != ConjunctOutcome::Error
                    && counterfactual.outcome == ConjunctOutcome::Allow,
            );
        }
        explanation
    }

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
        memo: Option<&mut RequestEntities>,
    ) -> AccessEvaluation {
        let response =
            match self.cedar_response(request, scope, scope_expr, entitlement_kinds, memo) {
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

    fn lower_entities(
        &self,
        request: &AccessRequest,
        scope: &ScopeKey,
        scope_value: &RestrictedExpression,
        kinds: Option<&BTreeSet<&'static str>>,
    ) -> Result<LoweredEntities, String> {
        let authz_schema = self.access.schema();
        let schema = authz_schema.cedar();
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
            AttributeMode::Principal(kinds),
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

        Ok(LoweredEntities {
            principal: principal_uid,
            resource: resource_uid,
            entities,
        })
    }

    fn cedar_response(
        &self,
        request: &AccessRequest,
        scope: &ScopeKey,
        scope_expr: Option<&RestrictedExpression>,
        entitlement_kinds: &BTreeSet<&'static str>,
        memo: Option<&mut RequestEntities>,
    ) -> Result<Response, String> {
        let authz_schema = self.access.schema();
        let schema = authz_schema.cedar();
        let kinds = self.access.uses_entitlements().then_some(entitlement_kinds);
        let fresh;
        let (lowered, context) = if let Some(cache) = memo {
            let hit = cache.0.as_ref().is_some_and(|entry| {
                self.access.shares_schema(&entry.access)
                    && entry.principal == request.principal
                    && entry.resource == request.resource
                    && &entry.scope == scope
                    && entry.kinds.as_ref() == kinds
            });
            if !hit {
                let scope_value = scope_expr
                    .cloned()
                    .or_else(|| scope_record(scope))
                    .ok_or_else(|| "request scope could not be lowered to Cedar".to_owned())?;
                let built = self.lower_entities(request, scope, &scope_value, kinds)?;
                let empty_context = build_empty_context(&scope_value)?;
                cache.0 = Some(Box::new(PreparedEntities {
                    access: self.access.clone(),
                    principal: request.principal.clone(),
                    resource: request.resource.clone(),
                    scope: scope.clone(),
                    kinds: kinds.cloned(),
                    lowered: built,
                    scope_expr: scope_value,
                    empty_context,
                }));
            }
            let entry = cache
                .0
                .as_ref()
                .ok_or_else(|| "missing validated entities".to_owned())?;
            let context = if request.context.is_empty() {
                entry.empty_context.clone()
            } else {
                build_context(authz_schema, &entry.scope_expr, &request.context)?
            };
            (&entry.lowered, context)
        } else {
            let owned_scope;
            let scope_value = if let Some(expr) = scope_expr {
                expr
            } else {
                owned_scope = scope_record(scope)
                    .ok_or_else(|| "request scope could not be lowered to Cedar".to_owned())?;
                &owned_scope
            };
            fresh = self.lower_entities(request, scope, scope_value, kinds)?;
            let context = if request.context.is_empty() {
                build_empty_context(scope_value)?
            } else {
                build_context(authz_schema, scope_value, &request.context)?
            };
            (&fresh, context)
        };
        let action = cached_uid(&ACTION_NAME, ACTION_TYPE, &request.action_id)
            .ok_or_else(|| "action could not be lowered to a Cedar entity id".to_owned())?;
        let applicable = self
            .access
            .applicable(lowered.resource.type_name(), &action);
        let cedar_request = Request::new(
            lowered.principal.clone(),
            action,
            lowered.resource.clone(),
            context,
            Some(schema),
        )
        .map_err(|error| error.to_string())?;

        Ok(Authorizer::new().is_authorized(&cedar_request, applicable, &lowered.entities))
    }
}

fn build_empty_context(scope_value: &RestrictedExpression) -> Result<Context, String> {
    Context::from_pairs([(SCOPE_ATTRIBUTE.to_owned(), scope_value.clone())])
        .map_err(|error| error.to_string())
}

fn build_context(
    authz_schema: &RuntimeAuthzSchema,
    scope_value: &RestrictedExpression,
    values: &BTreeMap<String, AttrValue>,
) -> Result<Context, String> {
    let mut pairs = Vec::with_capacity(values.len().saturating_add(1));
    pairs.push((SCOPE_ATTRIBUTE.to_owned(), scope_value.clone()));
    for (name, value) in values {
        pairs.push((
            name.clone(),
            restricted(authz_schema, value)
                .ok_or_else(|| format!("context value '{name}' could not be lowered to Cedar"))?,
        ));
    }
    Context::from_pairs(pairs).map_err(|error| error.to_string())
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
