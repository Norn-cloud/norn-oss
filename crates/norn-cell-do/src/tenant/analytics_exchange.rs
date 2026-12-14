//! The analytics exchange attached to a hosted tenant.

use norn_api::analytics_routes::{EngineAnswer, EngineCall};
use norn_api::olap_credential::Issuer;
use norn_cell::analytics::{AnalyticalEngineId, EngineCapabilities, TenantId};
use norn_cell::engine::SqlEngine;

use super::Tenant;

impl<E: SqlEngine> Tenant<E> {
    /// Answer questions, loads and exports on the tenant analytics
    /// engine the host reaches; without it the cell has no analytics.
    /// OLAP-CRED-1: a sidecar uses the host's issuer; an in-process engine
    /// uses the tenant assigned by its host and catches up in the background.
    pub fn enable_analytics(
        &mut self,
        issuer: impl Into<Option<Issuer>>,
        engine: AnalyticalEngineId,
    ) {
        let tenant = TenantId::of_scope(&self.scope.key());
        let capabilities = EngineCapabilities::of(engine);
        self.engine
            .get_or_insert_with(|| crate::olap::Exchange::new(issuer.into(), tenant, capabilities));
    }

    /// Answer analytical reads directly on an in-process embedded engine while
    /// preserving the exchange path for streaming exports and presigned loads.
    pub fn enable_direct_analytics(
        &mut self,
        direct: std::sync::Arc<dyn crate::olap::DirectEngine>,
        engine: AnalyticalEngineId,
    ) {
        let tenant = TenantId::of_scope(&self.scope.key());
        let capabilities = EngineCapabilities::of(engine);
        self.engine = Some(
            crate::olap::Exchange::new(None, tenant, capabilities).with_direct(direct),
        );
    }

    /// Re-enter with the engine's answer to the call the last request ended with.
    pub fn resume_engine(&self, answer: EngineAnswer) {
        if let Some(engine) = &self.engine {
            engine.resume(answer);
        }
    }

    /// The engine call the last request ended with, if any, with its
    /// credential minted at `now_ms` (Unix milliseconds); taken once.
    #[must_use]
    pub fn take_engine_call(&self, now_ms: u64) -> Option<EngineCall> {
        self.engine
            .as_ref()
            .and_then(|engine| engine.take_pending(now_ms))
    }
}
