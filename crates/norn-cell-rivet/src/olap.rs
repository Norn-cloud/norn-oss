//! Tenant analytics engine dispatch for `norn-cell-rivet`.
//!
//! When `NORN_OLAP_URL` is set, calls are forwarded to the external `norn-olapd`
//! sidecar over HTTP with per-call Ed25519 credentials. When `NORN_OLAP_URL` is
//! unset and the `datafusion` feature is enabled, calls run in-process on a
//! shared, bounded [`norn_cell::analytics::datafusion::Engine`] offloaded onto
//! blocking worker threads so heavy analytical scans stay isolated from OLTP
//! commit latency.

use std::time::Duration;

use futures::{Stream, StreamExt as _};
use norn_api::analytics_routes::EngineCall;
use norn_cell::analytics::TenantId;
use rivetkit::{ResponseChunk, StreamingResponse};
use serde_json::json;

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

fn stream_answer<E: std::fmt::Display + Send + 'static>(
    call: &EngineCall,
    content_type: String,
    chunks: impl Stream<Item = Result<bytes::Bytes, E>> + Send + 'static,
) -> EngineAnswer {
    let Some(stream) = &call.stream else {
        return unavailable();
    };
    let mut headers: std::collections::HashMap<String, String> = stream
        .iter()
        .map(|(name, value)| (name.clone(), value.clone()))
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
                Some(Ok(bytes)) => (
                    ResponseChunk::Data {
                        data: bytes.to_vec(),
                        finish: false,
                    },
                    false,
                ),
                Some(Err(error)) => {
                    tracing::warn!(%error, "analytics export stream failed");
                    (
                        ResponseChunk::Error("analytics export stream failed".to_owned()),
                        true,
                    )
                }
                None => (
                    ResponseChunk::Data {
                        data: Vec::new(),
                        finish: true,
                    },
                    true,
                ),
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
    tenant: TenantId,
    call: &EngineCall,
) -> EngineAnswer {
    if let Some(url) = config.olap_url.as_deref() {
        return execute_http(url, http, call).await;
    }
    if let Some(embedded) = embedded {
        return embedded.execute(http, tenant, call).await;
    }
    unavailable()
}

async fn execute_http(url: &str, http: &reqwest::Client, call: &EngineCall) -> EngineAnswer {
    let op = call.op.as_str();
    let sent = http
        .post(format!("{url}/v1/{op}"))
        .bearer_auth(call.credential.as_deref().unwrap_or_default())
        .header("content-type", "application/json")
        .body(call.body.clone())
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
    if status == 200 && call.stream.is_some() {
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
    use norn_api::analytics_routes::EngineCall;
    use norn_cell::analytics::datafusion::{Cancellation, Engine, Settings};
    use norn_cell::analytics::{
        EngineOutcome, EngineRefusal, FrontierRequest, SyncRequest, TenantId,
    };
    use norn_cell_do::olap::dispatch::{Reply, Transfers, dispatch};
    use sha2::{Digest as _, Sha256};
    use tokio::io::AsyncReadExt as _;
    use tokio::sync::Semaphore;

    use super::{ENGINE_TIMEOUT, EngineAnswer, stream_answer};
    use crate::config::HostConfig;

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
        permits: Arc<Semaphore>,
        tenants: Mutex<BTreeMap<TenantId, Weak<Semaphore>>>,
    }

    impl std::fmt::Debug for EmbeddedOlap {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.debug_struct("EmbeddedOlap").finish_non_exhaustive()
        }
    }

    impl EmbeddedOlap {
        /// Construct a new in-process `DataFusion` engine with `settings`.
        ///
        /// # Errors
        /// The data directory cannot be created or the memory limit is invalid.
        pub fn new(settings: Settings) -> Result<Self> {
            let engine = Engine::new(settings).context("initialize embedded DataFusion engine")?;
            Ok(Self {
                engine: Arc::new(engine),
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

        /// Execute one analytics operation on behalf of the cell's bound tenant.
        pub(crate) async fn execute(
            &self,
            http: &reqwest::Client,
            tenant: TenantId,
            call: &EngineCall,
        ) -> EngineAnswer {
            let op = call.op.as_str();
            let timeout = if op == "land" || op == "store" {
                TRANSFER_TIMEOUT
            } else {
                ENGINE_TIMEOUT
            };
            let http = http.clone();
            let handle = tokio::runtime::Handle::current();
            let op_owned = op.to_owned();
            let body_owned = call.body.clone();
            let scoped_tenant = tenant.clone();
            let joined = self
                .run(tenant, timeout, move |engine, cancellation| {
                    let transfers = PresignedTransfers {
                        http: &http,
                        handle: &handle,
                        cancellation,
                    };
                    dispatch(
                        engine,
                        &transfers,
                        &scoped_tenant,
                        &op_owned,
                        body_owned.as_bytes(),
                    )
                })
                .await;
            match joined {
                Ok(Reply::Json(status, text)) => {
                    if status != 200 {
                        tracing::error!(op, status, "embedded analytics answered");
                    }
                    EngineAnswer::Answer(status, text)
                }
                Ok(Reply::Export(export)) => {
                    let content_type = export.content_type;
                    let file = match export.open() {
                        Ok(file) => file,
                        Err(error) => {
                            return refusal_answer(
                                503,
                                "analytics.unavailable",
                                &error.to_string(),
                            );
                        }
                    };
                    let chunks = futures::stream::try_unfold(
                        tokio::fs::File::from_std(file),
                        |mut file| async move {
                            let mut bytes = vec![0_u8; UPLOAD_CHUNK_BYTES];
                            let read = file.read(&mut bytes).await?;
                            bytes.truncate(read);
                            Ok::<_, std::io::Error>(
                                (read != 0).then(|| (bytes::Bytes::from(bytes), file)),
                            )
                        },
                    );
                    stream_answer(call, content_type.to_owned(), chunks)
                }
                Err(error) => {
                    tracing::warn!(op, %error, "embedded analytics call failed");
                    refusal_answer(
                        503,
                        "analytics.busy",
                        "the analytics engine did not finish in time",
                    )
                }
            }
        }

        pub(crate) async fn frontier(&self, request: FrontierRequest) -> Result<u64> {
            self.run(request.tenant.clone(), ENGINE_TIMEOUT, move |engine, _| {
                engine.frontier(&request)
            })
            .await?
            .map(|answer| answer.frontier)
            .map_err(|error| anyhow!("{}: {}", error.code, error.detail))
        }

        pub(crate) async fn append(&self, batch: SyncRequest) -> Result<u64> {
            self.run(batch.tenant.clone(), ENGINE_TIMEOUT, move |engine, _| {
                engine.sync(&batch)
            })
            .await?
            .map(|answer| answer.frontier)
            .map_err(|error| anyhow!("{}: {}", error.code, error.detail))
        }

        async fn run<T: Send + 'static>(
            &self,
            tenant: TenantId,
            timeout: Duration,
            work: impl FnOnce(&Engine, &Cancellation) -> T + Send + 'static,
        ) -> Result<T> {
            let deadline = tokio::time::Instant::now()
                .checked_add(timeout)
                .context("analytics deadline overflowed")?;
            let tenant_permit =
                tokio::time::timeout_at(deadline, self.tenant_queue(&tenant).acquire_owned())
                    .await??;
            let global_permit =
                tokio::time::timeout_at(deadline, Arc::clone(&self.permits).acquire_owned())
                    .await??;
            let engine = Arc::clone(&self.engine);
            let cancellation = Cancellation::default();
            let _cancel_on_drop = CancelOnDrop(cancellation.clone());
            let mut worker = tokio::task::spawn_blocking(move || -> Result<T> {
                let _permits = (tenant_permit, global_permit);
                let runtime = tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(1)
                    .enable_all()
                    .build()?;
                let _entered = runtime.enter();
                Ok(cancellation.run(|| work(&engine, &cancellation)))
            });
            match tokio::time::timeout_at(deadline, &mut worker).await {
                Ok(result) => result?,
                Err(elapsed) => {
                    worker.abort();
                    Err(elapsed.into())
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

    struct PresignedTransfers<'a> {
        http: &'a reqwest::Client,
        handle: &'a tokio::runtime::Handle,
        cancellation: &'a Cancellation,
    }

    impl Transfers for PresignedTransfers<'_> {
        fn download(&self, url: &str, file: std::fs::File) -> EngineOutcome<()> {
            self.handle.block_on(transfer(
                self.cancellation,
                download_to_file(self.http, url, file),
            ))
        }

        fn upload(&self, url: &str, path: &Path, digest: &str) -> EngineOutcome<()> {
            self.handle.block_on(transfer(
                self.cancellation,
                upload_from_file(self.http, url, path, digest),
            ))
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
    use norn_api::analytics_routes::EngineCall;
    use norn_cell::analytics::TenantId;

    use super::{EngineAnswer, unavailable};
    use crate::config::HostConfig;

    /// Placeholder when built without the `datafusion` feature.
    #[derive(Debug)]
    pub struct EmbeddedOlap {
        _private: (),
    }

    impl EmbeddedOlap {
        #[allow(
            clippy::unused_self,
            reason = "matches the datafusion-enabled EmbeddedOlap::execute signature"
        )]
        pub(crate) fn execute(
            &self,
            _http: &reqwest::Client,
            _tenant: TenantId,
            _call: &EngineCall,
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
    use norn_api::analytics_routes::EngineCall;
    use norn_cell::analytics::TenantId;
    use norn_cell::analytics::datafusion::Settings;
    use serde_json::{Value, json};

    use super::{EmbeddedOlap, EngineAnswer, execute};
    use crate::config::HostConfig;

    const FR: &str = r#"{"tenant":"{T}","world":"main","links":[],"modelPin":"m1","tables":[{"name":"t.Sale","pin":"p1","columns":[{"id":"region","kind":"text","nullable":false},{"id":"amount","kind":"decimal","scale":2,"nullable":false},{"id":"at","kind":"timestamp","nullable":false}]}]}"#;
    const SY: &str = r#"{"tenant":"{T}","world":"main","after":0,"through":1,"modelPin":"m1","schemaPins":{"t.Sale":"p1"},"links":[],"rows":[{"table":"t.Sale","objectType":"t.Sale","id":"s1","version":1,"commitSeq":1,"scope":"org_a/prod","model":"m1","bad":false,"values":[{"t":"text","v":"eu"},{"t":"number","v":"12.50"},{"t":"instant","v":{"text":"2025-01-02T00:00:00Z","secs":1735776000,"nanos":0}}]}]}"#;
    const EV: &str = r#"{"tenant":"{T}","source":{"kind":"mirror","world":"main","table":"t.Sale","frontier":1,"scope":"org_a/prod","excluded":[]},"inlineMembers":10,"modelPin":"m1","query":{"filters":[],"window":{"column":"at","start":[1735689600,0],"end":[1738368000,0]},"dimensions":[{"kind":"column","column":"region"}],"operands":[{"column":"amount","filters":[]}]}}"#;
    const PR: &str = r#"{"tenant":"{T}","source":{"kind":"mirror","world":"main","table":"t.Sale","frontier":1,"scope":"org_a/prod","excluded":[]},"columns":["region","amount"],"modelPin":"m1","cellRevision":"r1"}"#;
    const PG: &str = r#"{"tenant":"{T}","source":{"kind":"mirror","world":"main","table":"t.Sale","frontier":1,"scope":"org_a/prod","excluded":[]},"filters":[],"sort":[],"offset":0,"limit":10,"modelPin":"m1"}"#;
    const EX: &str = r#"{"tenant":"{T}","source":{"kind":"mirror","world":"main","table":"t.Sale","frontier":1,"scope":"org_a/prod","excluded":[]},"columns":["region"],"format":"jsonl","modelPin":"m1"}"#;
    #[tokio::test]
    async fn embedded_datafusion_runs_mirror_queries_and_enforces_the_actors_bound_tenant() {
        let root = std::env::temp_dir().join(format!("norn-rivet-olap-{}", uuid::Uuid::new_v4()));
        let cfg = Settings {
            root: root.clone(),
            memory_limit: "64MB".into(),
            threads: 1,
        };
        let e = EmbeddedOlap::new(cfg).expect("embedded");
        let (hc, http) = (HostConfig::default(), reqwest::Client::new());
        let call = |t: &TenantId, bt: &TenantId, op: &'static str, tpl: &'static str| {
            let b = tpl.replace("{T}", bt.as_str());
            let stream = (op == "export").then(|| [("x-norn".to_owned(), "1".to_owned())].into());
            let c = EngineCall {
                op: op.to_owned(),
                digest: String::new(),
                body: b,
                stream,
                credential: None,
            };
            let tenant = t.clone();
            let (hc, e, http) = (&hc, &e, &http);
            async move { execute(hc, Some(e), http, tenant, &c).await }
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
        assert!(hc.embedded_olap());
        let fr = run(&t1, "frontier", FR).await;
        assert_eq!(fr, (200, json!({"frontier": 0})));
        assert_eq!(run(&t1, "sync", SY).await.0, 200);
        let cat = format!("t/{}/catalog.redb", t1.as_str());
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
        let EngineAnswer::Stream(response) = out else {
            panic!("expected an export")
        };
        let (status, _, mut chunks) = response.into_parts();
        let ok = matches!(chunks.recv().await, Some(rivetkit::ResponseChunk::Data { data, .. })
            if status == 200 && String::from_utf8_lossy(&data).contains("\"eu\""));
        let bad = call(&t2, &t1, "frontier", FR).await;
        assert!(ok && matches!(bad, EngineAnswer::Answer(401, _)));
        let _cleaned = std::fs::remove_dir_all(&root);
    }
}
