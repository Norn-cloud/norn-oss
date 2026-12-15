use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use ed25519_dalek::{Signer as _, SigningKey};
use norn_authz::cedar_projection::{CedarPrincipalAttribute, CedarSchemaProjection};
use norn_authz::{
    AccessRequest, ActorKind, AttrValue, AuthzSchema, Binding, CapabilityGrant, Pdp, ResourceInput,
    ScopeKey, UnboundProfile, ValidatedPolicySet, VerifiedPrincipal,
};
use norn_ir::access::AccessIr;
use norn_ir::canonical::{HashProfile, canonical_json_of};
use norn_kernel::ActionCallRecord;

use crate::authz::{
    Authorize, Capability, CapabilityToken, DENIED, Decision, ObjectRef, authority, hex,
};
use crate::decide::{ActionMsg, Principal};
use crate::defs::{Definitions, DefsError};

pub struct Policies {
    compiled: BTreeMap<String, (ValidatedPolicySet, String)>,
    principal_attrs: BTreeMap<String, BTreeMap<String, CedarPrincipalAttribute>>,
    scope: ScopeKey,
}

pub struct Grant<'a> {
    pub now_ms: u64,
    pub ttl_ms: u64,
    pub nonce: String,
    pub key: &'a SigningKey,
}

crate::string_error!(IssueError);

impl Policies {
    pub fn compile(
        cedar_schema: &str,
        access: &[AccessIr],
        scope: &BTreeMap<String, String>,
    ) -> Result<Self, DefsError> {
        let fail = |what: &str, detail: &dyn fmt::Display| DefsError(format!("{what}: {detail}"));
        let schema = AuthzSchema::from_projected_cedarschema(cedar_schema)
            .map_err(|e| fail("cedar schema", &e))?;
        let mut compiled = BTreeMap::new();
        for policy in access {
            let set =
                norn_authz::compile(&schema, policy).map_err(|e| fail("access policy", &e))?;
            let bytes = canonical_json_of(policy).map_err(|e| fail("access policy", &e))?;
            let hash = format!("sha256:{}", HashProfile::Norn1.hash_canonical_bytes(&bytes));
            compiled.insert(policy.policy_id.clone(), (set, hash));
        }
        Ok(Self {
            compiled,
            principal_attrs: BTreeMap::new(),
            scope: scope_key(scope.clone())?,
        })
    }

    /// Compile policies against a full `EntityIR` Cedar schema projection so
    /// rules with resource or principal-attribute comparisons (such as
    /// separation of duties) validate cleanly.
    pub fn compile_projected(
        cedar_fragments: &[&str],
        projection: &CedarSchemaProjection,
        access: &[AccessIr],
        scope: &BTreeMap<String, String>,
    ) -> Result<Self, DefsError> {
        let fail = |what: &str, detail: &dyn fmt::Display| DefsError(format!("{what}: {detail}"));
        let schema = AuthzSchema::from_projected_cedarschema_fragments(cedar_fragments)
            .map_err(|e| fail("cedar schema", &e))?;
        let mut compiled = BTreeMap::new();
        let mut principal_attrs = BTreeMap::new();
        for policy in access {
            let inferred =
                norn_authz::infer_principal_attributes(std::slice::from_ref(policy), projection)
                    .map_err(|e| fail("access policy", &e))?;
            let set = norn_authz::compile_all_projected(
                &schema,
                std::slice::from_ref(policy),
                projection,
            )
            .map_err(|e| fail("access policy", &e))?;
            let bytes = canonical_json_of(policy).map_err(|e| fail("access policy", &e))?;
            let hash = format!("sha256:{}", HashProfile::Norn1.hash_canonical_bytes(&bytes));
            principal_attrs.insert(policy.policy_id.clone(), inferred);
            compiled.insert(policy.policy_id.clone(), (set, hash));
        }
        Ok(Self {
            compiled,
            principal_attrs,
            scope: scope_key(scope.clone())?,
        })
    }

    pub fn for_definitions(defs: &Definitions, access: &[AccessIr]) -> Result<Self, DefsError> {
        let cedar = |name: &str| name.replace('.', "::");
        let mut entities: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        let mut actions = Vec::new();
        for (id, action) in &defs.actions {
            let mut resources = BTreeSet::new();
            for binding in &action.def.contract.bindings {
                let name = binding.object_type.as_str();
                let (namespace, entity) = name.rsplit_once('.').unwrap_or(("Norn", name));
                entities
                    .entry(cedar(namespace))
                    .or_default()
                    .insert(format!("entity {entity} = {{ scope: Norn::Scope }};"));
                resources.insert(cedar(name));
            }
            let resources = resources.into_iter().collect::<Vec<_>>().join(", ");
            actions.push(format!("action \"{id}\" appliesTo {{ principal: [Actor], resource: [{resources}], context: {{ scope: Scope }} }};"));
        }
        let namespaces = entities.iter().map(|(namespace, declared)| {
            let declared = declared.iter().cloned().collect::<Vec<_>>().join(" ");
            format!("namespace {namespace} {{ {declared} }}")
        });
        let schema = namespaces
            .chain(std::iter::once(format!(
                "namespace Norn {{ entity Actor in [Role] = {{ scope: Scope }}; {} }}",
                actions.join(" ")
            )))
            .collect::<Vec<_>>()
            .join("\n");
        let governed: Vec<AccessIr> = access
            .iter()
            .map(|policy| AccessIr {
                rules: policy
                    .rules
                    .iter()
                    .filter(|rule| rule.actions.iter().all(|id| defs.actions.contains_key(id)))
                    .cloned()
                    .collect(),
                ..policy.clone()
            })
            .collect();
        Self::compile(&schema, &governed, &defs.scope)
    }

    #[must_use]
    pub fn hashes(&self) -> BTreeMap<String, String> {
        self.compiled
            .iter()
            .map(|(id, (_, hash))| (id.clone(), hash.clone()))
            .collect()
    }

    pub fn issue(
        &self,
        defs: &Definitions,
        principal: &Principal,
        msg: &ActionMsg,
        grant: Grant<'_>,
    ) -> Result<CapabilityToken, IssueError> {
        let unknown = || IssueError(format!("{} is not a declared action", msg.action_id));
        let action = defs.actions.get(&msg.action_id).ok_or_else(unknown)?;
        let binding = action.trigger().ok_or_else(unknown)?;
        let object = ObjectRef {
            object_type: action
                .binding_type(binding)
                .ok_or_else(unknown)?
                .as_str()
                .to_owned(),
            key: msg
                .ids
                .get(binding)
                .ok_or_else(|| IssueError(format!("/ids/{binding} is missing")))?
                .clone(),
        };
        let (_, policy_hash) = self
            .compiled
            .get(&action.def.access)
            .ok_or_else(|| IssueError(format!("no access policy {}", action.def.access)))?;
        let decision = if self.allows(defs, &action.def.access, principal, &msg.action_id, &object)
        {
            Decision::Allow
        } else {
            Decision::Deny
        };
        let claims = Capability {
            actor: principal.subject.clone(),
            kind: principal.kind.clone(),
            roles: authority(principal),
            action_id: msg.action_id.clone(),
            object: Some(object),
            scope: defs.scope.clone(),
            decision,
            issued_ms: grant.now_ms,
            expires_ms: grant.now_ms.saturating_add(grant.ttl_ms),
            nonce: grant.nonce,
            policy_hash: policy_hash.clone(),
        };
        let bytes = claims
            .signing_bytes()
            .ok_or_else(|| IssueError("the capability does not encode canonically".to_owned()))?;
        let signature = hex(&grant.key.sign(&bytes).to_bytes());
        Ok(CapabilityToken { claims, signature })
    }

    fn allows(
        &self,
        defs: &Definitions,
        access: &str,
        principal: &Principal,
        action_id: &str,
        object: &ObjectRef,
    ) -> bool {
        let (Some(kind), Some((policies, _))) =
            (ActorKind::parse(&principal.kind), self.compiled.get(access))
        else {
            return false;
        };
        let grant = CapabilityGrant {
            subject_id: principal.subject.clone(),
            actor_kind: kind,
            agent_session_id: None,
            scope: Some(self.scope.clone()),
            capabilities: defs.actions.keys().cloned().collect(),
            binding: None,
        };
        let Ok(pdp) = Pdp::new(policies.clone(), &[grant]) else {
            return false;
        };
        let mut principal_attributes = BTreeMap::new();
        if let Some(expected) = self.principal_attrs.get(access) {
            for (name, kind) in expected {
                if (name == "id" || name == "subject_id")
                    && matches!(kind, CedarPrincipalAttribute::String)
                {
                    principal_attributes
                        .insert(name.clone(), AttrValue::String(principal.subject.clone()));
                }
            }
        }
        let who = VerifiedPrincipal::new(
            principal.subject.clone(),
            kind,
            None,
            principal.roles.clone(),
            principal_attributes,
        );
        let resource = ResourceInput {
            object_type: object.object_type.clone(),
            id: object.key.clone(),
            scope: self.scope.clone(),
            attributes: BTreeMap::new(),
        };
        let request = AccessRequest::new(
            &who,
            Some(self.scope.clone()),
            action_id.to_owned(),
            action_id.to_owned(),
            resource,
            BTreeMap::new(),
            Binding::Unbound(UnboundProfile::HostedAction),
        );
        pdp.decide(&request).is_allow()
    }
}

impl Authorize for Policies {
    fn authorize(
        &self,
        defs: &Definitions,
        access: &str,
        principal: &Principal,
        call: &ActionCallRecord,
    ) -> Result<(), String> {
        let object = ObjectRef {
            object_type: call.object.object_type.as_str().to_owned(),
            key: call.object.key.clone(),
        };
        if self.allows(defs, access, principal, &call.action_id, &object) {
            Ok(())
        } else {
            Err(DENIED.to_owned())
        }
    }
}

fn scope_key(mut wire: BTreeMap<String, String>) -> Result<ScopeKey, DefsError> {
    let scope = ScopeKey {
        org: wire
            .remove("org")
            .ok_or_else(|| DefsError("scope: org is required".to_owned()))?,
        tenant: wire.remove("tenant"),
        workspace: wire.remove("workspace"),
        environment: wire.remove("environment"),
        business_unit: wire.remove("businessUnit"),
    };
    match wire.keys().next() {
        Some(unknown) => Err(DefsError(format!("scope: unknown dimension {unknown}"))),
        None => Ok(scope),
    }
}
