//! Tenant analytics engine dispatch for `norn-cell-rivet`.
//!
//! When `NORN_OLAP_URL` is set, calls are forwarded to the external `norn-olapd`
//! sidecar over HTTP with per-call Ed25519 credentials. When `NORN_OLAP_URL` is
//! unset and the `datafusion` feature is enabled, calls run in-process on a
//! shared, bounded [`norn_cell::analytics::datafusion::Engine`] offloaded onto
//! blocking worker threads so heavy analytical scans stay isolated from OLTP
//! commit latency.

use std::collections::HashMap;
use std::time::Duration;

use futures::{Stream, StreamExt as _};
use rivetkit::{ResponseChunk, StreamingResponse};
use serde_json::{Value, json};

use crate::config::HostConfig;
use crate::egress::read_bounded;

/// A hung engine call must not hold the cell.
const ENGINE_TIMEOUT: Duration = Duration::from_secs(120);
/// The largest engine answer read back, in bytes.
const MAX_ENGINE_BODY: usize = 64 * 1024 * 1024;

/// The outcome of one engine call requested by a cell.
pub(crate) enum EngineAnswer {
    /// A JSON status and body to hand back to `CellCore::resume_engine`.
    Answer(u16, String),
    /// A streamed export response returned directly to the HTTP caller.
    Stream(StreamingResponse),
}

fn unavailable() -> EngineAnswer {
    EngineAnswer::Answer(
        503,
        json!({"code": "analytics.unavailable", "detail": "the analytics engine is unreachable"})
            .to_string(),
    )
}

fn stream_answer<E: std::fmt::Display>(
    call: &Value,
    content_type: String,
    chunks: impl Stream<Item = Result<bytes::Bytes, E>> + Send + 'static,
) -> EngineAnswer {
    let Some(stream) = call.get("stream").and_then(Value::as_object) else {
        return unavailable();
    };
    let mut headers: HashMap<String, String> = stream
        .iter()
        .filter_map(|(name, value)| value.as_str().map(|value| (name.clone(), value.to_owned())))
        .collect();
    headers.insert("content-type".to_owned(), content_type);
    headers.insert("cache-control".to_owned(), "no-store".to_owned());
    let (sender, receiver) = tokio::sync::mpsc::channel(2);
    let Ok(response) = StreamingResponse::from_parts(200, headers, receiver) else {
        return unavailable();
    };
    drop(tokio::spawn(async move {
        futures::pin_mut!(chunks);
        loop {
            let chunk = tokio::select! {
                () = sender.closed() => break,
                chunk = chunks.next() => chunk,
            };
            let (chunk, finished) = match chunk {
                Some(Ok(bytes)) => (ResponseChunk::Data { data: bytes.to_vec(), finish: false }, false),
                Some(Err(error)) => {
                    tracing::warn!(%error, "analytics export stream failed");
                    (ResponseChunk::Error("analytics export stream failed".to_owned()), true)
                }
                None => (ResponseChunk::Data { data: Vec::new(), finish: true }, true),
            };
            if sender.send(chunk).await.is_err() || finished {
                break;
            }
        }
    }));
    EngineAnswer::Stream(response)
}

/// Dispatch one engine call to either the external `norn-olapd` sidecar (when
/// `NORN_OLAP_URL` is configured) or the in-process embedded `DataFusion`
/// engine.
pub(crate) async fn execute(
    config: &HostConfig,
    embedded: Option<&EmbeddedOlap>,
    http: &reqwest::Client,
    call: &Value,
    now_ms: u64,
) -> EngineAnswer {
    if let Some(url) = config.olap_url.as_deref() {
        return execute_http(url, http, call).await;
    }
    if let Some(embedded) = embedded {
        return embedded.execute(http, call, now_ms).await;
    }
    unavailable()
}

async fn execute_http(url: &str, http: &reqwest::Client, call: &Value) -> EngineAnswer {
    let Some(op) = call.get("op").and_then(Value::as_str) else {
        return unavailable();
    };
    let body = call
        .get("body")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let sent = http
        .post(format!("{url}/v1/{op}"))
        .bearer_auth(
            call.get("credential")
                .and_then(Value::as_str)
                .unwrap_or_default(),
        )
        .header("content-type", "application/json")
        .body(body)
        .timeout(ENGINE_TIMEOUT)
        .send()
        .await;
    let response = match sent {
        Ok(response) => response,
        Err(error) => {
            tracing::error!(error = %error, "analytics engine call failed");
            return unavailable();
        }
    };
    let status = response.status().as_u16();
    let content_type = response
        .headers()
        .get("content-type")
        .and_then(|value| value.to_str().ok())
        .unwrap_or("application/octet-stream")
        .to_owned();
    if status == 200 && call.get("stream").is_some_and(Value::is_object) {
        return stream_answer(call, content_type, response.bytes_stream());
    }
    let Some(bytes) = read_bounded(response, MAX_ENGINE_BODY).await else {
        return unavailable();
    };
    if status != 200 {
        tracing::error!(op, status, "analytics engine answered");
    }
    EngineAnswer::Answer(status, String::from_utf8_lossy(&bytes).into_owned())
}

#[cfg(feature = "datafusion")]
mod embedded {
    use std::collections::BTreeMap;
    use std::fmt::Write as _;
    use std::io::{Read as _, Write as _};
    use std::path::Path;
    use std::sync::{Arc, Mutex, PoisonError, Weak};
    use std::time::Duration;

    use anyhow::{Context as _, Result, anyhow};
    use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
    use norn_api::olap_credential::{Issuer, Keyring};
    use norn_cell::analytics::datafusion::{Cancellation, Engine, Settings};
    use norn_cell::analytics::{
        AnalyticalEngine, EngineOutcome, EngineRefusal, EvaluateRequest, ExportFormat,
        ExportRequest, FrontierRequest, LandRequest, LandedFile, LineageRequest, MembersRequest,
        PageRequest, ProfileRequest, SettleRequest, StoreBody, SyncRequest, TenantId,
        dispatch_evaluate, dispatch_members,
    };
    use serde::Serialize;
    use serde::de::DeserializeOwned;
    use serde_json::{Value, json};
    use sha2::{Digest as _, Sha256};
    use tokio::sync::Semaphore;
    use tokio::io::AsyncReadExt as _;

    use super::{ENGINE_TIMEOUT, EngineAnswer, stream_answer};
    use crate::config::{HostConfig, Olap};

    /// Maximum concurrent analytical calls running on blocking worker threads.
    const MAX_EMBEDDED_WORKERS: usize = 8;
    /// Presigned object transfer timeout for `land` and `store` operations.
    const TRANSFER_TIMEOUT: Duration = Duration::from_secs(600);
    /// Largest dataset object a landing may download, in bytes (4 GiB).
    const MAX_FILE_BYTES: u64 = 4 * 1024 * 1024 * 1024;
    /// Chunk size when streaming a landed Parquet file to presigned storage.
    const UPLOAD_CHUNK_BYTES: usize = 64 * 1024;

    static SHARED: Mutex<Option<Arc<EmbeddedOlap>>> = Mutex::new(None);

    struct CancelOnDrop(Cancellation);

    impl Drop for CancelOnDrop {
        fn drop(&mut self) {
            self.0.cancel();
        }
    }

    /// Shared in-process `DataFusion` engine with ephemeral per-process
    /// credential verification and bounded analytical concurrency.
    pub struct EmbeddedOlap {
        engine: Arc<Engine>,
        signing_key: String,
        keyring: Keyring,
        permits: Arc<Semaphore>,
        tenants: Mutex<BTreeMap<TenantId, Weak<Semaphore>>>,
    }

    impl std::fmt::Debug for EmbeddedOlap {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.debug_struct("EmbeddedOlap").finish_non_exhaustive()
        }
    }

    impl EmbeddedOlap {
        /// Construct a new in-process `DataFusion` engine with `settings` and an
        /// ephemeral per-process Ed25519 credential keypair.
        ///
        /// # Errors
        /// The data directory cannot be created or the memory limit is invalid.
        pub fn new(settings: Settings) -> Result<Self> {
            let engine = Engine::new(settings).context("initialize embedded DataFusion engine")?;
            let (signing_key, keyring) = ephemeral_credentials()?;
            Ok(Self {
                engine: Arc::new(engine),
                signing_key,
                keyring,
                permits: Arc::new(Semaphore::new(MAX_EMBEDDED_WORKERS)),
                tenants: Mutex::new(BTreeMap::new()),
            })
        }

        fn tenant_queue(&self, tenant: &TenantId) -> Arc<Semaphore> {
            let mut tenants = self.tenants.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(queue) = tenants.get(tenant).and_then(Weak::upgrade) {
                return queue;
            }
            tenants.retain(|_, queue| queue.strong_count() > 0);
            let queue = Arc::new(Semaphore::new(1));
            tenants.insert(tenant.clone(), Arc::downgrade(&queue));
            queue
        }

        /// The analytics settings handed to [`crate::core::CellCore::enable_analytics`].
        #[must_use]
        pub fn olap(&self) -> Olap {
            Olap {
                signing_key: Some(self.signing_key.clone()),
                engine: Some("datafusion".to_owned()),
            }
        }

        /// Execute one cell-signed analytics engine call in-process on a bounded
        /// blocking worker thread.
        pub(crate) async fn execute(
            &self,
            http: &reqwest::Client,
            call: &Value,
            now_ms: u64,
        ) -> EngineAnswer {
            let Some(op) = call.get("op").and_then(Value::as_str) else {
                return refusal_answer(400, "analytics.invalid", "missing operation");
            };
            let body = call.get("body").and_then(Value::as_str).unwrap_or_default();
            let credential = call
                .get("credential")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let verified = match self
                .keyring
                .verify_head(credential, op, now_ms)
                .and_then(|head| head.body(body.as_bytes()))
            {
                Ok(tenant) => tenant,
                Err(denied) => {
                    tracing::warn!(
                        op,
                        reason = denied.label(),
                        "embedded analytics refused credential"
                    );
                    return unauthorized();
                }
            };
            let timeout = if op == "land" || op == "store" {
                TRANSFER_TIMEOUT
            } else {
                ENGINE_TIMEOUT
            };
            let deadline = tokio::time::Instant::now() + timeout;
            let Ok(Ok(tenant_permit)) =
                tokio::time::timeout_at(deadline, self.tenant_queue(&verified).acquire_owned()).await
            else {
                return busy();
            };
            let Ok(Ok(global_permit)) =
                tokio::time::timeout_at(deadline, Arc::clone(&self.permits).acquire_owned()).await
            else {
                return busy();
            };
            let engine = Arc::clone(&self.engine);
            let http = http.clone();
            let handle = tokio::runtime::Handle::current();
            let op_owned = op.to_owned();
            let body_owned = body.to_owned();
            let cancellation = Cancellation::default();
            let _cancel_on_drop = CancelOnDrop(cancellation.clone());
            let mut worker = tokio::task::spawn_blocking(move || {
                let _permits = (tenant_permit, global_permit);
                cancellation.run(|| {
                    dispatch(&engine, &http, &handle, &verified, &op_owned, &body_owned, &cancellation)
                })
            });
            let joined = tokio::time::timeout_at(deadline, &mut worker).await;
            match joined {
                Ok(Ok(DispatchOutcome::Json(status, text))) => {
                    if status != 200 {
                        tracing::error!(op, status, "embedded analytics answered");
                    }
                    EngineAnswer::Answer(status, text)
                }
                Ok(Ok(DispatchOutcome::Export(content_type, file))) => {
                    let chunks = futures::stream::try_unfold(tokio::fs::File::from_std(file), |mut file| async move {
                        let mut bytes = vec![0_u8; UPLOAD_CHUNK_BYTES];
                        let read = file.read(&mut bytes).await?;
                        bytes.truncate(read);
                        Ok::<_, std::io::Error>((read != 0).then(|| (bytes::Bytes::from(bytes), file)))
                    });
                    stream_answer(call, content_type.to_owned(), chunks)
                }
                Ok(Err(error)) => {
                    tracing::error!(op, error = %error, "embedded analytics worker panicked");
                    refusal_answer(500, "analytics.engine", "embedded analytics worker failed")
                }
                Err(_elapsed) => {
                    worker.abort();
                    tracing::error!(op, "embedded analytics call timed out");
                    busy()
                }
            }
        }
    }

    /// The process-wide shared embedded `DataFusion` engine, initialized lazily
    /// when `config.embedded_olap()` is true.
    ///
    /// # Errors
    /// Embedded engine directories cannot be created or settings are invalid.
    pub fn shared(config: &HostConfig) -> Result<Option<Arc<EmbeddedOlap>>> {
        if !config.embedded_olap() {
            return Ok(None);
        }
        let mut slot = SHARED.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(existing) = slot.as_ref() {
            return Ok(Some(Arc::clone(existing)));
        }
        let created = Arc::new(EmbeddedOlap::new(Settings {
            root: config.olap_data_dir(),
            memory_limit: config.olap_memory_limit().to_owned(),
            threads: config.olap_threads(),
        })?);
        *slot = Some(Arc::clone(&created));
        Ok(Some(created))
    }

    fn ephemeral_credentials() -> Result<(String, Keyring)> {
        let mut seed = [0_u8; 32];
        let (left, right) = seed.split_at_mut(16);
        left.copy_from_slice(uuid::Uuid::new_v4().as_bytes());
        right.copy_from_slice(uuid::Uuid::new_v4().as_bytes());
        let signing_key = format!("embedded:{}", URL_SAFE_NO_PAD.encode(seed));
        let issuer = Issuer::parse(&signing_key)
            .map_err(|error| anyhow!("build embedded OLAP issuer: {error}"))?;
        let keyring = Keyring::parse(&issuer.public_spec())
            .map_err(|error| anyhow!("build embedded OLAP keyring: {error}"))?;
        Ok((signing_key, keyring))
    }

    enum DispatchOutcome {
        Json(u16, String),
        Export(&'static str, std::fs::File),
    }

    trait Scoped {
        fn tenant(&self) -> &TenantId;
    }

    macro_rules! scoped {
        ($($request:ty),*) => {$(
            impl Scoped for $request {
                fn tenant(&self) -> &TenantId {
                    &self.tenant
                }
            }
        )*};
    }

    scoped!(
        FrontierRequest,
        SyncRequest,
        EvaluateRequest,
        MembersRequest,
        ProfileRequest,
        PageRequest,
        LineageRequest,
        ExportRequest
    );

    impl Scoped for LandRequest {
        fn tenant(&self) -> &TenantId {
            &self.load.tenant
        }
    }

    impl Scoped for SettleRequest {
        fn tenant(&self) -> &TenantId {
            &self.land.load.tenant
        }
    }

    impl Scoped for StoreBody {
        fn tenant(&self) -> &TenantId {
            &self.request().land.load.tenant
        }
    }

    fn refusal(code: &str, detail: &str) -> EngineRefusal {
        EngineRefusal {
            code: code.to_owned(),
            detail: detail.to_owned(),
        }
    }

    fn refusal_json(code: &str, detail: &str) -> String {
        serde_json::to_string(&refusal(code, detail)).unwrap_or_else(|_e| String::from("{}"))
    }

    fn refusal_answer(status: u16, code: &str, detail: &str) -> EngineAnswer {
        EngineAnswer::Answer(status, refusal_json(code, detail))
    }

    fn unauthorized() -> EngineAnswer {
        refusal_answer(401, "analytics.unauthorized", "the caller is not the cell")
    }

    fn busy() -> EngineAnswer {
        EngineAnswer::Answer(503, json!({"code": "analytics.busy"}).to_string())
    }

    fn parse_scoped<T: DeserializeOwned + Scoped>(
        body: &str,
        tenant: &TenantId,
    ) -> Result<T, DispatchOutcome> {
        let parsed: T = serde_json::from_str(body).map_err(|error| {
            DispatchOutcome::Json(400, refusal_json("analytics.invalid", &error.to_string()))
        })?;
        if parsed.tenant() != tenant {
            return Err(DispatchOutcome::Json(
                401,
                refusal_json("analytics.unauthorized", "the caller is not the cell"),
            ));
        }
        Ok(parsed)
    }

    fn answer_json<T: DeserializeOwned + Scoped, R: Serialize>(
        body: &str,
        tenant: &TenantId,
        operation: impl FnOnce(T) -> EngineOutcome<R>,
    ) -> DispatchOutcome {
        let parsed = match parse_scoped::<T>(body, tenant) {
            Ok(parsed) => parsed,
            Err(outcome) => return outcome,
        };
        match operation(parsed) {
            Ok(result) => match serde_json::to_string(&result) {
                Ok(text) => DispatchOutcome::Json(200, text),
                Err(error) => {
                    DispatchOutcome::Json(500, refusal_json("analytics.engine", &error.to_string()))
                }
            },
            Err(refused) => DispatchOutcome::Json(
                norn_cell_do::olap::refusal_status(&refused.code),
                serde_json::to_string(&refused).unwrap_or_else(|_e| String::from("{}")),
            ),
        }
    }

    fn dispatch(
        engine: &Engine,
        http: &reqwest::Client,
        handle: &tokio::runtime::Handle,
        tenant: &TenantId,
        op: &str,
        body: &str,
        cancellation: &Cancellation,
    ) -> DispatchOutcome {
        let backend: &dyn AnalyticalEngine = engine;
        match op {
            "frontier" => answer_json(body, tenant, |r: FrontierRequest| {
                backend.mirror_frontier(&r)
            }),
            "sync" => answer_json(body, tenant, |r: SyncRequest| backend.mirror_sync(&r)),
            "evaluate" => answer_json(body, tenant, |r: EvaluateRequest| {
                dispatch_evaluate(backend, &r)
            }),
            "members" => answer_json(body, tenant, |r: MembersRequest| {
                dispatch_members(backend, &r)
            }),
            "profile" => answer_json(body, tenant, |r: ProfileRequest| {
                backend.profile_objects(&r)
            }),
            "page" => answer_json(body, tenant, |r: PageRequest| backend.query_page(&r)),
            "lineage" => answer_json(body, tenant, |r: LineageRequest| backend.query_lineage(&r)),
            "land" => answer_json(body, tenant, |r: LandRequest| {
                backend.land_dataset(&r, &mut |file| {
                    handle.block_on(transfer(cancellation, download_to_file(http, &r.load.file.url, file)))
                })
            }),
            "settle" => answer_json(body, tenant, |r: SettleRequest| backend.settle_dataset(&r)),
            "store" => answer_json(body, tenant, |r: StoreBody| {
                let request = r.request();
                let sha256 =
                    |file: Option<&LandedFile>| file.map_or_default(|file| file.sha256.clone());
                let (data_sha256, held_sha256) = (
                    sha256(request.landed.data.as_ref()),
                    sha256(request.landed.held.as_ref()),
                );
                let (data_url, held_url) = (request.data.url.clone(), request.held.url.clone());
                backend.store_dataset(&r, &mut |data, held| {
                    handle.block_on(transfer(cancellation, async {
                        upload_from_file(http, &data_url, data, &data_sha256).await?;
                        upload_from_file(http, &held_url, held, &held_sha256).await
                    }))
                })
            }),
            "export" => export_file(backend, tenant, body),
            _ => DispatchOutcome::Json(404, refusal_json("analytics.unknown", "no such operation")),
        }
    }

    async fn transfer(
        cancellation: &Cancellation,
        work: impl Future<Output = EngineOutcome<()>>,
    ) -> EngineOutcome<()> {
        tokio::select! {
            () = cancellation.cancelled() => Err(refusal("analytics.busy", "the transfer was cancelled")),
            result = work => result,
        }
    }

    fn export_file(
        backend: &dyn AnalyticalEngine,
        tenant: &TenantId,
        body: &str,
    ) -> DispatchOutcome {
        let parsed = match parse_scoped::<ExportRequest>(body, tenant) {
            Ok(parsed) => parsed,
            Err(outcome) => return outcome,
        };
        let content_type = match parsed.format {
            ExportFormat::Parquet => "application/vnd.apache.parquet",
            ExportFormat::Jsonl => "application/x-ndjson",
        };
        let path = match backend.export_dataset(&parsed) {
            Ok(path) => path,
            Err(refused) => {
                return DispatchOutcome::Json(
                    norn_cell_do::olap::refusal_status(&refused.code),
                    serde_json::to_string(&refused).unwrap_or_else(|_e| String::from("{}")),
                );
            }
        };
        let opened = std::fs::File::open(&path);
        let _removed = std::fs::remove_file(&path);
        match opened {
            Ok(file) => DispatchOutcome::Export(content_type, file),
            Err(error) => DispatchOutcome::Json(503, refusal_json("analytics.unavailable", &error.to_string())),
        }
    }

    async fn download_to_file(
        http: &reqwest::Client,
        url: &str,
        mut file: std::fs::File,
    ) -> EngineOutcome<()> {
        let unreadable = |detail: String| refusal("bulk.unreadable", &detail);
        let mut response = http
            .get(url)
            .timeout(TRANSFER_TIMEOUT)
            .send()
            .await
            .map_err(|e| unreadable(format!("the object could not be read: {e}")))?;
        if response.status() != reqwest::StatusCode::OK {
            return Err(unreadable(format!(
                "the object store answered {}",
                response.status()
            )));
        }
        let mut written = 0_u64;
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|e| unreadable(format!("the object could not be read: {e}")))?
        {
            let len = u64::try_from(chunk.len()).unwrap_or(u64::MAX);
            written = written.saturating_add(len);
            if written > MAX_FILE_BYTES {
                return Err(unreadable(
                    "the object exceeds the maximum download size".to_owned(),
                ));
            }
            file.write_all(&chunk)
                .map_err(|e| unreadable(format!("the object could not be read: {e}")))?;
        }
        file.sync_all()
            .map_err(|e| unreadable(format!("the object could not be read: {e}")))
    }

    async fn upload_from_file(
        http: &reqwest::Client,
        url: &str,
        path: &Path,
        sha256: &str,
    ) -> EngineOutcome<()> {
        let unwritable = |detail: String| refusal("bulk.unwritable", &detail);
        let file = std::fs::File::open(path)
            .map_err(|e| unwritable(format!("a landed file could not be read: {e}")))?;
        let length = file
            .metadata()
            .map_err(|e| unwritable(format!("a landed file could not be read: {e}")))?
            .len();
        let hasher = Arc::new(Mutex::new(Sha256::new()));
        let stream = futures::stream::unfold(
            (file, Arc::clone(&hasher)),
            |(mut file, hasher)| async move {
                let mut buf = vec![0_u8; UPLOAD_CHUNK_BYTES];
                match file.read(&mut buf) {
                    Ok(0) => None,
                    Ok(read) => {
                        buf.truncate(read);
                        hasher
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner)
                            .update(&buf);
                        Some((
                            Ok::<bytes::Bytes, std::io::Error>(bytes::Bytes::from(buf)),
                            (file, hasher),
                        ))
                    }
                    Err(error) => Some((Err(error), (file, hasher))),
                }
            },
        );
        let response = http
            .put(url)
            .timeout(TRANSFER_TIMEOUT)
            .header("content-type", "application/vnd.apache.parquet")
            .header("content-length", length.to_string())
            .body(reqwest::Body::wrap_stream(stream))
            .send()
            .await
            .map_err(|e| unwritable(format!("the object could not be written: {e}")))?;
        if !response.status().is_success() {
            return Err(unwritable(format!(
                "the object store answered {}",
                response.status()
            )));
        }
        let digest = std::mem::take(&mut *hasher.lock().unwrap_or_else(PoisonError::into_inner))
            .finalize()
            .iter()
            .fold(String::with_capacity(64), |mut out, byte| {
                let _infallible = write!(out, "{byte:02x}");
                out
            });
        if digest == sha256 {
            Ok(())
        } else {
            Err(refusal(
                "bulk.digest_mismatch",
                "the bytes sent are not the landed file",
            ))
        }
    }
}

#[cfg(not(feature = "datafusion"))]
mod embedded {
    use std::sync::Arc;

    use anyhow::Result;
    use serde_json::Value;

    use super::{EngineAnswer, unavailable};
    use crate::config::{HostConfig, Olap};

    /// Placeholder when built without the `datafusion` feature.
    #[derive(Debug)]
    pub struct EmbeddedOlap {
        _private: (),
    }

    impl EmbeddedOlap {
        /// The analytics settings (never constructed without `datafusion`).
        #[must_use]
        #[allow(
            clippy::unused_self,
            reason = "matches the datafusion-enabled EmbeddedOlap::olap signature"
        )]
        pub fn olap(&self) -> Olap {
            Olap {
                signing_key: None,
                engine: None,
            }
        }

        #[allow(
            clippy::unused_self,
            reason = "matches the datafusion-enabled EmbeddedOlap::execute signature"
        )]
        pub(crate) fn execute(
            &self,
            _http: &reqwest::Client,
            _call: &Value,
            _now_ms: u64,
        ) -> std::future::Ready<EngineAnswer> {
            std::future::ready(unavailable())
        }
    }

    /// Always `Ok(None)` when built without the `datafusion` feature.
    ///
    /// # Errors
    /// Never fails.
    pub fn shared(_config: &HostConfig) -> Result<Option<Arc<EmbeddedOlap>>> {
        Ok(None)
    }
}

pub use embedded::{EmbeddedOlap, shared};

#[cfg(all(test, feature = "datafusion"))]
mod tests {
    use norn_api::compose_routes::COMPOSE_ENGINE_AVAILABLE;
    use norn_api::olap_credential::Issuer;
    use norn_cell::analytics::TenantId;
    use norn_cell::analytics::datafusion::Settings;
    use norn_cell::compose::{ComposeInputView, ComposeLimits, compose_views};
    use serde_json::{Value, json};

    use super::{EmbeddedOlap, EngineAnswer, execute};
    use crate::config::HostConfig;

    const NOW: u64 = 1_770_000_000_000;
    const FR: &str = r#"{"tenant":"{T}","world":"main","links":[],"modelPin":"m1","tables":[{"name":"t.Sale","pin":"p1","columns":[{"id":"region","kind":"text","nullable":false},{"id":"amount","kind":"decimal","scale":2,"nullable":false},{"id":"at","kind":"timestamp","nullable":false}]}]}"#;
    const SY: &str = r#"{"tenant":"{T}","world":"main","after":0,"through":1,"modelPin":"m1","schemaPins":{"t.Sale":"p1"},"links":[],"rows":[{"table":"t.Sale","objectType":"t.Sale","id":"s1","version":1,"commitSeq":1,"scope":"org_a/prod","model":"m1","bad":false,"values":[{"t":"text","v":"eu"},{"t":"number","v":"12.50"},{"t":"instant","v":{"text":"2025-01-02T00:00:00Z","secs":1735776000,"nanos":0}}]}]}"#;
    const EV: &str = r#"{"tenant":"{T}","source":{"kind":"mirror","world":"main","table":"t.Sale","frontier":1,"scope":"org_a/prod","excluded":[]},"inlineMembers":10,"modelPin":"m1","query":{"filters":[],"window":{"column":"at","start":[1735689600,0],"end":[1738368000,0]},"dimensions":[{"kind":"column","column":"region"}],"operands":[{"column":"amount","filters":[]}]}}"#;
    const PR: &str = r#"{"tenant":"{T}","source":{"kind":"mirror","world":"main","table":"t.Sale","frontier":1,"scope":"org_a/prod","excluded":[]},"columns":["region","amount"],"modelPin":"m1","cellRevision":"r1"}"#;
    const PG: &str = r#"{"tenant":"{T}","source":{"kind":"mirror","world":"main","table":"t.Sale","frontier":1,"scope":"org_a/prod","excluded":[]},"filters":[],"sort":[],"offset":0,"limit":10,"modelPin":"m1"}"#;
    const EX: &str = r#"{"tenant":"{T}","source":{"kind":"mirror","world":"main","table":"t.Sale","frontier":1,"scope":"org_a/prod","excluded":[]},"columns":["region"],"format":"jsonl","modelPin":"m1"}"#;
    const CV: &str = r#"[{"view_name":"f","snapshot_seq":1,"read_receipt_sha256":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","columns":[{"name":"w","additivity":"non_additive","is_key":true},{"name":"a","additivity":"additive"}],"rows":[{"w":1,"a":100}]}]"#;

    #[tokio::test]
    async fn embedded_datafusion_runs_mirror_queries_and_enforces_tenant_credentials() {
        let root = std::env::temp_dir().join(format!("norn-rivet-olap-{}", uuid::Uuid::new_v4()));
        let cfg = Settings {
            root: root.clone(),
            memory_limit: "64MB".into(),
            threads: 1,
        };
        let e = EmbeddedOlap::new(cfg).expect("embedded");
        let i = Issuer::parse(e.olap().signing_key.as_deref().expect("k")).expect("iss");
        let (hc, http) = (HostConfig::default(), reqwest::Client::new());
        let call = |t: &TenantId, bt: &TenantId, op: &'static str, tpl: &'static str| {
            let b = tpl.replace("{T}", bt.as_str());
            let cred = i.mint(t, op, b.as_bytes(), NOW);
            let st = (op == "export").then(|| json!({"x-norn": "1"}));
            let c = json!({"op": op, "body": b, "credential": cred, "stream": st});
            let (hc, e, http) = (&hc, &e, &http);
            async move { execute(hc, Some(e), http, &c, NOW).await }
        };
        let run = |t: &TenantId, op: &'static str, tpl: &'static str| {
            let fut = call(t, t, op, tpl);
            async move {
                match fut.await {
                    EngineAnswer::Answer(st, s) => {
                        (st, serde_json::from_str(&s).unwrap_or(Value::Null))
                    }
                    EngineAnswer::Stream(_) => (0, Value::Null),
                }
            }
        };
        let (t1, t2) = (
            TenantId::of_scope("org_a/prod"),
            TenantId::of_scope("org_b/prod"),
        );
        assert!(hc.embedded_olap() && COMPOSE_ENGINE_AVAILABLE);
        let fr = run(&t1, "frontier", FR).await;
        assert_eq!(fr, (200, json!({"frontier": 0})));
        assert_eq!(run(&t1, "sync", SY).await.0, 200);
        let cat = format!("t/{}/catalog.json", t1.as_str());
        assert!(root.join(cat).is_file());
        let ev = run(&t1, "evaluate", EV).await;
        let tot = ev.1.pointer("/buckets/0/totals/0").and_then(Value::as_str);
        assert_eq!((ev.0, tot), (200, Some("12500000")));
        let pr = run(&t1, "profile", PR).await;
        let rows = pr.1.get("rows").and_then(Value::as_u64);
        assert_eq!((pr.0, rows), (200, Some(1)));
        let pg = run(&t1, "page", PG).await;
        let n = pg.1.get("rows").and_then(Value::as_array).map(Vec::len);
        assert_eq!((pg.0, n), (200, Some(1)));
        let out = call(&t1, &t1, "export", EX).await;
        let ok = matches!(out, EngineAnswer::Stream(r) if r.status() == 200
            && String::from_utf8_lossy(r.body()).contains("\"eu\""));
        let bad = call(&t2, &t1, "frontier", FR).await;
        assert!(ok && matches!(bad, EngineAnswer::Answer(401, _)));
        let vs: Vec<ComposeInputView> = serde_json::from_str(CV).expect("cv");
        let sql = "SELECT w, a + 5 AS t FROM f ORDER BY w";
        let got = std::thread::spawn(move || compose_views(&vs, sql, ComposeLimits::default()))
            .join()
            .expect("j")
            .expect("c");
        let val = got.rows.first().and_then(|r| r.get("t"));
        assert!(got.derived_sql && val == Some(&json!(105)));
        let _cleaned = std::fs::remove_dir_all(&root);
    }
}
