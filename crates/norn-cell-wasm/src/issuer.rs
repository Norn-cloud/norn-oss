use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use ed25519_dalek::{Signer as _, SigningKey};
use norn_authz::{
    AccessRequest, ActorKind, AuthzSchema, Binding, Pdp, ResourceInput, ScopeKey, UnboundProfile,
    VerifiedPrincipal,
};
use norn_ir::Keyed as _;
use norn_ir::access::{AccessCondition, AccessIr, READ_ACTION, SLICE_READ_ACTION};
use norn_ir::canonical::{HashProfile, canonical_json_of};
use norn_kernel::ActionCallRecord;

use crate::authz::{
    Authorize, Capability, CapabilityToken, DENIED, Decision, ObjectRef, authority, hex,
};
use crate::decide::{ActionMsg, Principal};
use crate::defs::{Definitions, DefsError};

pub struct Policies {
    compiled: BTreeMap<String, (Pdp, String)>,
    scope: ScopeKey,
    scoped: BTreeMap<String, BTreeSet<String>>,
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
        Self::build(cedar_schema, access, access, scope).map(|built| built.scoping(access))
    }

    fn build(
        cedar_schema: &str,
        access: &[AccessIr],
        decided: &[AccessIr],
        scope: &BTreeMap<String, String>,
    ) -> Result<Self, DefsError> {
        let fail = |what: &str, detail: &dyn fmt::Display| DefsError(format!("{what}: {detail}"));
        let schema = AuthzSchema::from_projected_cedarschema(cedar_schema)
            .map_err(|e| fail("cedar schema", &e))?;
        let mut compiled = BTreeMap::new();
        for (policy, decided) in access.iter().zip(decided) {
            let set =
                norn_authz::compile(&schema, decided).map_err(|e| fail("access policy", &e))?;
            let pdp = Pdp::new(set, &[]).map_err(|e| fail("access policy", &e))?;
            let bytes = canonical_json_of(policy).map_err(|e| fail("access policy", &e))?;
            let hash = format!("sha256:{}", HashProfile::Norn1.hash_canonical_bytes(&bytes));
            compiled.insert(policy.policy_id.clone(), (pdp, hash));
        }
        Ok(Self {
            compiled,
            scope: scope_key(scope.clone())?,
            scoped: BTreeMap::new(),
        })
    }

    #[must_use]
    pub fn scoping(mut self, access: &[AccessIr]) -> Self {
        for rule in access.iter().flat_map(AccessIr::scoped_rules) {
            for action in &rule.actions {
                self.scoped
                    .entry(action.clone())
                    .or_default()
                    .insert(rule.resource_type.0.clone());
            }
        }
        self
    }

    fn scoped_reads(&self) -> impl Iterator<Item = &String> {
        [READ_ACTION, SLICE_READ_ACTION]
            .into_iter()
            .filter_map(|action| self.scoped.get(action))
            .flatten()
    }

    #[must_use]
    pub fn scopes_reads(&self) -> bool {
        self.scoped_reads().next().is_some()
    }

    #[must_use]
    pub fn scoped(&self, defs: &Definitions) -> BTreeSet<String> {
        self.scoped_by(defs, |object_type, ancestor| {
            defs.is_a(object_type, ancestor)
        })
    }

    #[must_use]
    pub fn scoped_by(
        &self,
        defs: &Definitions,
        is_a: impl Fn(&str, &str) -> Option<bool>,
    ) -> BTreeSet<String> {
        defs.actions
            .iter()
            .filter(|(id, action)| {
                self.scoped.contains_key(*id)
                    || action.def.contract.bindings.iter().any(|binding| {
                        self.scoped_reads()
                            .any(|read| is_a(binding.object_type.as_str(), read).unwrap_or(true))
                    })
            })
            .map(|(id, _)| id.clone())
            .collect()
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
        let row_free = |policy: &AccessIr| AccessIr {
            rules: policy
                .rules
                .iter()
                .filter(|rule| !rule.all_of.iter().any(AccessCondition::reads_row))
                .cloned()
                .collect(),
            ..policy.clone()
        };
        let decided: Vec<AccessIr> = governed.iter().map(row_free).collect();
        Self::build(&schema, &governed, &decided, &defs.scope).map(|built| built.scoping(access))
    }

    #[must_use]
    pub fn hashes(&self) -> BTreeMap<String, String> {
        self.compiled
            .iter()
            .map(|(id, (_, hash))| (id.clone(), hash.clone()))
            .keyed()
    }

    pub fn issue(
        &self,
        defs: &Definitions,
        principal: &Principal,
        msg: &ActionMsg,
        grant: Grant<'_>,
    ) -> Result<CapabilityToken, IssueError> {
        self.issue_in_scope(defs, principal, msg, &defs.scope, &self.scope, grant)
    }

    pub fn issue_in_scope(
        &self,
        defs: &Definitions,
        principal: &Principal,
        msg: &ActionMsg,
        scope_wire: &BTreeMap<String, String>,
        scope: &ScopeKey,
        grant: Grant<'_>,
    ) -> Result<CapabilityToken, IssueError> {
        let (access, object) = bound(defs, msg)?;
        let permitted =
            self.allows_in_scope(defs, access, principal, &msg.action_id, &object, scope);
        self.issue_decided(defs, principal, msg, scope_wire, permitted, grant)
    }

    pub fn issue_decided(
        &self,
        defs: &Definitions,
        principal: &Principal,
        msg: &ActionMsg,
        scope_wire: &BTreeMap<String, String>,
        permitted: bool,
        grant: Grant<'_>,
    ) -> Result<CapabilityToken, IssueError> {
        let (access, object) = bound(defs, msg)?;
        let (_, policy_hash) = self
            .compiled
            .get(access)
            .ok_or_else(|| IssueError(format!("no access policy {access}")))?;
        let decision = if permitted {
            Decision::Allow
        } else {
            Decision::Deny
        };
        let claims = Capability {
            actor: principal.subject.clone(),
            kind: principal.kind.clone(),
            roles: authority(principal),
            clearance: principal.clearance.clone(),
            action_id: msg.action_id.clone(),
            object: Some(object),
            scope: scope_wire.clone(),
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

    pub fn authorize_in_scope(
        &self,
        defs: &Definitions,
        access: &str,
        principal: &Principal,
        call: &ActionCallRecord,
        scope: &ScopeKey,
    ) -> Result<(), String> {
        let object = ObjectRef {
            object_type: call.object.object_type.as_str().to_owned(),
            key: call.object.key.clone(),
        };
        if self.allows_in_scope(defs, access, principal, &call.action_id, &object, scope) {
            Ok(())
        } else {
            Err(DENIED.to_owned())
        }
    }

    fn allows_in_scope(
        &self,
        defs: &Definitions,
        access: &str,
        principal: &Principal,
        action_id: &str,
        object: &ObjectRef,
        scope: &ScopeKey,
    ) -> bool {
        if !defs.actions.contains_key(action_id) {
            return false;
        }
        let (Some(kind), Some((pdp, _))) =
            (ActorKind::parse(&principal.kind), self.compiled.get(access))
        else {
            return false;
        };
        let Some(who) = VerifiedPrincipal::verify(norn_authz::PrincipalInput {
            subject_id: principal.subject.clone(),
            actor_kind: kind,
            agent_session_id: None,
            roles: principal.roles.clone(),
            attributes: BTreeMap::new(),
        }) else {
            return false;
        };
        let resource = ResourceInput {
            object_type: object.object_type.clone(),
            id: object.key.clone(),
            scope: scope.clone(),
            attributes: BTreeMap::new(),
        };
        let request = AccessRequest::new(
            &who,
            Some(scope.clone()),
            action_id.to_owned(),
            action_id.to_owned(),
            resource,
            BTreeMap::new(),
            Binding::Unbound(UnboundProfile::HostedAction),
        );
        pdp.decide_with_direct_grant(&request, &principal.subject, kind, scope, &[action_id])
            .is_allow()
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
        self.authorize_in_scope(defs, access, principal, call, &self.scope)
    }
}

fn bound<'d>(defs: &'d Definitions, msg: &ActionMsg) -> Result<(&'d str, ObjectRef), IssueError> {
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
    Ok((action.def.access.as_str(), object))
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
