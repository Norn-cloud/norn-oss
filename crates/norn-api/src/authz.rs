use std::collections::BTreeSet;

use crate::{
    refusal::{Refusal, codes},
    scope::CellScope,
};

pub enum Operation {
    ReadDefinitions,
    QueryStorage,
    ManageStorage,
    CallAction(String),
    WriteDefinitions,
    EndSignIns,
    StartRun(String),
    ProvisionCell,
    SyncSource(String),
    ManageConnection(String),
    RevokeConnectionGrant(String),
    Decide {
        roles: Vec<String>,
        law: Option<String>,
    },
}

pub struct AccessRequest<'a> {
    pub scope: &'a CellScope,
    pub actor: Option<&'a str>,
    pub operation: Operation,
}

pub use crate::privacy::read_binding::ReadCapability;

pub struct ReadRequest<'a> {
    pub capability: ReadCapability,
    pub access: &'a norn_kernel::authz::AccessRequest,
}

fn scope_fields(
    scope: &norn_kernel::authz::ScopeKey,
) -> crate::privacy::read_binding::ScopeFields<'_> {
    crate::privacy::read_binding::ScopeFields {
        org: &scope.org,
        tenant: scope.tenant.as_deref(),
        workspace: scope.workspace.as_deref(),
        environment: scope.environment.as_deref(),
        business_unit: scope.business_unit.as_deref(),
    }
}

impl ReadRequest<'_> {
    pub(crate) fn matches_physical_scope(&self, physical: &norn_kernel::authz::ScopeKey) -> bool {
        crate::privacy::read_binding::scoped_read_matches(
            self.access.scope().map(scope_fields),
            scope_fields(&self.access.resource().scope),
            scope_fields(physical),
            self.capability,
            self.access.action_id(),
        )
    }
}

pub struct RefusalDetailRequest<'a> {
    pub scope: &'a CellScope,
    pub actor: &'a str,
    pub action_id: &'a str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedAutomationGrant {
    pub parent_grant_ids: Vec<String>,
}

#[derive(Debug, Clone, Copy)]
pub struct AutomationGrantRequest<'a> {
    pub scope: &'a CellScope,
    pub actor: &'a str,
    pub action: &'a norn_ir::ActionRoot,
    pub object_type: &'a str,
    pub matched_types: &'a [String],
}

pub trait Authorizer: Send + Sync {
    fn verifies_mandate(&self, _actor: &str, _evidence: &norn_ir::RuntimeObject) -> bool {
        false
    }

    fn with_timer_principal(
        &self,
        deliver: &mut dyn FnMut() -> Result<(), Refusal>,
    ) -> Result<(), Refusal> {
        deliver()
    }

    fn read(&self, _request: &ReadRequest<'_>) -> Result<(), Refusal> {
        Err(read_denied())
    }
    fn read_unconditional(&self, _request: &ReadRequest<'_>) -> bool {
        false
    }
    fn read_is_row_independent(&self, _object_type: &str) -> bool {
        false
    }
    fn supports_action_reference_lineage(&self, _action: &norn_ir::ActionRoot) -> bool {
        false
    }
    fn judged_fields(
        &self,
        _action: Option<&norn_ir::ActionRoot>,
        _object_type: &str,
    ) -> Option<BTreeSet<String>> {
        None
    }
    fn action(
        &self,
        _request: &norn_kernel::ActionAuthzRequest<'_>,
    ) -> Result<(), norn_kernel::ActionDenial> {
        Err(norn_kernel::ActionDenial::Forbidden {
            reason: codes::AUTHZ_DENIED.into(),
        })
    }
    fn refuses_caller(&self, _request: &norn_kernel::ActionAuthzRequest<'_>) -> bool {
        false
    }
    fn hides_target(&self, _request: &norn_kernel::ActionAuthzRequest<'_>) -> bool {
        false
    }
    fn action_read(
        &self,
        _request: &norn_kernel::ActionReadAuthzRequest<'_>,
    ) -> Result<(), norn_kernel::ActionDenial> {
        Err(norn_kernel::ActionDenial::Invisible)
    }
    fn action_read_type(
        &self,
        _request: &norn_kernel::ActionReadTypeAuthzRequest<'_>,
    ) -> Result<(), norn_kernel::ActionDenial> {
        Err(norn_kernel::ActionDenial::Invisible)
    }

    fn model_changed(&self, _object_types: &[norn_ir::ObjectTypeDef]) {}

    fn verified_principal(&self, _actor: &str) -> Option<norn_cell::flow_run::RunStarter> {
        None
    }

    fn authority_version(&self) -> Option<u64> {
        None
    }

    fn authority_identity(&self) -> Option<(u64, String)> {
        None
    }

    fn requires_authority_identity(&self) -> bool {
        false
    }

    fn authority_failure(&self) -> Option<String> {
        None
    }

    fn admits_model(&self, _object_types: &[norn_ir::ObjectTypeDef]) -> Result<(), Refusal> {
        Ok(())
    }

    fn reveal(&self, _actor: &str, _marking_id: &str) -> bool {
        false
    }

    fn declassify(&self, _actor: &str, _marking_id: &str) -> bool {
        false
    }

    fn audits(&self, _actor: &str) -> bool {
        false
    }

    fn has_connector_duty(
        &self,
        _actor: &str,
        _duty: norn_ir::access::ConnectorDuty,
        _connector: &str,
    ) -> bool {
        false
    }

    fn disclose_refusal_detail(&self, _request: &RefusalDetailRequest<'_>) -> bool {
        false
    }

    fn authorize_automation_grant(
        &self,
        _request: &AutomationGrantRequest<'_>,
    ) -> Result<VerifiedAutomationGrant, Refusal> {
        Err(read_denied())
    }

    fn result(
        &self,
        _request: &norn_kernel::result_reconciliation::ResultAuthzRequest<'_>,
    ) -> Result<(), norn_kernel::result_reconciliation::ResultDenial> {
        Err(norn_kernel::result_reconciliation::ResultDenial {
            reason: codes::AUTHZ_DENIED.into(),
        })
    }

    fn authorize(&self, request: &AccessRequest<'_>) -> Result<(), Refusal>;
}

#[must_use]
pub fn read_denied() -> Refusal {
    Refusal::new(
        http::StatusCode::FORBIDDEN,
        codes::AUTHZ_DENIED,
        "the read request is not authorized",
        "access to the requested read is denied",
    )
}

pub struct KernelAuthorizer<'a>(
    pub &'a dyn Authorizer,
    pub &'a CellScope,
    pub Option<&'a norn_kernel::action_commit::v2_exec::V2Policy>,
    pub Option<&'a std::cell::Cell<bool>>,
);

impl norn_kernel::ActionAuthorizer for KernelAuthorizer<'_> {
    fn verifies_mandate(&self, actor: &str, evidence: &norn_ir::RuntimeObject) -> bool {
        self.0.verifies_mandate(actor, evidence)
    }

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
    fn judged_fields(
        &self,
        action: Option<&norn_ir::ActionRoot>,
        object_type: &norn_ir::ObjectTypeName,
    ) -> Option<BTreeSet<String>> {
        self.0.judged_fields(action, object_type.as_str())
    }
    fn authorize(
        &self,
        request: &norn_kernel::ActionAuthzRequest<'_>,
    ) -> Result<(), norn_kernel::ActionDenial> {
        self.0.action(request)
    }
    fn refuses_caller(&self, request: &norn_kernel::ActionAuthzRequest<'_>) -> bool {
        self.0.refuses_caller(request)
    }
    fn hides_target(&self, request: &norn_kernel::ActionAuthzRequest<'_>) -> bool {
        self.0.hides_target(request)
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
    fn opens_outcome(&self) -> bool {
        self.3.is_some()
    }
    fn tells_refused_outcome(&self) {
        if let Some(told) = self.3 {
            told.set(true);
        }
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

pub struct HostResultAuthorizer {
    scope_key: String,
    authorizer: std::sync::Arc<dyn Authorizer>,
}

impl HostResultAuthorizer {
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
        let matches = request.matches_physical_scope(&physical);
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
        let kernel = KernelAuthorizer(policy, &cell_scope, None, None);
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
