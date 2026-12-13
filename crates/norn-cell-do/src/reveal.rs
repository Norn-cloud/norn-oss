//! PRIVACY-2: who may reveal a marked value, decided by the kernel PDP from
//! the cell's own definitions.
//!
//! The policy is data: the `norn.reveal` rules on `norn.Marking` in the
//! active definitions' `policy` artifacts (the `AccessIR` form), each scoped
//! to markings with a `marking` condition. Every other rule of those policies
//! is left to the action policy. The PDP's capability conjunct grants the
//! verified caller `norn.reveal` in this cell's scope; the tenant's rules
//! (role, marking, scope) decide. With no reveal rule, nothing is revealable.
//! Weakening the rules is refused at install, like weakening a mask
//! (`norn_cell` store preflight).

use std::collections::BTreeMap;
use std::sync::Arc;

use norn_api::scope::CellScope;
use norn_cell::Model;
use norn_ir::access::{
    AccessIr, AccessRule, DECLASSIFY_ACTION, MARKING_RESOURCE_TYPE, REVEAL_ACTION,
};
use norn_ir::{ArtifactEnvelope, IrVersion01};
use norn_kernel::authz::{
    self, AccessRequest, ActorKind, AuthzSchema, Binding, CapabilityGrant, Pdp, PdpDecision,
    ResourceInput, ScopeKey, UnboundProfile, VerifiedPrincipal,
};

use crate::policy::{Caller, scope_key};
use crate::seed::SeedError;

/// The `AccessIR` action and capability of a reveal.
pub const REVEAL: &str = REVEAL_ACTION;

/// The `AccessIR` action and capability of an audited declassification.
pub const DECLASSIFY: &str = DECLASSIFY_ACTION;

/// The synthetic resource type a reveal rule governs.
pub const MARKING_TYPE: &str = MARKING_RESOURCE_TYPE;

/// The id of the compiled reveal policy.
pub const REVEAL_POLICY_ID: &str = "tenant.reveal";

/// The compiled reveal rules of one definitions revision.
pub struct RevealPolicy {
    base: Pdp,
    key: ScopeKey,
}

#[derive(Debug, Default)]
pub(crate) struct RequestReveals {
    /// Keep each installed policy alive so its Arc identity cannot be reused.
    revisions: Vec<(Arc<RevealPolicy>, Option<CallerReveal>)>,
}

impl RequestReveals {
    fn decide(
        &mut self,
        policy: Arc<RevealPolicy>,
        caller: &Caller,
        check: impl FnOnce(&mut CallerReveal) -> bool,
    ) -> bool {
        let decision = self
            .revisions
            .iter_mut()
            .find(|(revision, _)| Arc::ptr_eq(revision, &policy));
        if let Some((_, decision)) = decision {
            return decision.as_mut().is_some_and(check);
        }
        let mut decision = policy.for_caller(caller);
        let allowed = decision.as_mut().is_some_and(check);
        self.revisions.push((policy, decision));
        allowed
    }

    pub(crate) fn reveals(
        &mut self,
        policy: Arc<RevealPolicy>,
        caller: &Caller,
        marking: &str,
    ) -> bool {
        self.decide(policy, caller, |decision| decision.reveals(marking))
    }

    pub(crate) fn declassifies(
        &mut self,
        policy: Arc<RevealPolicy>,
        caller: &Caller,
        marking: &str,
    ) -> bool {
        self.decide(policy, caller, |decision| decision.declassifies(marking))
    }
}

#[derive(Debug)]
struct CallerReveal {
    pdp: Pdp,
    principal: VerifiedPrincipal,
    key: ScopeKey,
    decisions: BTreeMap<(&'static str, String), bool>,
}

impl CallerReveal {
    fn allows(&mut self, action: &'static str, marking: &str) -> bool {
        let key = (action, marking.to_owned());
        if let Some(allowed) = self.decisions.get(&key) {
            return *allowed;
        }
        let request = AccessRequest::new(
            &self.principal,
            Some(self.key.clone()),
            action,
            action,
            ResourceInput {
                object_type: MARKING_TYPE.to_owned(),
                id: marking.to_owned(),
                scope: self.key.clone(),
                attributes: BTreeMap::new(),
            },
            BTreeMap::new(),
            Binding::Unbound(UnboundProfile::MarkingDecision),
        );
        let allowed = self.pdp.decide_marking(&request, marking, action) == PdpDecision::Allow;
        self.decisions.insert(key, allowed);
        allowed
    }

    fn reveals(&mut self, marking: &str) -> bool {
        self.allows(REVEAL, marking)
    }

    fn declassifies(&mut self, marking: &str) -> bool {
        self.allows(DECLASSIFY, marking) || self.allows(REVEAL, marking)
    }
}

impl std::fmt::Debug for RevealPolicy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RevealPolicy").finish_non_exhaustive()
    }
}

/// The reveal rules of every `AccessIR` policy in `artifacts`, each narrowed
/// to `norn.reveal` and prefixed with its policy id.
///
/// # Errors
/// A policy does not decode.
pub fn reveal_rules(artifacts: &[ArtifactEnvelope]) -> Result<Vec<AccessRule>, SeedError> {
    let extracted = norn_ir::access::extract_reveal_rules(artifacts)
        .map_err(|(policy_id, error)| SeedError(format!("{policy_id}: {error}")))?;
    Ok(extracted
        .into_iter()
        .map(|(policy_id, mut rule)| {
            rule.rule_id = format!("{}:{policy_id}.{}", policy_id.len(), rule.rule_id);
            rule
        })
        .collect())
}

fn marking_rules(artifacts: &[ArtifactEnvelope]) -> Result<Vec<AccessRule>, SeedError> {
    let extracted = norn_ir::access::extract_marking_rules(artifacts)
        .map_err(|(policy_id, error)| SeedError(format!("{policy_id}: {error}")))?;
    Ok(extracted
        .into_iter()
        .map(|(policy_id, mut rule)| {
            rule.rule_id = format!("{}:{policy_id}.{}", policy_id.len(), rule.rule_id);
            rule
        })
        .collect())
}

impl RevealPolicy {
    /// Compile the reveal and declassify rules of `artifacts` installed over
    /// `model`, for `scope`. `Ok(None)` when they declare none.
    ///
    /// # Errors
    /// A policy does not decode, or the rules do not compile.
    pub fn compile(
        model: &Model,
        artifacts: &[ArtifactEnvelope],
        scope: &CellScope,
    ) -> Result<Option<Self>, SeedError> {
        let rules = marking_rules(artifacts)?;
        if rules.is_empty() {
            return Ok(None);
        }
        let types: Vec<_> = model.object_types().cloned().collect();
        let interfaces: Vec<_> = model.interfaces().cloned().collect();
        let projection = norn_projections::project_cedar_schema(&types, &interfaces, &[]);
        let host = norn_projections::project_host_access_schema(&types);
        let schema =
            AuthzSchema::from_projected_cedarschema_fragments(&[&projection.schema, &host])
                .map_err(|error| SeedError(format!("reveal schema: {error}")))?;
        let policy = AccessIr {
            access_version: IrVersion01::V0_1,
            policy_id: REVEAL_POLICY_ID.into(),
            rules,
            generic_rules: vec![],
            principal_catalog: vec![],
            extensions: None,
        };
        let access = authz::compile(&schema, &policy)
            .map_err(|error| SeedError(format!("reveal policy: {error}")))?;
        let base =
            Pdp::new(access, &[]).map_err(|error| SeedError(format!("reveal policy: {error}")))?;
        Ok(Some(Self {
            base,
            key: scope_key(scope),
        }))
    }

    /// Whether the verified `caller` may reveal `marking`.
    #[must_use]
    pub fn reveals(&self, caller: &Caller, marking: &str) -> bool {
        self.for_caller(caller)
            .is_some_and(|mut decision| decision.reveals(marking))
    }

    /// Whether the verified `caller` may declassify (or reveal) `marking`.
    #[must_use]
    pub fn declassifies(&self, caller: &Caller, marking: &str) -> bool {
        self.for_caller(caller)
            .is_some_and(|mut decision| decision.declassifies(marking))
    }

    fn for_caller(&self, caller: &Caller) -> Option<CallerReveal> {
        let actor_kind = match caller.actor_kind {
            "user" => ActorKind::User,
            "service" => ActorKind::Service,
            _ => return None,
        };
        let grant = CapabilityGrant {
            subject_id: caller.subject_id.clone(),
            actor_kind,
            agent_session_id: None,
            scope: Some(self.key.clone()),
            capabilities: vec![REVEAL.to_owned(), DECLASSIFY.to_owned()],
            binding: None,
        };
        #[cfg(test)]
        GRANT_COMPILATIONS.with(|count| count.set(count.get().saturating_add(1)));
        let pdp = Pdp::new(self.base.policy_set().clone(), &[grant]).ok()?;
        Some(CallerReveal {
            pdp,
            principal: VerifiedPrincipal::new(
                caller.subject_id.clone(),
                actor_kind,
                None,
                caller.roles.clone(),
                BTreeMap::new(),
            ),
            key: self.key.clone(),
            decisions: BTreeMap::new(),
        })
    }
}

#[cfg(test)]
thread_local! {
    static GRANT_COMPILATIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use crate::policy::{CellObjectAccess, DEMO_GRANTS, ReadPolicy};
    use crate::seed::{SEED_PARTIES, demo_scope, open_governed};
    use norn_api::{host::DevHost, object_routes::get_object_page, scope::ScopeQuery};
    use norn_cell::provision::demo_rows;
    use serde_json::{Value, json};

    fn marked_definitions() -> Result<Vec<ArtifactEnvelope>, Box<dyn std::error::Error>> {
        let mut artifacts: Vec<ArtifactEnvelope> = serde_json::from_str(include_str!(
            "../../../fixtures/demo/explorer/three-systems.definitions.json"
        ))?;
        artifacts.retain(|artifact| artifact.artifact_id.as_str() != "canon.Party.entity");
        let mut party: Value = serde_json::from_str(include_str!(
            "../../../registry/privacy/overlays/canon.Party.entity.json"
        ))?;
        let kind = party
            .pointer_mut("/payload/objectType/properties/1")
            .ok_or("missing kind")?;
        kind.as_object_mut()
            .ok_or("invalid kind")?
            .insert("markings".into(), json!(["pii.financial"]));
        artifacts.push(serde_json::from_value(party)?);
        artifacts.push(serde_json::from_str(include_str!(
            "../../../registry/privacy/artifacts/privacy.markings.entity.json"
        ))?);
        Ok(artifacts)
    }

    #[test]
    fn a_marked_page_compiles_one_grant_for_each_caller_and_revision() {
        crate::storage::check_property(|| -> Result<(), Box<dyn std::error::Error>> {
            let scope = demo_scope();
            let set = marked_definitions()?;
            let mut store = open_governed(crate::storage::engine()?, &scope, &set, 1)?;
            demo_rows(&mut store, &scope.key())?;
            let model = store.model().clone();
            let read = ReadPolicy::compile(model.object_types(), &scope, &DEMO_GRANTS)?;
            let (caller, reveal, reads) = (read.caller(), read.reveal_slot(), read.reads_slot());
            let query = ScopeQuery {
                org_id: Some(scope.org_id.clone()),
                environment_id: Some(scope.environment_id.clone()),
            };
            let host = DevHost::from_store(store, scope.clone(), |command| command.payload.clone())
                .map_err(|error| error.explanation)?
                .with_authorizer(read);
            crate::reads::refresh(&reads, &host);
            let mut policy: Value = serde_json::from_str(include_str!(
                "../../../registry/privacy/artifacts/privacy.reveal.policy.json"
            ))?;
            for (marking, allowed) in [("pii.contact", true), ("pii.financial", false)] {
                *policy
                    .pointer_mut("/payload/rules/0/allOf/1/marking/anyOf")
                    .ok_or("missing reveal marking")? = json!([marking]);
                let policy = serde_json::from_value(policy.clone())?;
                let revision =
                    RevealPolicy::compile(&model, &[policy], &scope)?.ok_or("missing policy")?;
                *reveal.write().map_err(|error| error.to_string())? = Some(Arc::new(revision));
                for role in ["admin", "member", "admin"] {
                    caller.record(Some(Caller {
                        subject_id: "reader".into(),
                        roles: vec![role.into()],
                        actor_kind: "user",
                        role_table: DEMO_GRANTS.version,
                        accountable_person: None,
                        attributes: std::collections::BTreeMap::new(),
                    }));
                    GRANT_COMPILATIONS.with(|count| count.set(0));
                    let page = get_object_page(
                        &host,
                        &query,
                        Some("reader"),
                        "canon.Party",
                        None,
                        10,
                        &CellObjectAccess,
                    )
                    .map_err(|error| error.explanation)?;
                    assert_eq!(page.records.len(), SEED_PARTIES.len());
                    for row in &page.records {
                        for (field, expected) in [("display_name", allowed), ("kind", !allowed)] {
                            assert_eq!(
                                row.masked.get(field).map(|mask| mask.revealable),
                                Some(expected && role == "admin")
                            );
                        }
                    }
                    assert_eq!(GRANT_COMPILATIONS.with(std::cell::Cell::get), 1);
                }
            }
            Ok(())
        });
    }
}
