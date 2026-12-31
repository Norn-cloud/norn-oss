use crate::{
    authz::{AccessRequest, Authorizer, RefusalDetailRequest},
    refusal::Refusal,
};
use norn_ir::access::{DISCLOSE_REFUSAL_DETAIL_ACTION, REFUSAL_DETAIL_RESOURCE};
use norn_kernel::authz::{self, AttrValue, Pdp, PdpDecision, ScopeKey};

pub struct PdpRefusalAuthorizer<A, F> {
    inner: A,
    pdp: Pdp,
    build_request: F,
}
impl<A, F> PdpRefusalAuthorizer<A, F> {
    #[must_use]
    pub const fn new(inner: A, pdp: Pdp, build_request: F) -> Self {
        Self {
            inner,
            pdp,
            build_request,
        }
    }
}
impl<A: Authorizer, F> Authorizer for PdpRefusalAuthorizer<A, F>
where
    F: for<'a> Fn(&RefusalDetailRequest<'a>) -> Option<authz::AccessRequest> + Send + Sync,
{
    fn with_timer_principal(
        &self,
        deliver: &mut dyn FnMut() -> Result<(), Refusal>,
    ) -> Result<(), Refusal> {
        self.inner.with_timer_principal(deliver)
    }
    fn authorize(&self, request: &AccessRequest<'_>) -> Result<(), Refusal> {
        self.inner.authorize(request)
    }
    fn read(&self, request: &crate::authz::ReadRequest<'_>) -> Result<(), Refusal> {
        self.inner.read(request)
    }
    fn supports_action_reference_lineage(&self, action: &norn_ir::ActionRoot) -> bool {
        self.inner.supports_action_reference_lineage(action)
    }
    fn action(
        &self,
        request: &norn_kernel::ActionAuthzRequest<'_>,
    ) -> Result<(), norn_kernel::ActionDenial> {
        self.inner.action(request)
    }
    fn judged_fields(
        &self,
        action: Option<&norn_ir::ActionRoot>,
        object_type: &str,
    ) -> Option<std::collections::BTreeSet<String>> {
        self.inner.judged_fields(action, object_type)
    }
    fn refuses_caller(&self, request: &norn_kernel::ActionAuthzRequest<'_>) -> bool {
        self.inner.refuses_caller(request)
    }
    fn hides_target(&self, request: &norn_kernel::ActionAuthzRequest<'_>) -> bool {
        self.inner.hides_target(request)
    }
    fn action_read(
        &self,
        request: &norn_kernel::ActionReadAuthzRequest<'_>,
    ) -> Result<(), norn_kernel::ActionDenial> {
        self.inner.action_read(request)
    }
    fn action_read_type(
        &self,
        request: &norn_kernel::ActionReadTypeAuthzRequest<'_>,
    ) -> Result<(), norn_kernel::ActionDenial> {
        self.inner.action_read_type(request)
    }
    fn model_changed(&self, object_types: &[norn_ir::ObjectTypeDef]) {
        self.inner.model_changed(object_types);
    }
    fn verified_principal(&self, actor: &str) -> Option<norn_cell::flow_run::RunStarter> {
        self.inner.verified_principal(actor)
    }
    fn authority_version(&self) -> Option<u64> {
        self.inner.authority_version()
    }
    fn authority_identity(&self) -> Option<(u64, String)> {
        self.inner.authority_identity()
    }
    fn requires_authority_identity(&self) -> bool {
        self.inner.requires_authority_identity()
    }
    fn authority_failure(&self) -> Option<String> {
        self.inner.authority_failure()
    }
    fn admits_model(&self, object_types: &[norn_ir::ObjectTypeDef]) -> Result<(), Refusal> {
        self.inner.admits_model(object_types)
    }
    fn reveal(&self, actor: &str, marking_id: &str) -> bool {
        self.inner.reveal(actor, marking_id)
    }
    fn declassify(&self, actor: &str, marking_id: &str) -> bool {
        self.inner.declassify(actor, marking_id)
    }
    fn audits(&self, actor: &str) -> bool {
        self.inner.audits(actor)
    }
    fn disclose_refusal_detail(&self, request: &RefusalDetailRequest<'_>) -> bool {
        (self.build_request)(request)
            .is_some_and(|access| pdp_discloses(&self.pdp, request, &access))
    }
    fn authorize_automation_grant(
        &self,
        request: &crate::authz::AutomationGrantRequest<'_>,
    ) -> Result<crate::authz::VerifiedAutomationGrant, Refusal> {
        self.inner.authorize_automation_grant(request)
    }
}

#[must_use]
pub fn pdp_discloses(
    pdp: &Pdp,
    request: &RefusalDetailRequest<'_>,
    access: &authz::AccessRequest,
) -> bool {
    let scope = ScopeKey {
        org: request.scope.org_id.clone(),
        environment: Some(request.scope.environment_id.clone()),
        tenant: None,
        workspace: None,
        business_unit: None,
    };
    access.principal().subject_id == request.actor
        && access.action_id() == DISCLOSE_REFUSAL_DETAIL_ACTION
        && access.capability() == DISCLOSE_REFUSAL_DETAIL_ACTION
        && access.resource().object_type == REFUSAL_DETAIL_RESOURCE
        && access.resource().id == request.action_id
        && access.context().get("governedAction")
            == Some(&AttrValue::String(request.action_id.into()))
        && access.scope() == Some(&scope)
        && access.resource().scope == scope
        && matches!(pdp.decide(access), PdpDecision::Allow)
}

#[must_use]
pub fn project_refusal(
    authorizer: &dyn Authorizer,
    request: &RefusalDetailRequest<'_>,
    refusal: norn_kernel::Refusal,
) -> Refusal {
    Refusal::from_kernel(refusal, authorizer.disclose_refusal_detail(request))
}

#[cfg(test)]
#[path = "refusal_disclosure_tests.rs"]
mod tests;
