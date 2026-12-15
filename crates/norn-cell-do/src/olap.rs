pub mod dispatch;

use std::sync::{Arc, Mutex, PoisonError};

use norn_api::analytics_routes::{EngineAnswer, EngineCall, Transport};
use norn_api::olap_credential::Issuer;
#[cfg(all(
    any(feature = "datafusion", feature = "duckdb"),
    not(target_arch = "wasm32")
))]
use norn_cell::analytics::{
    AnalyticalEngine, FrontierRequest, FrontierResponse, SyncRequest, dispatch_evaluate,
    dispatch_members,
};
use norn_cell::analytics::{
    EngineCapabilities, EngineOutcome, EngineRefusal, EvaluateRequest, EvaluateResponse,
    LineageRequest, LineageResponse, PageRequest, PageResponse, ProfileRequest, ProfileResponse,
    TenantId,
};
#[cfg(all(
    any(feature = "datafusion", feature = "duckdb"),
    not(target_arch = "wasm32")
))]
use serde::Serialize;

/// Direct in-process analytics execution seam avoiding JSON encode/decode and
/// full request re-entry on embedded engines.
pub trait DirectEngine: Send + Sync {
    /// Execute a lowered question directly.
    fn evaluate(&self, request: &EvaluateRequest) -> EngineOutcome<EvaluateResponse>;
    /// Execute a records page query directly.
    fn page(&self, request: &PageRequest) -> EngineOutcome<PageResponse>;
    /// Execute a column profile directly.
    fn profile(&self, request: &ProfileRequest) -> EngineOutcome<ProfileResponse>;
    /// Execute a dataset row lineage query directly.
    fn lineage(&self, request: &LineageRequest) -> EngineOutcome<LineageResponse>;
}

/// The Durable Object transport: a call ends the request; the Worker performs
/// it and re-enters with the answer. OLAP-CRED-1: each call it hands the
/// Worker carries a fresh credential for this cell's own tenant, the only
/// bearer the engine accepts.
pub struct Exchange {
    authority: Authority,
    tenant: TenantId,
    capabilities: EngineCapabilities,
    direct: Option<Arc<dyn DirectEngine>>,
    answer: Mutex<Option<EngineAnswer>>,
    pending: Mutex<Option<EngineCall>>,
}

enum Authority {
    Sidecar(Box<Issuer>),
    Embedded,
}

impl Exchange {
    /// The link of the cell whose engine database is `tenant`, minting with
    /// `issuer`, to an engine with `capabilities`.
    #[must_use]
    pub fn new(issuer: Option<Issuer>, tenant: TenantId, capabilities: EngineCapabilities) -> Self {
        Self {
            authority: issuer.map_or(Authority::Embedded, |issuer| {
                Authority::Sidecar(Box::new(issuer))
            }),
            tenant,
            capabilities,
            direct: None,
            answer: Mutex::new(None),
            pending: Mutex::new(None),
        }
    }

    /// Attach a direct in-process analytics engine for typed read operations.
    #[must_use]
    pub fn with_direct(mut self, direct: Arc<dyn DirectEngine>) -> Self {
        self.direct = Some(direct);
        self
    }

    /// Re-enter with the answer to the previous call.
    pub fn resume(&self, answer: EngineAnswer) {
        *self.answer.lock().unwrap_or_else(PoisonError::into_inner) = Some(answer);
        *self.pending.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }

    /// The call this request ended with, if any, with this cell's credential
    /// minted at `now_ms` (Unix milliseconds); taken once. OLAP-03: the
    /// credential is bound to the call's operation and to the digest of the
    /// exact body the host sends, computed here from that body (never taken
    /// from the call's own `digest`, which names a load without its URL).
    /// the credential carries that digest, signed, so the engine
    /// verifies it before it reads the body.
    pub fn take_pending(&self, now_ms: u64) -> Option<EngineCall> {
        *self.answer.lock().unwrap_or_else(PoisonError::into_inner) = None;
        let mut call = self
            .pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()?;
        if let Authority::Sidecar(issuer) = &self.authority {
            call.credential =
                Some(issuer.mint(&self.tenant, &call.op, call.body.as_bytes(), now_ms));
        }
        Some(call)
    }
}

impl Transport for Exchange {
    fn capabilities(&self) -> EngineCapabilities {
        self.capabilities
    }
    fn catches_up_inline(&self) -> bool {
        matches!(&self.authority, Authority::Sidecar(_))
    }
    fn resumed(&self) -> Option<EngineAnswer> {
        self.answer
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
    }
    fn call(&self, call: &EngineCall) -> Option<EngineAnswer> {
        *self.pending.lock().unwrap_or_else(PoisonError::into_inner) = Some(call.clone());
        None
    }
    fn evaluate_direct(
        &self,
        request: &EvaluateRequest,
    ) -> Option<EngineOutcome<EvaluateResponse>> {
        self.run_direct(&request.tenant, |direct| direct.evaluate(request))
    }
    fn page_direct(&self, request: &PageRequest) -> Option<EngineOutcome<PageResponse>> {
        self.run_direct(&request.tenant, |direct| direct.page(request))
    }
    fn profile_direct(&self, request: &ProfileRequest) -> Option<EngineOutcome<ProfileResponse>> {
        self.run_direct(&request.tenant, |direct| direct.profile(request))
    }
    fn lineage_direct(&self, request: &LineageRequest) -> Option<EngineOutcome<LineageResponse>> {
        self.run_direct(&request.tenant, |direct| direct.lineage(request))
    }
}

impl Exchange {
    fn run_direct<T>(
        &self,
        tenant: &TenantId,
        run: impl FnOnce(&dyn DirectEngine) -> EngineOutcome<T>,
    ) -> Option<EngineOutcome<T>> {
        let direct = self.direct.as_ref()?;
        Some(if *tenant == self.tenant {
            run(direct.as_ref())
        } else {
            Err(unauthorized_tenant())
        })
    }
}

fn unauthorized_tenant() -> EngineRefusal {
    EngineRefusal {
        code: "analytics.unauthorized".to_owned(),
        detail: "the caller is not the cell".to_owned(),
    }
}

/// The engine linked into a native host: each call runs in place.
#[cfg(all(
    any(feature = "datafusion", feature = "duckdb"),
    not(target_arch = "wasm32")
))]
pub struct InProcess<A: AnalyticalEngine>(pub A);

#[cfg(all(
    any(feature = "datafusion", feature = "duckdb"),
    not(target_arch = "wasm32")
))]
impl<A: AnalyticalEngine> InProcess<A> {
    fn run<T: serde::de::DeserializeOwned, R: Serialize>(
        body: &str,
        operation: impl FnOnce(&T) -> EngineOutcome<R>,
    ) -> (u16, String) {
        let outcome = serde_json::from_str::<T>(body)
            .map_err(|e| EngineRefusal {
                code: "analytics.invalid".to_owned(),
                detail: e.to_string(),
            })
            .and_then(|request| operation(&request));
        match outcome {
            Ok(response) => match serde_json::to_string(&response) {
                Ok(body) => (200, body),
                Err(error) => (
                    500,
                    serde_json::to_string(&EngineRefusal {
                        code: "analytics.engine".to_owned(),
                        detail: error.to_string(),
                    })
                    .unwrap_or_else(|_e| {
                        String::from(
                            "{\"code\":\"analytics.engine\",\"detail\":\"serialization failed\"}",
                        )
                    }),
                ),
            },
            Err(refused) => (
                refusal_status(&refused.code),
                serde_json::to_string(&refused).unwrap_or_default(),
            ),
        }
    }
}

#[cfg(all(
    any(feature = "datafusion", feature = "duckdb"),
    not(target_arch = "wasm32")
))]
impl<A: AnalyticalEngine> Transport for InProcess<A> {
    fn capabilities(&self) -> EngineCapabilities {
        self.0.capabilities()
    }
    fn resumed(&self) -> Option<EngineAnswer> {
        None
    }
    fn call(&self, call: &EngineCall) -> Option<EngineAnswer> {
        let engine: &dyn AnalyticalEngine = &self.0;
        let (status, body) = match call.op.as_str() {
            "frontier" => Self::run(&call.body, |r| engine.mirror_frontier(r)),
            "sync" => Self::run(&call.body, |r| engine.mirror_sync(r)),
            "evaluate" => Self::run(&call.body, |r| dispatch_evaluate(engine, r)),
            "members" => Self::run(&call.body, |r| dispatch_members(engine, r)),
            "profile" => Self::run(&call.body, |r| engine.profile_objects(r)),
            "page" => Self::run(&call.body, |r| engine.query_page(r)),
            "lineage" => Self::run(&call.body, |r| engine.query_lineage(r)),
            _ => (404, String::new()),
        };
        Some(EngineAnswer {
            op: call.op.clone(),
            digest: call.digest.clone(),
            status,
            body,
        })
    }
    fn frontier_direct(
        &self,
        request: &FrontierRequest,
    ) -> Option<EngineOutcome<FrontierResponse>> {
        Some(self.0.mirror_frontier(request))
    }
    fn sync_direct(&self, request: &SyncRequest) -> Option<EngineOutcome<FrontierResponse>> {
        Some(self.0.mirror_sync(request))
    }
    fn evaluate_direct(
        &self,
        request: &EvaluateRequest,
    ) -> Option<EngineOutcome<EvaluateResponse>> {
        Some(dispatch_evaluate(&self.0, request))
    }
    fn page_direct(&self, request: &PageRequest) -> Option<EngineOutcome<PageResponse>> {
        Some(self.0.query_page(request))
    }
    fn profile_direct(&self, request: &ProfileRequest) -> Option<EngineOutcome<ProfileResponse>> {
        Some(self.0.profile_objects(request))
    }
    fn lineage_direct(&self, request: &LineageRequest) -> Option<EngineOutcome<LineageResponse>> {
        Some(self.0.query_lineage(request))
    }
}

/// The status an engine refusal answers with (the sidecar uses the same).
#[must_use]
pub fn refusal_status(code: &str) -> u16 {
    match code {
        "analytics.frontier_moved" | "analytics.frontier_behind" | "core.compute.stale_input" => {
            409
        }
        "analytics.engine" => 500,
        "analytics.busy" => 503,
        code if code.starts_with("core.compute.") || code.starts_with("bulk.") => 422,
        _ => 400,
    }
}

/// The cell's completed uploads, for loads.
impl norn_api::analytics_routes::Uploads for crate::connect::Connect {
    fn record(&self, id: &str) -> Option<norn_api::analytics_routes::UploadRecord> {
        self.upload_record(id)
            .map(|record| norn_api::analytics_routes::UploadRecord {
                uri: record.uri,
                sha256: record.sha256,
                content_type: record.content_type,
                file_name: record.file_name,
            })
    }
    fn issued(&self, id: &str, scope_key: &str, uri: &str) -> bool {
        crate::connect::Connect::issued_upload(self, id, scope_key, uri)
    }
    fn presigned_get(&self, uri: &str, seconds: u64, now_ms: u64) -> Option<String> {
        self.signed_get(uri, u32::try_from(seconds).ok()?, now_ms)
    }
    fn presigned_put(&self, key: &str, seconds: u64, now_ms: u64) -> Option<(String, String)> {
        self.signed_put(key, u32::try_from(seconds).ok()?, now_ms)
    }
}
