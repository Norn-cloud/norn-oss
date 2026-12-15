//! The capability conjunct of the AND rule, evaluated by Cedar
//! Each [`CapabilityGrant`] lowers to one Cedar `permit` over a fixed,
//! Norn-owned capability schema ([`CAPABILITY_SCHEMA`]). The policy compares
//! every field exactly, including subject,
//! actor kind, agent session, all five scope dimensions (`None` matches only
//! `None`), optional commit binding, and capability membership. Grants are
//! data; they never reach the `AccessIR` policy set.

use cedar_policy::{
    Authorizer, Context, Decision, Entities, Entity, EntityId, EntityTypeName, EntityUid, Policy,
    PolicyId, PolicySet, Request, RestrictedExpression, Schema, ValidationMode, Validator,
};
use std::collections::{HashMap, HashSet};
use std::str::FromStr;
use std::sync::OnceLock;

use crate::diag::{AuthzCode, AuthzDiagnostic, AuthzError};
use crate::lower::string_literal;
use crate::request::{CapabilityGrant, CommitBinding, ScopeKey, is_exact_value};

/// The capability schema (Cedar schema syntax). Binding numbers are carried
/// as decimal strings so every `u64` compares exactly.
pub const CAPABILITY_SCHEMA: &str = "namespace NornCap {
  type Scope = {
    org: String,
    tenant?: String,
    workspace?: String,
    environment?: String,
    businessUnit?: String
  };
  type Binding = {
    action: String,
    resourceKind: String,
    resourceId: String,
    artifactVersion?: String,
    policyId: String,
    policyVersion: String,
    resourceVersion: String,
    epoch: String,
    evaluatedAt: String
  };
  entity Subject = {
    kind: String,
    session?: String
  };
  entity Request;
  action \"use\" appliesTo {
    principal: [Subject],
    resource: [Request],
    context: {
      scope: Scope,
      capability: String,
      binding?: Binding
    }
  };
}
";

const SUBJECT_TYPE: &str = "NornCap::Subject";
const REQUEST_TYPE: &str = "NornCap::Request";
const ACTION_TYPE: &str = "NornCap::Action";
const ACTION_ID: &str = "use";
const REQUEST_ID: &str = "request";

static SUBJECT_NAME: OnceLock<Option<EntityTypeName>> = OnceLock::new();
static REQUEST_UID: OnceLock<Option<EntityUid>> = OnceLock::new();
static REQUEST_ENTITY: OnceLock<Option<Entity>> = OnceLock::new();
static ACTION_UID: OnceLock<Option<EntityUid>> = OnceLock::new();

/// A validated, compiled grant set.
#[derive(Debug, Clone)]
pub(crate) struct CompiledGrants {
    schema: &'static Schema,
    policies: PolicySet,
}

/// The capability stage's view of one request.
pub(crate) struct CapabilityQuery<'a> {
    pub(crate) subject_id: &'a str,
    pub(crate) actor_kind: &'a str,
    pub(crate) agent_session_id: Option<&'a str>,
    pub(crate) capability: &'a str,
    pub(crate) binding: Option<&'a CommitBinding>,
}

/// ADMIT-CACHE-1: the constant [`CAPABILITY_SCHEMA`], parsed once
/// per process instead of once per compiled grant set.
fn capability_schema() -> Result<&'static Schema, AuthzError> {
    static PARSED: OnceLock<Result<Schema, AuthzError>> = OnceLock::new();
    PARSED
        .get_or_init(|| {
            let (schema, warnings) =
                Schema::from_cedarschema_str(CAPABILITY_SCHEMA).map_err(|error| {
                    AuthzError::one(
                        AuthzCode::SchemaParse,
                        format!("capability schema: {error}"),
                    )
                })?;
            if warnings.count() != 0 {
                return Err(AuthzError::one(
                    AuthzCode::SchemaInvalid,
                    "capability schema has warnings",
                ));
            }
            Ok(schema)
        })
        .as_ref()
        .map_err(Clone::clone)
}

fn capability_validator(schema: &Schema) -> &'static Validator {
    static VALIDATOR: OnceLock<Validator> = OnceLock::new();
    VALIDATOR.get_or_init(|| Validator::new(schema.clone()))
}

fn static_action_uid() -> Option<&'static EntityUid> {
    ACTION_UID
        .get_or_init(|| {
            let type_name = EntityTypeName::from_str(ACTION_TYPE).ok()?;
            Some(EntityUid::from_type_name_and_id(
                type_name,
                EntityId::new(ACTION_ID),
            ))
        })
        .as_ref()
}

fn static_request_uid() -> Option<&'static EntityUid> {
    REQUEST_UID
        .get_or_init(|| {
            let type_name = EntityTypeName::from_str(REQUEST_TYPE).ok()?;
            Some(EntityUid::from_type_name_and_id(
                type_name,
                EntityId::new(REQUEST_ID),
            ))
        })
        .as_ref()
}

fn static_request_entity() -> Option<&'static Entity> {
    REQUEST_ENTITY
        .get_or_init(|| {
            let uid = static_request_uid()?.clone();
            Some(Entity::new_no_attrs(uid, HashSet::new()))
        })
        .as_ref()
}

impl CompiledGrants {
    /// Validate and compile `grants` to Cedar.
    pub(crate) fn compile(grants: &[CapabilityGrant]) -> Result<Self, AuthzError> {
        let schema = capability_schema()?;

        let mut diagnostics = Vec::new();
        let mut policies = PolicySet::new();
        for (index, grant) in grants.iter().enumerate() {
            let id = format!("grant{index}");
            let mut grant_diagnostics = validate_grant(grant);
            if grant_diagnostics.is_empty() {
                let Some(text) = lower_grant(grant) else {
                    continue;
                };
                match Policy::parse(Some(PolicyId::new(&id)), &text) {
                    Ok(policy) => {
                        if let Err(error) = policies.add(policy) {
                            grant_diagnostics.push(AuthzDiagnostic::new(
                                AuthzCode::PolicyParse,
                                error.to_string(),
                            ));
                        }
                    }
                    Err(error) => grant_diagnostics.push(AuthzDiagnostic::new(
                        AuthzCode::PolicyParse,
                        error.to_string(),
                    )),
                }
            }
            diagnostics.extend(
                grant_diagnostics
                    .into_iter()
                    .map(|diagnostic| diagnostic.for_policy(id.as_str())),
            );
        }
        if diagnostics.is_empty() && !policies.is_empty() {
            let result = capability_validator(schema).validate(&policies, ValidationMode::Strict);
            for error in result.validation_errors() {
                diagnostics.push(
                    AuthzDiagnostic::new(AuthzCode::PolicyInvalid, error.to_string())
                        .for_policy(error.policy_id().to_string()),
                );
            }
            crate::admit::sort_diagnostics(&mut diagnostics);
        }
        if diagnostics.is_empty() {
            Ok(Self { schema, policies })
        } else {
            Err(AuthzError::new(diagnostics))
        }
    }

    /// Whether some grant matches. Any construction or evaluation error is
    /// `false` (fail closed).
    pub(crate) fn allows(
        &self,
        query: &CapabilityQuery<'_>,
        scope_expr: Option<&RestrictedExpression>,
    ) -> bool {
        if self.policies.is_empty() {
            return false;
        }
        let Some(scope_expr) = scope_expr else {
            return false;
        };
        self.evaluate(query, scope_expr).unwrap_or(false)
    }

    fn evaluate(
        &self,
        query: &CapabilityQuery<'_>,
        scope_expr: &RestrictedExpression,
    ) -> Option<bool> {
        let subject = cached_uid(&SUBJECT_NAME, SUBJECT_TYPE, query.subject_id)?;
        let attr_cap = 1_usize.saturating_add(usize::from(query.agent_session_id.is_some()));
        let mut attrs = HashMap::with_capacity(attr_cap);
        attrs.insert(
            "kind".to_owned(),
            RestrictedExpression::new_string(query.actor_kind.to_owned()),
        );
        if let Some(session) = query.agent_session_id {
            attrs.insert(
                "session".to_owned(),
                RestrictedExpression::new_string(session.to_owned()),
            );
        }
        let subject_entity = Entity::new(subject.clone(), attrs, HashSet::new()).ok()?;
        let request_uid = static_request_uid()?.clone();
        let request_entity = static_request_entity()?.clone();
        let entities =
            Entities::from_entities([subject_entity, request_entity], Some(self.schema)).ok()?;

        let pair_cap = 2_usize.saturating_add(usize::from(query.binding.is_some()));
        let mut pairs = Vec::with_capacity(pair_cap);
        pairs.push(("scope".to_owned(), scope_expr.clone()));
        pairs.push((
            "capability".to_owned(),
            RestrictedExpression::new_string(query.capability.to_owned()),
        ));
        if let Some(binding) = query.binding {
            pairs.push(("binding".to_owned(), binding_record(binding)?));
        }
        let context = Context::from_pairs(pairs).ok()?;
        let action = static_action_uid()?.clone();
        let request =
            Request::new(subject, action, request_uid, context, Some(self.schema)).ok()?;
        let response = Authorizer::new().is_authorized(&request, &self.policies, &entities);
        Some(
            response.decision() == Decision::Allow
                && response.diagnostics().errors().next().is_none(),
        )
    }
}

pub(crate) fn cached_uid(
    cache: &OnceLock<Option<EntityTypeName>>,
    entity_type: &str,
    id: &str,
) -> Option<EntityUid> {
    let type_name = cache
        .get_or_init(|| EntityTypeName::from_str(entity_type).ok())
        .clone()?;
    Some(EntityUid::from_type_name_and_id(
        type_name,
        EntityId::new(id),
    ))
}

/// A `Norn::Scope`-shaped record of the present dimensions.
pub(crate) fn scope_record(scope: &ScopeKey) -> Option<RestrictedExpression> {
    RestrictedExpression::new_record(scope.dimensions().map(|(name, value)| {
        (
            name.to_owned(),
            RestrictedExpression::new_string(value.to_owned()),
        )
    }))
    .ok()
}

fn binding_record(binding: &CommitBinding) -> Option<RestrictedExpression> {
    let cap = 8_usize.saturating_add(usize::from(binding.artifact_version.is_some()));
    let mut fields = Vec::with_capacity(cap);
    for (name, value) in binding.required() {
        fields.push((
            name.to_owned(),
            RestrictedExpression::new_string(value.to_owned()),
        ));
    }
    if let Some(version) = &binding.artifact_version {
        fields.push((
            "artifactVersion".to_owned(),
            RestrictedExpression::new_string(version.clone()),
        ));
    }
    RestrictedExpression::new_record(fields).ok()
}

fn validate_grant(grant: &CapabilityGrant) -> Vec<AuthzDiagnostic> {
    let mut diagnostics = Vec::new();
    let mut invalid = |message: &str| {
        diagnostics.push(AuthzDiagnostic::new(AuthzCode::GrantInvalid, message));
    };
    if !is_exact_value(&grant.subject_id) {
        invalid("subject_id must be one exact, non-wildcard value");
    }
    if grant
        .agent_session_id
        .as_deref()
        .is_some_and(|session| !is_exact_value(session))
    {
        invalid("agent_session_id must be omitted or one exact, non-wildcard value");
    }
    if let Some(scope) = &grant.scope
        && !scope.is_exact()
    {
        invalid("scope dimensions must be omitted or one exact, non-wildcard value");
    }
    if grant.capabilities.is_empty() {
        invalid("a grant must declare at least one capability");
    }
    if grant
        .capabilities
        .iter()
        .any(|capability| !is_exact_value(capability))
    {
        invalid("a grant capability must be one exact, non-wildcard value");
    }
    if let Some(binding) = &grant.binding
        && (!binding
            .required()
            .iter()
            .all(|(_, value)| is_exact_value(value))
            || binding
                .artifact_version
                .as_deref()
                .is_some_and(|version| !is_exact_value(version)))
    {
        invalid("binding fields must be exact, non-wildcard values");
    }
    diagnostics
}

/// One `permit` per grant; `None` for a scope-less grant (never matches).
fn lower_grant(grant: &CapabilityGrant) -> Option<String> {
    let scope = grant.scope.as_ref()?;
    let subject = cached_uid(&SUBJECT_NAME, SUBJECT_TYPE, &grant.subject_id)?;
    let action = static_action_uid()?;
    let mut conjuncts = vec![format!(
        "principal.kind == {}",
        string_literal(grant.actor_kind.as_str())
    )];
    conjuncts.push(optional_equals(
        "principal",
        "session",
        grant.agent_session_id.as_deref(),
    ));
    conjuncts.push(format!(
        "context.scope.org == {}",
        string_literal(&scope.org)
    ));
    for (name, value) in scope.optional_dimensions() {
        conjuncts.push(optional_equals("context.scope", name, value));
    }
    let capabilities: Vec<String> = grant
        .capabilities
        .iter()
        .map(|capability| string_literal(capability.as_str()))
        .collect();
    conjuncts.push(format!(
        "[{}].contains(context.capability)",
        capabilities.join(", ")
    ));
    match &grant.binding {
        None => conjuncts.push("!(context has binding)".to_owned()),
        Some(binding) => {
            conjuncts.push("context has binding".to_owned());
            for (name, value) in binding.required() {
                conjuncts.push(format!(
                    "context.binding.{name} == {}",
                    string_literal(value)
                ));
            }
            conjuncts.push(optional_equals(
                "context.binding",
                "artifactVersion",
                binding.artifact_version.as_deref(),
            ));
        }
    }
    Some(format!(
        "permit (\n  principal == {subject},\n  action == {action},\n  resource\n)\nwhen {{\n  {}\n}};\n",
        conjuncts.join(" &&\n  ")
    ))
}

/// Exact optional member: present and equal, or absent on both sides.
fn optional_equals(record: &str, name: &str, value: Option<&str>) -> String {
    match value {
        Some(value) => format!(
            "({record} has {name} && {record}.{name} == {})",
            string_literal(value)
        ),
        None => format!("!({record} has {name})"),
    }
}
