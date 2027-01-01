use std::collections::HashMap;
use std::str::FromStr;
use std::sync::OnceLock;

use cedar_policy::{EntityId, EntityTypeName, EntityUid, RestrictedExpression};

use crate::diag::{AuthzCode, AuthzDiagnostic, AuthzError};
use crate::permission_core::Permissions;
use crate::request::{ActorKind, CapabilityGrant, CommitBinding, ScopeKey, is_exact_value};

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

const INDEX_THRESHOLD: usize = 4;

#[derive(Debug, Clone)]
struct ValidatedGrant {
    subject_id: String,
    actor_kind: ActorKind,
    agent_session_id: Option<String>,
    scope: ScopeKey,
    capabilities: Permissions,
    binding: Option<CommitBinding>,
}

impl ValidatedGrant {
    fn matches(&self, query: &CapabilityQuery<'_>, scope: &ScopeKey, id: u64) -> bool {
        self.actor_kind == query.actor_kind
            && self.subject_id == query.subject_id
            && self.agent_session_id.as_deref() == query.agent_session_id
            && self.scope == *scope
            && self.binding.as_ref() == query.binding
            && self.capabilities.allows(id)
    }
}

#[derive(Debug, Clone)]
pub(crate) struct CompiledGrants {
    grants: Vec<ValidatedGrant>,
    names: HashMap<String, u64>,
    by_subject: Option<HashMap<String, Vec<usize>>>,
}

pub(crate) struct CapabilityQuery<'a> {
    pub(crate) subject_id: &'a str,
    pub(crate) actor_kind: ActorKind,
    pub(crate) agent_session_id: Option<&'a str>,
    pub(crate) capability: &'a str,
    pub(crate) binding: Option<&'a CommitBinding>,
}

impl CompiledGrants {
    pub(crate) fn compile(grants: &[CapabilityGrant]) -> Result<Self, AuthzError> {
        let mut diagnostics = Vec::new();
        let mut validated = Vec::with_capacity(grants.len());
        let mut names = HashMap::<String, u64>::new();
        let mut ids = Vec::new();
        for (index, grant) in grants.iter().enumerate() {
            let grant_diagnostics = validate_grant(grant);
            if grant_diagnostics.is_empty() {
                if let Some(scope) = &grant.scope {
                    ids.clear();
                    for name in &grant.capabilities {
                        let id = if let Some(id) = names.get(name) {
                            *id
                        } else {
                            let next = u64::try_from(names.len()).unwrap_or_else(|_| {
                                unreachable!("catalogue index exceeds address space")
                            });
                            names.insert(name.clone(), next);
                            next
                        };
                        ids.push(id);
                    }
                    validated.push(ValidatedGrant {
                        subject_id: grant.subject_id.clone(),
                        actor_kind: grant.actor_kind,
                        agent_session_id: grant.agent_session_id.clone(),
                        scope: scope.clone(),
                        capabilities: Permissions::from_ids(&ids),
                        binding: grant.binding.clone(),
                    });
                }
            } else {
                let id = format!("grant{index}");
                diagnostics.extend(
                    grant_diagnostics
                        .into_iter()
                        .map(|diagnostic| diagnostic.for_policy(id.as_str())),
                );
            }
        }
        if !diagnostics.is_empty() {
            return Err(AuthzError::new(diagnostics));
        }
        let by_subject = if validated.len() > INDEX_THRESHOLD {
            let mut index: HashMap<String, Vec<usize>> = HashMap::with_capacity(validated.len());
            for (pos, grant) in validated.iter().enumerate() {
                index.entry(grant.subject_id.clone()).or_default().push(pos);
            }
            Some(index)
        } else {
            None
        };
        Ok(Self {
            grants: validated,
            names,
            by_subject,
        })
    }

    pub(crate) fn allows(&self, query: &CapabilityQuery<'_>, scope: &ScopeKey) -> bool {
        let Some(&id) = self.names.get(query.capability) else {
            return false;
        };
        if let Some(index) = &self.by_subject {
            let Some(positions) = index.get(query.subject_id) else {
                return false;
            };
            positions.iter().any(|&pos| {
                self.grants
                    .get(pos)
                    .is_some_and(|grant| grant.matches(query, scope, id))
            })
        } else {
            self.grants
                .iter()
                .any(|grant| grant.matches(query, scope, id))
        }
    }
}

pub(crate) fn allows_grants(
    grants: &[CapabilityGrant],
    query: &CapabilityQuery<'_>,
    scope: &ScopeKey,
) -> bool {
    if grants.is_empty() || !grants.iter().all(grant_is_valid) {
        return false;
    }
    grants.iter().any(|grant| {
        grant.scope.as_ref() == Some(scope)
            && grant.actor_kind == query.actor_kind
            && grant.subject_id == query.subject_id
            && grant.agent_session_id.as_deref() == query.agent_session_id
            && grant.binding.as_ref() == query.binding
            && grant
                .capabilities
                .iter()
                .any(|capability| capability == query.capability)
    })
}

pub(crate) fn allows_direct_grant(
    subject_id: &str,
    actor_kind: ActorKind,
    grant_scope: &ScopeKey,
    capabilities: &[&str],
    query: &CapabilityQuery<'_>,
    request_scope: &ScopeKey,
) -> bool {
    if !is_exact_value(subject_id)
        || !grant_scope.is_exact()
        || capabilities.is_empty()
        || !capabilities.iter().all(|cap| is_exact_value(cap))
    {
        return false;
    }
    actor_kind == query.actor_kind
        && subject_id == query.subject_id
        && query.agent_session_id.is_none()
        && query.binding.is_none()
        && grant_scope == request_scope
        && capabilities.contains(&query.capability)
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

pub(crate) fn scope_record(scope: &ScopeKey) -> Option<RestrictedExpression> {
    RestrictedExpression::new_record(scope.dimensions().map(|(name, value)| {
        (
            name.to_owned(),
            RestrictedExpression::new_string(value.to_owned()),
        )
    }))
    .ok()
}

fn grant_is_valid(grant: &CapabilityGrant) -> bool {
    is_exact_value(&grant.subject_id)
        && grant.agent_session_id.as_deref().is_none_or(is_exact_value)
        && grant.scope.as_ref().is_none_or(ScopeKey::is_exact)
        && !grant.capabilities.is_empty()
        && grant
            .capabilities
            .iter()
            .all(|capability| is_exact_value(capability))
        && grant.binding.as_ref().is_none_or(|binding| {
            binding
                .required()
                .iter()
                .all(|(_, value)| is_exact_value(value))
                && binding
                    .artifact_version
                    .as_deref()
                    .is_none_or(is_exact_value)
        })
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

#[cfg(test)]
mod differential_tests {
    use std::collections::{HashMap, HashSet};
    use std::str::FromStr;
    use std::sync::OnceLock;

    use cedar_policy::{
        Authorizer, Context, Decision, Entities, Entity, EntityId, EntityTypeName, EntityUid,
        Policy, PolicyId, PolicySet, Request, RestrictedExpression, Schema, ValidationMode,
        Validator,
    };

    use super::{
        CAPABILITY_SCHEMA, CapabilityQuery, CompiledGrants, allows_direct_grant, allows_grants,
        cached_uid, scope_record, validate_grant,
    };
    use crate::lower::string_literal;
    use crate::request::{ActorKind, CapabilityGrant, CommitBinding, ScopeKey};

    const SUBJECT_TYPE: &str = "NornCap::Subject";
    const REQUEST_TYPE: &str = "NornCap::Request";
    const ACTION_TYPE: &str = "NornCap::Action";
    const ACTION_ID: &str = "use";
    const REQUEST_ID: &str = "request";

    static SUBJECT_NAME: OnceLock<Option<EntityTypeName>> = OnceLock::new();
    static REQUEST_UID: OnceLock<Option<EntityUid>> = OnceLock::new();
    static ACTION_UID: OnceLock<Option<EntityUid>> = OnceLock::new();

    fn cedar_schema() -> &'static Schema {
        static SCHEMA: OnceLock<Schema> = OnceLock::new();
        SCHEMA.get_or_init(|| {
            let (schema, warnings) = Schema::from_cedarschema_str(CAPABILITY_SCHEMA)
                .unwrap_or_else(|e| {
                    unreachable!("capability schema must parse: {e}");
                });
            assert_eq!(warnings.count(), 0);
            schema
        })
    }

    fn action_uid() -> EntityUid {
        ACTION_UID
            .get_or_init(|| {
                Some(EntityUid::from_type_name_and_id(
                    EntityTypeName::from_str(ACTION_TYPE).ok()?,
                    EntityId::new(ACTION_ID),
                ))
            })
            .clone()
            .unwrap_or_else(|| unreachable!("action uid"))
    }

    fn request_uid() -> EntityUid {
        REQUEST_UID
            .get_or_init(|| {
                Some(EntityUid::from_type_name_and_id(
                    EntityTypeName::from_str(REQUEST_TYPE).ok()?,
                    EntityId::new(REQUEST_ID),
                ))
            })
            .clone()
            .unwrap_or_else(|| unreachable!("request uid"))
    }

    fn optional_equals(record: &str, name: &str, value: Option<&str>) -> String {
        match value {
            Some(value) => format!(
                "({record} has {name} && {record}.{name} == {})",
                string_literal(value)
            ),
            None => format!("!({record} has {name})"),
        }
    }

    fn lower_grant(grant: &CapabilityGrant) -> Option<String> {
        let scope = grant.scope.as_ref()?;
        let subject = cached_uid(&SUBJECT_NAME, SUBJECT_TYPE, &grant.subject_id)?;
        let action = action_uid();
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

    fn binding_record(binding: &CommitBinding) -> Option<RestrictedExpression> {
        let mut fields = Vec::new();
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

    fn cedar_reference_allows(
        grants: &[CapabilityGrant],
        query: &CapabilityQuery<'_>,
        scope: &ScopeKey,
    ) -> Result<bool, ()> {
        let schema = cedar_schema();
        let mut policies = PolicySet::new();
        for (index, grant) in grants.iter().enumerate() {
            if !validate_grant(grant).is_empty() {
                return Err(());
            }
            if let Some(text) = lower_grant(grant) {
                let policy = Policy::parse(Some(PolicyId::new(format!("grant{index}"))), &text)
                    .map_err(|_err| ())?;
                policies.add(policy).map_err(|_err| ())?;
            }
        }
        if policies.is_empty() {
            return Ok(false);
        }
        let result = Validator::new(schema.clone()).validate(&policies, ValidationMode::Strict);
        if result.validation_errors().next().is_some() {
            return Err(());
        }
        let subject = cached_uid(&SUBJECT_NAME, SUBJECT_TYPE, query.subject_id).ok_or(())?;
        let mut attrs = HashMap::new();
        attrs.insert(
            "kind".to_owned(),
            RestrictedExpression::new_string(query.actor_kind.as_str().to_owned()),
        );
        if let Some(session) = query.agent_session_id {
            attrs.insert(
                "session".to_owned(),
                RestrictedExpression::new_string(session.to_owned()),
            );
        }
        let subject_entity =
            Entity::new(subject.clone(), attrs, HashSet::new()).map_err(|_err| ())?;
        let req_uid = request_uid();
        let req_entity = Entity::new_no_attrs(req_uid.clone(), HashSet::new());
        let entities = Entities::from_entities([subject_entity, req_entity], Some(schema))
            .map_err(|_err| ())?;
        let mut pairs = vec![
            ("scope".to_owned(), scope_record(scope).ok_or(())?),
            (
                "capability".to_owned(),
                RestrictedExpression::new_string(query.capability.to_owned()),
            ),
        ];
        if let Some(binding) = query.binding {
            pairs.push(("binding".to_owned(), binding_record(binding).ok_or(())?));
        }
        let context = Context::from_pairs(pairs).map_err(|_err| ())?;
        let request = Request::new(subject, action_uid(), req_uid, context, Some(schema))
            .map_err(|_err| ())?;
        let response = Authorizer::new().is_authorized(&request, &policies, &entities);
        Ok(response.decision() == Decision::Allow
            && response.diagnostics().errors().next().is_none())
    }

    fn make_scope(org: &str, env: Option<&str>, tenant: Option<&str>) -> ScopeKey {
        ScopeKey {
            org: org.to_owned(),
            tenant: tenant.map(str::to_owned),
            workspace: None,
            environment: env.map(str::to_owned),
            business_unit: None,
        }
    }

    fn make_binding(artifact_version: Option<&str>) -> CommitBinding {
        CommitBinding {
            action_id: "sales.approve".to_owned(),
            resource_kind: "sales.Order".to_owned(),
            resource_id: "ord-1".to_owned(),
            artifact_version: artifact_version.map(str::to_owned),
            policy_id: "pol-1".to_owned(),
            policy_version: "1".to_owned(),
            resource_version: "2".to_owned(),
            authorization_epoch: "3".to_owned(),
            evaluated_at_logical_time: "100".to_owned(),
        }
    }

    #[test]
    fn permission_names_stay_with_their_exact_grant() {
        let own = make_scope("org", Some("test"), Some("a"));
        let other = make_scope("org", Some("test"), Some("b"));
        let binding = make_binding(Some("v1"));
        let changed = make_binding(Some("v2"));
        let mut scopes = vec![
            own.clone(),
            other.clone(),
            make_scope("other", Some("test"), Some("a")),
            make_scope("org", None, Some("a")),
        ];
        scopes.push(ScopeKey {
            workspace: Some("one".into()),
            ..own.clone()
        });
        scopes.push(ScopeKey {
            business_unit: Some("two".into()),
            ..own.clone()
        });
        crate::check_property([4_usize, 5], |count| {
            let grant = |scope: Option<&ScopeKey>, capabilities: Vec<String>| CapabilityGrant {
                subject_id: "reader".into(),
                actor_kind: ActorKind::User,
                agent_session_id: None,
                scope: scope.cloned(),
                capabilities,
                binding: None,
            };
            let mut grants = vec![
                grant(Some(&own), (0..=64).map(|id| format!("cap.{id}")).collect()),
                grant(Some(&other), vec!["cap.65".into(), "cap.65".into()]),
                grant(None, vec!["cap.66".into()]),
                CapabilityGrant {
                    subject_id: "observer".into(),
                    ..grant(Some(&own), vec!["cap.69".into()])
                },
                CapabilityGrant {
                    agent_session_id: Some("one".into()),
                    binding: Some(binding.clone()),
                    ..grant(Some(&own), vec!["cap.67".into()])
                },
            ];
            if count == 5 {
                grants.push(grant(Some(&other), vec!["cap.68".into()]));
            }
            for reverse in [false, true] {
                if reverse {
                    grants.reverse();
                }
                let Ok(compiled) = CompiledGrants::compile(&grants) else {
                    unreachable!("valid exact grants")
                };
                assert_eq!(compiled.by_subject.is_some(), count == 5);
                for id in 0..=70 {
                    let name = format!("cap.{id}");
                    for scope in &scopes {
                        for session in [None, Some("one"), Some("other")] {
                            for bound in [None, Some(&binding), Some(&changed)] {
                                for actor_kind in [ActorKind::User, ActorKind::Service] {
                                    let query = CapabilityQuery {
                                        subject_id: "reader",
                                        actor_kind,
                                        agent_session_id: session,
                                        capability: &name,
                                        binding: bound,
                                    };
                                    let expected = actor_kind == ActorKind::User
                                        && if id == 67 {
                                            scope == &own
                                                && session == Some("one")
                                                && bound == Some(&binding)
                                        } else {
                                            session.is_none()
                                                && bound.is_none()
                                                && ((id <= 64 && scope == &own)
                                                    || (scope == &other
                                                        && (id == 65 || (id == 68 && count == 5))))
                                        };
                                    assert_eq!(compiled.allows(&query, scope), expected);
                                    assert_eq!(allows_grants(&grants, &query, scope), expected);
                                }
                            }
                        }
                    }
                }
            }
            grants.push(grant(Some(&other), vec!["*".into()]));
            assert!(CompiledGrants::compile(&grants).is_err());
        });
    }

    fn test_grant_sets(
        base_scope: &ScopeKey,
        alt_scope: &ScopeKey,
        tenant_scope: &ScopeKey,
        bound_a: &CommitBinding,
        bound_b: &CommitBinding,
    ) -> Vec<Vec<CapabilityGrant>> {
        vec![
            vec![],
            vec![CapabilityGrant {
                subject_id: "user:alice".to_owned(),
                actor_kind: ActorKind::User,
                agent_session_id: None,
                scope: None,
                capabilities: vec!["norn.read.values".to_owned()],
                binding: None,
            }],
            vec![CapabilityGrant {
                subject_id: "user:alice".to_owned(),
                actor_kind: ActorKind::User,
                agent_session_id: None,
                scope: Some(base_scope.clone()),
                capabilities: vec![
                    "norn.read.population".to_owned(),
                    "norn.read.values".to_owned(),
                ],
                binding: None,
            }],
            vec![
                CapabilityGrant {
                    subject_id: "user:alice".to_owned(),
                    actor_kind: ActorKind::User,
                    agent_session_id: Some("sess-1".to_owned()),
                    scope: Some(base_scope.clone()),
                    capabilities: vec!["sales.approve".to_owned()],
                    binding: Some(bound_a.clone()),
                },
                CapabilityGrant {
                    subject_id: "user:alice".to_owned(),
                    actor_kind: ActorKind::User,
                    agent_session_id: None,
                    scope: Some(tenant_scope.clone()),
                    capabilities: vec!["sales.approve".to_owned()],
                    binding: Some(bound_b.clone()),
                },
                CapabilityGrant {
                    subject_id: "service:bot".to_owned(),
                    actor_kind: ActorKind::Service,
                    agent_session_id: None,
                    scope: Some(base_scope.clone()),
                    capabilities: vec!["norn.read.values".to_owned()],
                    binding: None,
                },
                CapabilityGrant {
                    subject_id: "user:bob".to_owned(),
                    actor_kind: ActorKind::User,
                    agent_session_id: None,
                    scope: Some(alt_scope.clone()),
                    capabilities: vec!["norn.read.population".to_owned()],
                    binding: None,
                },
                CapabilityGrant {
                    subject_id: "user:carol".to_owned(),
                    actor_kind: ActorKind::User,
                    agent_session_id: None,
                    scope: Some(base_scope.clone()),
                    capabilities: vec!["sales.approve".to_owned()],
                    binding: None,
                },
            ],
            vec![CapabilityGrant {
                subject_id: "*".to_owned(),
                actor_kind: ActorKind::User,
                agent_session_id: None,
                scope: Some(base_scope.clone()),
                capabilities: vec!["norn.read.values".to_owned()],
                binding: None,
            }],
        ]
    }

    #[test]
    #[allow(
        clippy::too_many_lines,
        reason = "table-driven differential equivalence matrix against Cedar lower_grant"
    )]
    fn rust_grant_matcher_matches_cedar_lower_grant_equivalently() {
        let base_scope = make_scope("org_a", Some("prod"), None);
        let alt_scope = make_scope("org_a", Some("dev"), None);
        let tenant_scope = make_scope("org_a", Some("prod"), Some("t1"));
        let bound_a = make_binding(None);
        let bound_b = make_binding(Some("v1"));
        let grant_sets =
            test_grant_sets(&base_scope, &alt_scope, &tenant_scope, &bound_a, &bound_b);

        let queries = [
            (
                CapabilityQuery {
                    subject_id: "user:alice",
                    actor_kind: ActorKind::User,
                    agent_session_id: None,
                    capability: "norn.read.values",
                    binding: None,
                },
                &base_scope,
            ),
            (
                CapabilityQuery {
                    subject_id: "user:alice",
                    actor_kind: ActorKind::Service,
                    agent_session_id: None,
                    capability: "norn.read.values",
                    binding: None,
                },
                &base_scope,
            ),
            (
                CapabilityQuery {
                    subject_id: "user:alice",
                    actor_kind: ActorKind::User,
                    agent_session_id: Some("sess-1"),
                    capability: "sales.approve",
                    binding: Some(&bound_a),
                },
                &base_scope,
            ),
            (
                CapabilityQuery {
                    subject_id: "user:alice",
                    actor_kind: ActorKind::User,
                    agent_session_id: None,
                    capability: "sales.approve",
                    binding: Some(&bound_a),
                },
                &base_scope,
            ),
            (
                CapabilityQuery {
                    subject_id: "user:alice",
                    actor_kind: ActorKind::User,
                    agent_session_id: None,
                    capability: "sales.approve",
                    binding: Some(&bound_b),
                },
                &tenant_scope,
            ),
            (
                CapabilityQuery {
                    subject_id: "user:alice",
                    actor_kind: ActorKind::User,
                    agent_session_id: None,
                    capability: "sales.approve",
                    binding: Some(&bound_a),
                },
                &tenant_scope,
            ),
            (
                CapabilityQuery {
                    subject_id: "service:bot",
                    actor_kind: ActorKind::Service,
                    agent_session_id: None,
                    capability: "norn.read.values",
                    binding: None,
                },
                &base_scope,
            ),
            (
                CapabilityQuery {
                    subject_id: "service:bot",
                    actor_kind: ActorKind::Service,
                    agent_session_id: None,
                    capability: "norn.read.values",
                    binding: None,
                },
                &alt_scope,
            ),
        ];

        for grants in &grant_sets {
            let compiled = CompiledGrants::compile(grants);
            for (query, scope) in &queries {
                let cedar = cedar_reference_allows(grants, query, scope);
                assert_eq!(compiled.is_ok(), cedar.is_ok());
                let expected = cedar.unwrap_or(false);
                assert_eq!(
                    compiled.as_ref().is_ok_and(|g| g.allows(query, scope)),
                    expected
                );
                assert_eq!(allows_grants(grants, query, scope), expected);
            }
        }

        let direct_caps = ["norn.read.population", "norn.read.values"];
        for (query, scope) in &queries {
            let single = [CapabilityGrant {
                subject_id: "user:alice".to_owned(),
                actor_kind: ActorKind::User,
                agent_session_id: None,
                scope: Some(base_scope.clone()),
                capabilities: direct_caps.iter().map(|s| (*s).to_owned()).collect(),
                binding: None,
            }];
            let expected = cedar_reference_allows(&single, query, scope).unwrap_or(false);
            assert_eq!(
                allows_direct_grant(
                    "user:alice",
                    ActorKind::User,
                    &base_scope,
                    &direct_caps,
                    query,
                    scope
                ),
                expected
            );
        }
    }
}
