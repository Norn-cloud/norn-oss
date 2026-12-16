#![doc = " Host authorization; absent configuration always denies."]

use crate::{
    refusal::{Refusal, codes},
    scope::CellScope,
};

#[doc = " Host operation subject to trusted server authorization."]
pub enum Operation {
    #[doc = " Read the admitted definitions."]
    ReadDefinitions,
    #[doc = " Invoke the named admitted action."]
    CallAction(String),
    #[doc = " Admit, install or retire a retained (non-kernel) definition."]
    WriteDefinitions,
    #[doc = " Start a run of the named installed flow (RUN-ROUTES-1). A run holds no"]
    #[doc = " grants of its own: this decides only who may start one."]
    StartRun(String),
    #[doc = " Create the cell for the request's scope from a submitted definition"]
    #[doc = " set (HOST-PROVISION-1). Decided before the cell exists, so never by"]
    #[doc = " the cell's own policy."]
    ProvisionCell,
    #[doc = " Start a sync of the named source connection, or sign, complete, load"]
    #[doc = " or read an upload (`upload`): a write of the cell's sources, decided"]
    #[doc = " like a definitions write."]
    SyncSource(String),
    #[doc = " Set, read the status of, connect (OAuth) or revoke the named"]
    #[doc = " connection's credentials (CONN-AUTHZ-1). Decided by the host's policy"]
    #[doc = " before any body is read; credentials are never returned to anyone."]
    ManageConnection(String),
    #[doc = " Revoke at the provider the grant the named connection holds"]
    #[doc = " (GRANT-REVOKE-1). The grant can back sibling connections, so this is"]
    #[doc = " cell-wide authority: a policy grants it only to a principal who"]
    #[doc = " manages every connection of the cell (its owners and admins), never"]
    #[doc = " for holding [`Operation::ManageConnection`] on the one connection."]
    RevokeConnectionGrant(String),
    #[doc = " Decide a decision a flow run waits on, whose request declares these"]
    #[doc = " decider roles and law (DECISIONS-1). Deciding adds a condition to the"]
    #[doc = " run; it grants the run nothing."]
    Decide {
        #[doc = " The roles the request declares; the caller must hold one."]
        roles: Vec<String>,
        #[doc = " The law the request names, if any."]
        law: Option<String>,
    },
}

#[doc = " A scoped host request. The actor is supplied by the trusted transport."]
pub struct AccessRequest<'a> {
    #[doc = " Already admitted cell scope."]
    pub scope: &'a CellScope,
    #[doc = " Authenticated principal, if available."]
    pub actor: Option<&'a str>,
    #[doc = " Requested operation."]
    pub operation: Operation,
}

#[doc = " Independent disclosure decisions; none implies either other capability."]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadCapability {
    #[doc = " Membership in an authorized numeric or object population."]
    Population,
    #[doc = " All canonical property values of a member."]
    Values,
    #[doc = " Authenticated source row/document provenance."]
    Sources,
}

#[doc = " A PDP request assembled by trusted server identity/resource mapping."]
pub struct ReadRequest<'a> {
    #[doc = " The disclosure being decided."]
    pub capability: ReadCapability,
    #[doc = " Existing kernel PDP input, never client claims."]
    pub access: &'a norn_kernel::authz::AccessRequest,
}

#[doc = " Trusted principal and admitted action whose complete diagnostic is requested."]
pub struct RefusalDetailRequest<'a> {
    #[doc = " Physical cell scope."]
    pub scope: &'a CellScope,
    #[doc = " Actor resolved by the trusted transport."]
    pub actor: &'a str,
    #[doc = " Admitted action identity; never an operand interpreted as a resource."]
    pub action_id: &'a str,
}

#[doc = " Verified parent Cedar grant identities backing a newly bound automation"]
#[doc = " delegation (Core 05 `AUTH-ATTENUATE-1`)."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedAutomationGrant {
    #[doc = " Sorted, deduplicated, non-empty Cedar/AccessIR policy rule ids whose"]
    #[doc = " explicit `Allow` decision authorized the installing author across every"]
    #[doc = " type in [`AutomationGrantRequest::matched_types`]."]
    pub parent_grant_ids: Vec<String>,
}

#[doc = " Trusted author and target action checked when admitting or installing an"]
#[doc = " automation definition (Core 05 `AUTH-ATTENUATE-1`)."]
#[derive(Debug, Clone, Copy)]
pub struct AutomationGrantRequest<'a> {
    #[doc = " Physical cell scope."]
    pub scope: &'a CellScope,
    #[doc = " Authenticated author resolved by the trusted transport."]
    pub actor: &'a str,
    #[doc = " Admitted action the automation would invoke."]
    pub action: &'a norn_ir::ActionRoot,
    #[doc = " Declared object type the automation watches."]
    pub object_type: &'a str,
    #[doc = " Every concrete object type the automation rule can match (the declared"]
    #[doc = " `object_type` and every subtype extending it). The host policy must"]
    #[doc = " obtain an explicit PDP `Allow` for every entry."]
    pub matched_types: &'a [String],
}

#[doc = " HOST-AUTH-1: trusted server policy; every kernel callback denies by default."]
pub trait Authorizer: Send + Sync {
    #[doc = " Bind the host's timer principal while dispatching a validated action timer."]
    #[doc = " Policies keyed directly by subject can evaluate the call as supplied."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " The delivery's refusal or a failure to establish its authority."]
    fn with_timer_principal(
        &self,
        deliver: &mut dyn FnMut() -> Result<(), Refusal>,
    ) -> Result<(), Refusal> {
        deliver()
    }

    #[doc = " HOST-READ-1: metadata/action authority supplies no data disclosure grant."]
    #[doc = " # Errors"]
    #[doc = " Denies unless a trusted policy explicitly supplies this capability."]
    fn read(&self, _request: &ReadRequest<'_>) -> Result<(), Refusal> {
        Err(read_denied())
    }
    #[doc = " Whether a read grant for `request` is policy-backed and unconditional"]
    #[doc = " across every concrete instance of `request.access.resource().object_type`"]
    #[doc = " (uniform type-level policy with no row-level predicates)."]
    #[doc = ""]
    #[doc = " Defaults to `false` (fail-closed) so row-conditional policies cannot"]
    #[doc = " satisfy synthetic `ALL_MEMBERS` probes on compact sidecar answers"]
    #[doc = " without concrete per-row verification."]
    fn read_unconditional(&self, _request: &ReadRequest<'_>) -> bool {
        false
    }
    #[doc = " Whether read decisions for `object_type` depend solely on the caller,"]
    #[doc = " scope, and capability (independent of individual row ids or attribute"]
    #[doc = " values). Defaults to `false` (fail-closed) so custom authorizers always"]
    #[doc = " evaluate every row."]
    fn read_is_row_independent(&self, _object_type: &str) -> bool {
        false
    }
    #[doc = " Whether this action’s authorization checks are independent of stored row values."]
    fn supports_action_reference_lineage(&self, _action: &norn_ir::ActionRoot) -> bool {
        false
    }
    #[doc = " Current and proposed state authorization, delegated by the kernel."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " A denied call returns the server policy denial."]
    fn action(
        &self,
        _request: &norn_kernel::ActionAuthzRequest<'_>,
    ) -> Result<(), norn_kernel::ActionDenial> {
        Err(norn_kernel::ActionDenial::Forbidden {
            reason: codes::AUTHZ_DENIED.into(),
        })
    }
    #[doc = " Object disclosure for declared action reads."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " An invisible object refuses the action read."]
    fn action_read(
        &self,
        _request: &norn_kernel::ActionReadAuthzRequest<'_>,
    ) -> Result<(), norn_kernel::ActionDenial> {
        Err(norn_kernel::ActionDenial::Invisible)
    }
    #[doc = " Collection disclosure before loading declared reads."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " An inaccessible collection refuses before loading rows."]
    fn action_read_type(
        &self,
        _request: &norn_kernel::ActionReadTypeAuthzRequest<'_>,
    ) -> Result<(), norn_kernel::ActionDenial> {
        Err(norn_kernel::ActionDenial::Invisible)
    }

    #[doc = " PRINCIPAL-INPUT-1: the declared principal inputs of a pinned"]
    #[doc = " decision, resolved from this request's verified principal and the"]
    #[doc = " PDP. Never read from anything the request carries."]
    #[doc = " The cell's model changed: an install committed new object types (a"]
    #[doc = " flow's Run type, for one). Called under the definitions write epoch,"]
    #[doc = " before any request sees the new model, so a policy compiled over the"]
    #[doc = " model's types recompiles here and decides the new types like the"]
    #[doc = " others. A policy that cannot recompile keeps its rules, so the new"]
    #[doc = " types stay denied."]
    fn model_changed(&self, _object_types: &[norn_ir::ObjectTypeDef]) {}

    #[doc = " The principal this host verified for `actor` in the current request:"]
    #[doc = " who a call of an approval-gated action parks for, and under whose"]
    #[doc = " authority it commits once approved (APPROVAL-1). Never rebuilt from"]
    #[doc = " anything the request carries. `None`, the default, for a host without"]
    #[doc = " one: its gated calls are denied."]
    fn verified_principal(&self, _actor: &str) -> Option<norn_cell::flow_run::RunStarter> {
        None
    }

    #[doc = " The committed definitions version whose policy decides the current"]
    #[doc = " request, when this policy pins one. A governed action then runs and"]
    #[doc = " commits only at exactly that version: a call whose authority came"]
    #[doc = " from another version refuses before it writes. `None`, the default,"]
    #[doc = " for a policy that is not versioned with the definitions."]
    fn authority_version(&self) -> Option<u64> {
        None
    }

    #[doc = " The definitions version and admission receipt digest whose policy"]
    #[doc = " authorizes this request. A mismatch refuses before action lookup."]
    fn authority_identity(&self) -> Option<(u64, String)> {
        None
    }

    #[doc = " DEFS-REOPEN-1: whether this policy can serve a cell whose model has"]
    #[doc = " `object_types`, checked before an install writes it. A model the"]
    #[doc = " policy cannot serve would leave the cell unopenable after a restart."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " The policy does not compile for the candidate model."]
    fn admits_model(&self, _object_types: &[norn_ir::ObjectTypeDef]) -> Result<(), Refusal> {
        Ok(())
    }

    #[doc = " PRIVACY-2: whether the PDP allows `actor` `norn.reveal` on the marking"]
    #[doc = " `marking_id` in this cell. Absent policy denies; a document then shows"]
    #[doc = " the marking's projection and never offers a reveal."]
    fn reveal(&self, _actor: &str, _marking_id: &str) -> bool {
        false
    }

    #[doc = " Whether the PDP allows `actor` `norn.declassify` (or `norn.reveal`) on"]
    #[doc = " `marking_id` in this cell. Defaults to [`Self::reveal`]."]
    fn declassify(&self, actor: &str, marking_id: &str) -> bool {
        self.reveal(actor, marking_id)
    }

    #[doc = " DIAG-DISCLOSE-1: only an explicit scoped PDP grant discloses a diagnostic."]
    #[doc = " Action/read grants do not imply this decision; absent policy denies."]
    fn disclose_refusal_detail(&self, _request: &RefusalDetailRequest<'_>) -> bool {
        false
    }

    #[doc = " Core 05 `AUTH-ATTENUATE-1`: whether `request.actor` holds an explicit"]
    #[doc = " scoped PDP grant for `request.action` on every concrete type in"]
    #[doc = " `request.matched_types`, permitting them to bind an attenuated,"]
    #[doc = " revocable automation delegation for it. Defaults to deny; never borrowed"]
    #[doc = " from a later triggering actor and never satisfied by a non-PDP fallback."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Denies unless the host policy explicitly verifies the author's grant"]
    #[doc = " through the PDP and returns non-empty parent grant identities."]
    fn authorize_automation_grant(
        &self,
        _request: &AutomationGrantRequest<'_>,
    ) -> Result<VerifiedAutomationGrant, Refusal> {
        Err(read_denied())
    }

    #[doc = " RECEIPT-CONSUME-1 (step 8): recheck whether a Function"]
    #[doc = " command's authority may still apply a retained receipt or consume its"]
    #[doc = " pending `norn.function/v1` delivery at `request.now`."]
    #[doc = ""]
    #[doc = " Defaults to deny: production hosts fail closed until a per-function"]
    #[doc = " service-authority / Ed25519 executor key policy explicitly admits the"]
    #[doc = " command's authority."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Denies with `authz.denied` unless the trusted host policy explicitly"]
    #[doc = " authorizes `request`."]
    fn result(
        &self,
        _request: &norn_kernel::result_reconciliation::ResultAuthzRequest<'_>,
    ) -> Result<(), norn_kernel::result_reconciliation::ResultDenial> {
        Err(norn_kernel::result_reconciliation::ResultDenial {
            reason: codes::AUTHZ_DENIED.into(),
        })
    }

    #[doc = " Decide before any target is loaded."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " A denied request returns the original stable refusal."]
    fn authorize(&self, request: &AccessRequest<'_>) -> Result<(), Refusal>;
}

#[doc = " The one opaque read denial: the same document whatever was denied, so a"]
#[doc = " refusal never tells an ungranted resource from an absent one."]
#[must_use]
pub fn read_denied() -> Refusal {
    Refusal::new(
        http::StatusCode::FORBIDDEN,
        codes::AUTHZ_DENIED,
        "the read request is not authorized",
        "access to the requested read is denied",
    )
}

#[doc = " The server policy adapted to the kernel action boundary."]
pub struct KernelAuthorizer<'a>(
    #[doc = " The same trusted policy used for host operations."] pub &'a dyn Authorizer,
    #[doc = " The physical cell scope the call runs in."] pub &'a CellScope,
    #[doc = " The retained definitions v2 actions commit under."]
    pub  Option<&'a norn_kernel::action_commit::v2_exec::V2Policy>,
);

impl norn_kernel::ActionAuthorizer for KernelAuthorizer<'_> {
    fn v2_policy(&self) -> Option<&norn_kernel::action_commit::v2_exec::V2Policy> {
        self.2
    }
    fn can_inspect_naming_series(
        &self,
        request: &norn_kernel::NamingSeriesInspectionRequest<'_>,
    ) -> bool {
        self.0.disclose_refusal_detail(&RefusalDetailRequest {
            scope: self.1,
            actor: request.actor,
            action_id: &request.action.action_id,
        })
    }
    fn supports_action_reference_lineage(&self, action: &norn_ir::ActionRoot) -> bool {
        self.0.supports_action_reference_lineage(action)
    }
    fn authorize(
        &self,
        request: &norn_kernel::ActionAuthzRequest<'_>,
    ) -> Result<(), norn_kernel::ActionDenial> {
        self.0.action(request)
    }
    fn authorize_read(
        &self,
        request: &norn_kernel::ActionReadAuthzRequest<'_>,
    ) -> Result<(), norn_kernel::ActionDenial> {
        self.0.action_read(request)
    }
    fn authorize_read_type(
        &self,
        request: &norn_kernel::ActionReadTypeAuthzRequest<'_>,
    ) -> Result<(), norn_kernel::ActionDenial> {
        self.0.action_read_type(request)
    }
    fn reveals_marking(&self, actor: &str, marking_id: &str) -> bool {
        self.0.reveal(actor, marking_id)
    }
    fn declassifies_marking(&self, actor: &str, marking_id: &str) -> bool {
        self.0.declassify(actor, marking_id)
    }
}

fn enforce_result_scope_and_identity(
    scope_key: &str,
    request: &norn_kernel::result_reconciliation::ResultAuthzRequest<'_>,
) -> Result<(), norn_kernel::result_reconciliation::ResultDenial> {
    if request.tenant != scope_key
        || request.authority.id.trim().is_empty()
        || request.command.trim().is_empty()
    {
        return Err(norn_kernel::result_reconciliation::ResultDenial {
            reason: codes::AUTHZ_DENIED.into(),
        });
    }
    Ok(())
}

#[doc = " Production [`norn_kernel::result_reconciliation::ResultAuthorizer`]"]
#[doc = " installed on every [`crate::host::DevHost`] cell (`RECEIPT-CONSUME-1`)."]
#[doc = ""]
#[doc = " Enforces tenant-scope confinement (`request.tenant == scope_key`) and"]
#[doc = " non-empty authority/command identity before delegating to the host's"]
#[doc = " [`Authorizer::result`], which fails closed by default. Follow-up per-function"]
#[doc = " Ed25519 key distribution and revocation checks plug in either by implementing"]
#[doc = " [`Authorizer::result`] or by overriding via"]
#[doc = " [`crate::host::DevHost::with_result_authorizer`] /"]
#[doc = " [`crate::host::DevHost::set_result_authorizer`]."]
pub struct HostResultAuthorizer {
    scope_key: String,
    authorizer: std::sync::Arc<dyn Authorizer>,
}

impl HostResultAuthorizer {
    #[doc = " Bind `authorizer` to the cell's physical `scope_key`."]
    #[must_use]
    pub fn new(scope_key: impl Into<String>, authorizer: std::sync::Arc<dyn Authorizer>) -> Self {
        Self {
            scope_key: scope_key.into(),
            authorizer,
        }
    }

    pub(crate) fn boxed(
        scope_key: impl Into<String>,
        authorizer: std::sync::Arc<dyn Authorizer>,
    ) -> norn_cell::ResultAuthority {
        Box::new(Self::new(scope_key, authorizer))
    }
}

impl norn_kernel::result_reconciliation::ResultAuthorizer for HostResultAuthorizer {
    fn authorize(
        &self,
        request: &norn_kernel::result_reconciliation::ResultAuthzRequest<'_>,
    ) -> Result<(), norn_kernel::result_reconciliation::ResultDenial> {
        enforce_result_scope_and_identity(&self.scope_key, request)?;
        self.authorizer.result(request)
    }
}

#[doc = " Scope- and identity-enforcing wrapper around any custom"]
#[doc = " [`norn_cell::ResultAuthority`] installed on a [`crate::host::DevHost`]."]
struct ScopedResultAuthorizer {
    scope_key: String,
    inner: norn_cell::ResultAuthority,
}

impl ScopedResultAuthorizer {
    fn boxed(
        scope_key: impl Into<String>,
        inner: norn_cell::ResultAuthority,
    ) -> norn_cell::ResultAuthority {
        Box::new(Self {
            scope_key: scope_key.into(),
            inner,
        })
    }
}

impl norn_kernel::result_reconciliation::ResultAuthorizer for ScopedResultAuthorizer {
    fn authorize(
        &self,
        request: &norn_kernel::result_reconciliation::ResultAuthzRequest<'_>,
    ) -> Result<(), norn_kernel::result_reconciliation::ResultDenial> {
        enforce_result_scope_and_identity(&self.scope_key, request)?;
        self.inner.authorize(request)
    }
}

pub(crate) fn bind_result_authz<E: norn_cell::engine::SqlEngine>(
    cell: &mut crate::host::ActionCell<E>,
    scope: &CellScope,
    authorizer: &std::sync::Arc<dyn Authorizer>,
) {
    cell.set_result_authorizer(Some(HostResultAuthorizer::boxed(
        scope.key(),
        std::sync::Arc::clone(authorizer),
    )));
}

impl<E: norn_cell::engine::SqlEngine> crate::host::DevHost<E> {
    pub(crate) fn read_unconditional(&self, request: &ReadRequest<'_>) -> bool {
        let physical = self.scope.authz_key();
        let access = request.access;
        let matches = access.scope() == Some(&physical)
            && access.resource().scope == physical
            && (request.capability != ReadCapability::Population
                || access.action_id() == "norn.read");
        let bound = access.clone().with_physical_scope(physical);
        let bound_request = ReadRequest {
            capability: request.capability,
            access: &bound,
        };
        matches
            && self.authorizer.read(&bound_request).is_ok()
            && self.authorizer.read_unconditional(&bound_request)
    }

    pub(crate) fn rebind_authorizer(&mut self, authorizer: std::sync::Arc<dyn Authorizer>) {
        if let Ok(mut slot) = self.cell.lock()
            && let Some(cell) = slot.as_mut()
        {
            bind_result_authz(cell, &self.scope, &authorizer);
        }
        self.authorizer = authorizer;
    }

    #[doc = " RECEIPT-CONSUME-1: install a custom Function command-authority recheck"]
    #[doc = " on this host's underlying cell, always wrapped with tenant-scope and"]
    #[doc = " non-blank authority/command identity enforcement. Call after"]
    #[doc = " [`Self::with_authorizer`] when supplying both."]
    #[must_use]
    pub fn with_result_authorizer(self, authorizer: norn_cell::ResultAuthority) -> Self {
        if let Ok(mut slot) = self.cell.lock()
            && let Some(cell) = slot.as_mut()
        {
            cell.set_result_authorizer(Some(ScopedResultAuthorizer::boxed(
                self.scope.key(),
                authorizer,
            )));
        }
        self
    }

    #[doc = " RECEIPT-CONSUME-1: replace the underlying cell's Function"]
    #[doc = " command-authority recheck in place, always wrapped with tenant-scope and"]
    #[doc = " non-blank authority/command identity enforcement."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " `host.error` if the cell lock is poisoned or the cell is unavailable."]
    pub fn set_result_authorizer(
        &self,
        authorizer: norn_cell::ResultAuthority,
    ) -> Result<(), Refusal> {
        self.cell()?
            .set_result_authorizer(Some(ScopedResultAuthorizer::boxed(
                self.scope.key(),
                authorizer,
            )));
        Ok(())
    }
}

#[doc = " Default policy: every request refuses."]
pub struct DenyAll;

impl Authorizer for DenyAll {
    fn authorize(&self, _request: &AccessRequest<'_>) -> Result<(), Refusal> {
        Err(Refusal::new(
            http::StatusCode::FORBIDDEN,
            codes::AUTHZ_DENIED,
            "the request is not authorized",
            "the host denies access unless an explicit authorizer admits it",
        ))
    }
}

#[cfg(test)]
#[allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "authorization contract fixtures"
)]
mod tests {
    use super::*;
    use hegel::generators as gs;

    #[hegel::test(crate::hegel_cases(16))]
    fn host_read_grant_does_not_supply_kernel_action_or_disclosure_grants(tc: hegel::TestCase) {
        struct ReadMetadata;
        impl Authorizer for ReadMetadata {
            fn authorize(&self, _request: &AccessRequest<'_>) -> Result<(), Refusal> {
                Ok(())
            }
        }
        use norn_kernel::ActionAuthorizer as ActionAuthz;
        struct Disclose;
        impl Authorizer for Disclose {
            fn authorize(&self, _: &AccessRequest<'_>) -> Result<(), Refusal> {
                Ok(())
            }
            fn disclose_refusal_detail(&self, request: &RefusalDetailRequest<'_>) -> bool {
                request.actor == "hr" && request.action_id == "commerce.sales_order.submit_invoice"
            }
        }
        let discloses = tc.draw(gs::booleans());
        let actor = tc.draw(gs::from_regex("hr|[a-z]{1,6}"));
        let policy: &dyn Authorizer = if discloses { &Disclose } else { &ReadMetadata };
        let cell_scope = crate::scope::demo_scope();
        let metadata = AccessRequest {
            scope: &cell_scope,
            actor: Some(actor.as_str()),
            operation: Operation::ReadDefinitions,
        };
        assert!(policy.authorize(&metadata).is_ok());
        let kernel = KernelAuthorizer(policy, &cell_scope, None);
        let envelope: serde_json::Value = serde_json::from_str(include_str!(
            "../../../fixtures/ir/commerce-sales-order-submit-invoice.action.json"
        ))
        .expect("fixture");
        let action = serde_json::from_value(envelope["payload"].clone()).expect("action");
        let scope = std::collections::BTreeMap::new();
        let input = std::collections::BTreeMap::new();
        let target = norn_kernel::FactKey::new("demo.Order", "one");
        let request = norn_kernel::ActionAuthzRequest {
            action: &action,
            scope: &scope,
            actor: &actor,
            input: &input,
            target: &target,
            target_values: None,
        };
        let forbidden = norn_kernel::ActionDenial::Forbidden {
            reason: "authz.denied".into(),
        };
        assert_eq!(policy.action(&request), Err(forbidden.clone()));
        assert_eq!(ActionAuthz::authorize(&kernel, &request), Err(forbidden));
        let read = norn_kernel::ActionReadAuthzRequest {
            action: &action,
            scope: &scope,
            actor: &actor,
            input: &input,
            declared_type: &target.object_type,
            target: &target,
            target_values: None,
        };
        let invisible = Err(norn_kernel::ActionDenial::Invisible);
        assert_eq!(policy.action_read(&read), invisible);
        assert_eq!(ActionAuthz::authorize_read(&kernel, &read), invisible);
        let read_type = norn_kernel::ActionReadTypeAuthzRequest {
            action: &action,
            scope: &scope,
            actor: &actor,
            input: &input,
            object_type: &target.object_type,
        };
        assert_eq!(policy.action_read_type(&read_type), invisible);
        assert_eq!(
            ActionAuthz::authorize_read_type(&kernel, &read_type),
            invisible
        );
        let matched_types = vec!["demo.Order".to_owned()];
        let grant_refusal = policy
            .authorize_automation_grant(&AutomationGrantRequest {
                scope: &cell_scope,
                actor: &actor,
                action: &action,
                object_type: "demo.Order",
                matched_types: &matched_types,
            })
            .expect_err("automation author grant must deny by default");
        assert_eq!(grant_refusal.code, codes::AUTHZ_DENIED);
        let inspect = norn_kernel::NamingSeriesInspectionRequest {
            action: &action,
            scope: &scope,
            actor: &actor,
            object_type: &target.object_type,
            series_owner: &target.object_type,
            key_name: &norn_ir::KeyName("id".into()),
        };
        let granted = discloses && actor == "hr";
        assert_eq!(kernel.can_inspect_naming_series(&inspect), granted);
    }
    #[hegel::test(crate::hegel_cases(32))]
    fn result_authority_requires_policy_scope_and_identity(tc: hegel::TestCase) {
        use norn_ir::function::{Authority, AuthorityKind, Digest};
        use norn_kernel::LogicalTime;
        use norn_kernel::result_reconciliation::{
            ResultAuthorizer, ResultAuthzRequest, ResultDenial,
        };
        use std::sync::Arc;

        struct AllowWorker;
        impl Authorizer for AllowWorker {
            fn authorize(&self, _request: &AccessRequest<'_>) -> Result<(), Refusal> {
                Ok(())
            }

            fn result(&self, request: &ResultAuthzRequest<'_>) -> Result<(), ResultDenial> {
                if request.authority.id == "svc.worker" {
                    Ok(())
                } else {
                    Err(ResultDenial {
                        reason: codes::AUTHZ_DENIED.into(),
                    })
                }
            }
        }

        impl ResultAuthorizer for AllowWorker {
            fn authorize(&self, request: &ResultAuthzRequest<'_>) -> Result<(), ResultDenial> {
                self.result(request)
            }
        }

        let scope = "org_demo/dev";
        let denied = HostResultAuthorizer::new(scope, Arc::new(DenyAll));
        let hosted = HostResultAuthorizer::new(scope, Arc::new(AllowWorker));
        let custom = ScopedResultAuthorizer::boxed(scope, Box::new(AllowWorker));
        let policies: [&dyn ResultAuthorizer; 2] = [&hosted, custom.as_ref()];
        let manifest = Digest(format!("sha256:{}", "a".repeat(64)));
        let tenant = tc.draw(gs::from_regex("org_(demo|other)/(dev|other)"));
        let id = tc.draw(gs::from_regex("svc[.](worker|other)|[ ]{0,3}"));
        let command = tc.draw(gs::from_regex("cmd-[0-9]|[ ]{0,3}"));
        let authority = Authority {
            kind: AuthorityKind::Service,
            id: id.clone(),
        };
        let request = ResultAuthzRequest {
            tenant: &tenant,
            authority: &authority,
            command: &command,
            manifest: &manifest,
            destination: None,
            now: LogicalTime::from_millis(1_000),
        };
        let refusal = || {
            Err(ResultDenial {
                reason: codes::AUTHZ_DENIED.into(),
            })
        };
        let allowed = tenant == scope && id == "svc.worker" && !command.trim().is_empty();
        assert_eq!(ResultAuthorizer::authorize(&denied, &request), refusal());
        let expected = if allowed { Ok(()) } else { refusal() };
        for policy in policies {
            assert_eq!(
                policy.authorize(&request),
                expected,
                "{tenant} {id} {command:?}"
            );
        }
    }
}
