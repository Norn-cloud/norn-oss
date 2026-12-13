//! Source connections and uploads on the Durable Object host.
//!
//! The cell owns both: [`norn_api::sources`] pulls connected systems,
//! [`norn_api::uploads`] signs storage URLs and loads uploaded files. This
//! module routes their requests and plans the host's outbound fetches; the
//! Worker only performs a request the cell planned and hands the response
//! back (a continuation), so no data or credential decision is made in
//! JavaScript.
//!
//! `/v1/sources/{id}:sync` starts a scoped source sync.
//! Browsers PUT directly to a length-bound `SigV4` URL from
//! `/v1/uploads:begin`. With `NORN_S3_UPLOAD_WORKER_URL` configured,
//! `:complete` asks the worker to read and normalize the object, then
//! records the sealed completion. For long-running jobs, request
//! `{"prepare":true}` at `:complete` to receive `workerJob`. POST the job
//! object itself to the worker's `/v1/process` endpoint, then send its signed
//! response to the Cell's `:complete` as `{"workerReceipt": ...}`.
//! `/v1/datasets:load` lands the verified Parquet through the governed
//! analytics pipeline, and `:ingest-batch` captures bounded signed rows
//! through an admitted pinned mapping.
//!
//! Without a configured worker, small local uploads can use the inline
//! completion, define, load and ingest routes. Upload ids and reads stay
//! scoped to `uploads/<scope>/` and the operator's shared fixtures.

use std::collections::BTreeMap;

use norn_api::authz::Operation;
use norn_api::definition_routes::authorize;
use norn_api::host::DevHost;
use norn_api::refusal::Refusal;
use norn_api::scope::{CellScope, ScopeQuery};
use norn_api::sources::{ClaimError, HttpRequest, Sources, Step, Trigger};
use norn_api::uploads::{
    self, CsvProfile, LoadRequest, S3Config, Store, URL_SECONDS, UploadObject, readable, unseal,
    worker,
};
use norn_cell::engine::SqlEngine;
use serde_json::{Value, json};

use crate::principal::{PrincipalResolver, RequestScope};
use crate::server::{self, Request, Response};

mod held;
mod ingest;
use held::{Held, Upload};
pub use ingest::PinnedIngestRequest;

/// One routed request's answer, and what the host does next.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Routed {
    /// The reply, unless the host must fetch first.
    pub response: Response,
    /// A sync to run in the background.
    pub start_sync: Option<String>,
    /// Fetch this, then call [`Connect::resume`] with the token; its answer replaces `response`.
    pub then: Option<(String, HttpRequest)>,
}

impl Routed {
    fn reply(response: Response) -> Self {
        Self {
            response,
            start_sync: None,
            then: None,
        }
    }
}

/// A completed upload, as the cell recorded it: for loaders that read the
/// object themselves (the bulk loader), never its bytes.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UploadRecord {
    /// `s3://<bucket>/<key>`.
    pub uri: String,
    /// SHA-256 verified at `:complete`.
    pub sha256: String,
    /// Their size.
    pub size: u64,
    /// The declared content type.
    pub content_type: String,
    /// Profiled columns for tabular uploads.
    pub columns: Vec<uploads::Column>,
    /// The file's name, as uploaded.
    pub file_name: String,
}

fn upload_object<'a>(upload: &'a Upload, id: &'a str, actor: &'a str) -> UploadObject<'a> {
    UploadObject {
        id,
        store: upload.store,
        uri: &upload.uri,
        content_type: &upload.content_type,
        file_name: &upload.file_name,
        owner: actor,
        prior_columns: &upload.columns,
    }
}

enum Waiting {
    Complete {
        upload: String,
        actor: String,
        expected: Option<String>,
    },
    Worker {
        job: Box<worker::Job>,
        actor: String,
    },
    Load {
        upload: String,
        request: LoadRequest,
        actor: String,
        started_ms: u64,
        /// `false` for `:define`: install the definitions, write no rows.
        rows: bool,
    },
    Ingest {
        upload: String,
        request: PinnedIngestRequest,
        actor: String,
        started_ms: u64,
    },
}

/// The cell's connections, uploads and in-flight continuations.
pub struct Connect {
    sources: Sources,
    uploads_store: Option<S3Config>,
    documents_store: Option<S3Config>,
    worker_url: Option<String>,
    uploads: Held,
    waiting: BTreeMap<String, Waiting>,
    issued: u64,
}

fn json_response(status: u16, body: &Value) -> Response {
    Response {
        status,
        body: body.to_string(),
    }
}

fn refused(status: u16, code: &str, message: &str) -> Response {
    let refusal = Refusal::new(
        http::StatusCode::from_u16(status).unwrap_or(http::StatusCode::BAD_REQUEST),
        code,
        message,
        message,
    );
    crate::incident::respond(refusal)
}

enum Route<'a> {
    Sync(&'a str),
    Begin,
    Complete(&'a str),
    Define(&'a str),
    Load(&'a str),
    Ingest(&'a str),
    IngestBatch(&'a str),
    Read,
    Observations,
}

/// Whether this path belongs to [`Connect::route`] (TENANT-ISOLATION-1).
pub(crate) fn serves(path: &str) -> bool {
    route_of(path).is_some()
}

fn route_of(path: &str) -> Option<Route<'_>> {
    if path == "/v1/uploads:begin" {
        return Some(Route::Begin);
    }
    if path == "/v1/uploads:read" {
        return Some(Route::Read);
    }
    if path == "/v1/observations:load" {
        return Some(Route::Observations);
    }
    if let Some(rest) = path.strip_prefix("/v1/sources/") {
        let id = rest.strip_suffix(":sync")?;
        return (!id.is_empty() && !id.contains('/')).then_some(Route::Sync(id));
    }
    let rest = path.strip_prefix("/v1/uploads/")?;
    let (id, verb) = rest.split_once(':')?;
    if id.is_empty() || id.contains('/') {
        return None;
    }
    match verb {
        "complete" => Some(Route::Complete(id)),
        "define" => Some(Route::Define(id)),
        "load" => Some(Route::Load(id)),
        "ingest" => Some(Route::Ingest(id)),
        "ingest-batch" => Some(Route::IngestBatch(id)),
        _ => None,
    }
}

/// OLAP-01: names in the connection secret namespace that deployment-wide
/// secrets used to have, or might be given: the object store's keys (now
/// `NORN_S3_*`), the analytics signing key (now `NORN_OLAP_SIGNING_KEY`) and
/// the retired analytics token. A connector names its secret freely and the
/// pull host sends it to a source endpoint, so a deployment secret in this
/// namespace would be a tenant's to read.
const RESERVED_SECRETS: &[&str] = &[
    "NORN_SECRET_S3_",
    "NORN_SECRET_OLAP_",
    "NORN_SECRET_DUCKDB_",
    "NORN_SECRET_UPLOAD_WORKER_",
];

/// OLAP-01: the secrets a connector's auth may resolve (`secretRef`, through
/// [`norn_api::sources::secret_env`]): the `NORN_SECRET_*` variables, which
/// hold connection secrets only. Storage keys and the analytics signing key
/// live outside that namespace and are never in this map, whatever name a
/// connector asks for.
///
/// # Errors
/// A variable under a reserved deployment-secret name: the deployment still
/// uses an old name, and the cell refuses rather than expose it.
fn connection_secrets(vars: &BTreeMap<String, String>) -> Result<BTreeMap<String, String>, String> {
    if let Some(name) = vars.keys().find(|name| {
        RESERVED_SECRETS
            .iter()
            .any(|prefix| name.starts_with(prefix))
    }) {
        return Err(format!(
            "{name} is a deployment secret in the connection secret namespace, where a \
             connector could read it; use NORN_S3_* for storage keys and \
             NORN_OLAP_SIGNING_KEY for the analytics signing key"
        ));
    }
    Ok(vars
        .iter()
        .filter(|(name, _)| name.starts_with("NORN_SECRET_"))
        .map(|(name, value)| (name.clone(), value.clone()))
        .collect())
}

fn scope_of(query: &str) -> ScopeQuery {
    let mut scope = ScopeQuery {
        org_id: None,
        environment_id: None,
    };
    for (key, value) in form_urlencoded::parse(query.as_bytes()) {
        match key.as_ref() {
            "orgId" => scope.org_id = Some(value.into_owned()),
            "environmentId" => scope.environment_id = Some(value.into_owned()),
            _ => {}
        }
    }
    scope
}

impl Connect {
    /// The connections in `config` (`NORN_SOURCES`) that `scope` owns
    /// (SOURCE-SCOPE-1) and the server variables `vars` (a JSON object of the
    /// `NORN_SECRET_*`, `NORN_S3_*` and `NORN_SOURCE_ALLOWED_HOSTS` values).
    ///
    /// # Errors
    /// Malformed configuration, or a deployment secret under a connection
    /// secret's name (`NORN_SECRET_S3_*`, `NORN_SECRET_OLAP_*`, `NORN_SECRET_DUCKDB_*`).
    pub fn new(scope: &CellScope, config: &str, vars: &str) -> Result<Self, String> {
        let vars: BTreeMap<String, String> =
            serde_json::from_str(vars).map_err(|e| format!("server variables: {e}"))?;
        let secrets = connection_secrets(&vars)?;
        let allowed = vars.get(norn_api::sources::ALLOWED_HOSTS_VAR);
        let allowed = allowed.map_or("", String::as_str);
        Ok(Self {
            sources: Sources::with_allowed_hosts(scope, config, &secrets, allowed)?,
            uploads_store: S3Config::from_vars(&vars, Store::Uploads),
            documents_store: S3Config::from_vars(&vars, Store::Documents),
            worker_url: worker::endpoint(vars.get("NORN_S3_UPLOAD_WORKER_URL"))?,
            uploads: Held::default(),
            waiting: BTreeMap::new(),
            issued: 0,
        })
    }

    /// Scoped `(connection_id, mapping_id, connector_id)` bindings from `NORN_SOURCES` (`STEP-PIN-1`).
    #[must_use]
    pub fn configured_bindings(
        &self,
    ) -> std::collections::BTreeSet<norn_cell::flow_run::ConnectionBindingPin> {
        self.sources.configured_bindings()
    }

    /// Resolve a scope-readable upload from the cache or its sealed id.
    fn resolve(&self, id: &str, scope_key: &str) -> Option<Upload> {
        let upload = if let Some(upload) = self.uploads.get(id) {
            upload.clone()
        } else {
            let (store, key) = unseal(id, |store| self.store(store))?;
            let name = key.rsplit('/').next().unwrap_or_default();
            let file_name = match name.split_once('-') {
                Some((nonce, rest))
                    if key.starts_with("uploads/")
                        && nonce.len() == 20
                        && nonce.chars().all(|c| c.is_ascii_hexdigit()) =>
                {
                    rest
                }
                _ => name,
            };
            let s3 = self.store(store)?;
            let (file_name, content_type) = uploads::upload_metadata(id, s3)
                .unwrap_or_else(|| (file_name.to_owned(), String::new()));
            Upload {
                store,
                file_name,
                content_type,
                uri: s3.uri(&key),
                key,
                completed: None,
                columns: Vec::new(),
            }
        };
        readable(&upload.key, scope_key).then_some(upload)
    }

    /// Whether this host issued `id` for exactly `uri` and the Cell may read it
    /// (UPLOAD-ID-1).
    #[must_use]
    pub fn issued_upload(&self, id: &str, scope_key: &str, uri: &str) -> bool {
        self.resolve(id, scope_key)
            .is_some_and(|upload| upload.uri == uri)
    }

    /// Resolve the upload and recover any completion kept before a restart.
    fn resolve_kept<E: SqlEngine>(
        &self,
        host: &DevHost<E>,
        id: &str,
    ) -> Result<Option<Upload>, String> {
        let Some(mut upload) = self.resolve(id, &host.scope().key()) else {
            return Ok(None);
        };
        if upload.completed.is_none()
            && let Some(kept) = norn_api::sources::kept_upload(host, id)?
            && kept.uri == upload.uri
        {
            upload.completed = Some((kept.sha256, kept.size, kept.csv));
            upload.columns = kept.columns;
            upload.content_type = kept.content_type;
            upload.file_name = kept.file_name;
        }
        Ok(Some(upload))
    }

    #[must_use]
    pub fn upload_record(&self, id: &str) -> Option<UploadRecord> {
        let upload = self.uploads.get(id)?;
        let (sha256, size, _) = upload.completed.clone()?;
        Some(UploadRecord {
            uri: upload.uri.clone(),
            sha256,
            size,
            content_type: upload.content_type.clone(),
            columns: upload.columns.clone(),
            file_name: upload.file_name.clone(),
        })
    }

    /// A signed `GET` of the object at `uri` valid for `seconds`, when `uri`
    /// names a configured bucket; for loaders the cell itself directs.
    #[must_use]
    pub fn signed_get(&self, uri: &str, seconds: u32, now_ms: u64) -> Option<String> {
        [Store::Uploads, Store::Documents]
            .into_iter()
            .filter_map(|store| self.store(store))
            .find_map(|s3| {
                let key = uri.strip_prefix(&format!("s3://{}/", s3.bucket))?;
                (!key.is_empty() && !key.contains(".."))
                    .then(|| s3.presign("GET", key, now_ms, seconds))
            })
    }

    /// MANIFEST-LAND-1: a signed `PUT` of the uploads-bucket object `key` the
    /// cell lands a dataset file at, valid for `seconds`, and its URI.
    #[must_use]
    pub fn signed_put(&self, key: &str, seconds: u32, now_ms: u64) -> Option<(String, String)> {
        let s3 = self.store(Store::Uploads)?;
        (!key.is_empty() && !key.contains(".."))
            .then(|| (s3.presign("PUT", key, now_ms, seconds), s3.uri(key)))
    }

    /// SYNC-ONE-1: the next connection due on its schedule, claimed.
    pub fn due(&mut self, now_ms: u64) -> Option<String> {
        self.sources.due(now_ms)
    }

    /// TIMER-ALARM-1: read the schedule back from the cell's durable sync
    /// records once per host instance (see [`norn_api::sources::Sources::restore_schedule`]).
    ///
    /// # Errors
    /// The cell could not be read.
    pub fn restore_schedule<E: SqlEngine>(&mut self, host: &DevHost<E>) -> Result<(), String> {
        self.sources.restore_schedule(host)
    }

    /// TIMER-ALARM-1: when the next scheduled sync falls due, at or after `now_ms`.
    #[must_use]
    pub fn next_sync_due(&self, now_ms: u64) -> Option<u64> {
        self.sources.next_due(now_ms)
    }

    /// Advance a running sync with (status, `Link` header, body); the JSON the host reads: `{"request": …}` or `{"done": …}`.
    /// `rows`: the most rows this and later steps map (SYNC-YIELD-2); the
    /// answer says how many this step mapped (`mapped`), for the host's pacing.
    pub fn step<E: SqlEngine>(
        &mut self,
        host: Option<&DevHost<E>>,
        id: &str,
        response: Option<(u16, Option<&str>, &[u8])>,
        (now_ms, rows): (u64, Option<usize>),
    ) -> String {
        let Some(host) = host else {
            return json!({"done": {"outcome": "failed", "error": ["source.no_cell", "the scope has no cell"]}}).to_string();
        };
        if let Some(rows) = rows {
            self.sources.pace(id, rows);
        }
        let step = self.sources.step_linked(host, id, response, now_ms);
        let mapped = self.sources.mapped(id);
        match step {
            Step::Request(request) => json!({"request": request, "mapped": mapped}).to_string(),
            Step::Continue => json!({"continue": true, "mapped": mapped}).to_string(),
            Step::Done(summary) => json!({"done": summary, "mapped": mapped}).to_string(),
        }
    }

    /// The configured storage of `store`.
    fn store(&self, store: Store) -> Option<&S3Config> {
        match store {
            Store::Uploads => self.uploads_store.as_ref(),
            Store::Documents => self.documents_store.as_ref(),
        }
    }

    fn token(&mut self, now_ms: u64) -> String {
        self.issued = self.issued.saturating_add(1);
        uploads::sha256_hex(format!("{now_ms}/{}", self.issued).as_bytes())
            .chars()
            .take(20)
            .collect()
    }

    /// Route `request` if it is one of this module's; `None` otherwise.
    pub fn route<E: SqlEngine>(
        &mut self,
        host: Option<&DevHost<E>>,
        principals: &dyn PrincipalResolver,
        request: &Request<'_>,
        now_ms: u64,
    ) -> Option<Routed> {
        let route = route_of(request.path)?;
        let _scope = RequestScope::new(principals);
        let actor = principals.resolve(request.authorization, request.now);
        let target = match &route {
            Route::Sync(id) => (*id).to_owned(),
            Route::Begin
            | Route::Complete(_)
            | Route::Define(_)
            | Route::Load(_)
            | Route::Ingest(_)
            | Route::IngestBatch(_)
            | Route::Read => "upload".to_owned(),
            Route::Observations => "observations".to_owned(),
        };
        let allowed = host.filter(|host| {
            request.method == "POST"
                && authorize(
                    *host,
                    &scope_of(request.query),
                    actor.as_deref(),
                    Operation::SyncSource(target.clone()),
                )
                .is_ok()
        });
        let (Some(host), Some(actor)) = (allowed, actor) else {
            return Some(Routed::reply(server::outside::<E>(request)));
        };
        Some(match route {
            Route::Sync(id) => {
                let claimed = self
                    .sources
                    .claim_on(host, id, Trigger::Manual, &actor, now_ms);
                match claimed {
                    Ok(Ok(run)) => Routed {
                        response: json_response(202, &json!({"run": run})),
                        start_sync: Some(id.to_owned()),
                        then: None,
                    },
                    Ok(Err(ClaimError::Running)) => Routed::reply(refused(
                        409,
                        "source.sync_running",
                        "a sync of this connection is running",
                    )),
                    Ok(Err(ClaimError::Busy(other))) => Routed::reply(refused(
                        409,
                        "source.cell_busy",
                        &format!("{other} is syncing; one sync runs per cell at a time"),
                    )),
                    Ok(Err(ClaimError::Unknown)) => {
                        Routed::reply(refused(404, "source.unknown", "no such connection"))
                    }
                    Err(message) => Routed::reply(refused(503, "source.ingest", &message)),
                }
            }
            Route::Begin => Routed::reply(self.begin(&host.scope().key(), request.body, now_ms)),
            Route::Complete(id) => self.start_completion(host, (id, &actor), request.body, now_ms),
            Route::IngestBatch(id) => {
                Routed::reply(self.ingest_batch(host, id, &actor, request.body, now_ms))
            }
            Route::Define(_) | Route::Load(_) if self.worker_url.is_some() => {
                Routed::reply(refused(
                    422,
                    "upload.worker_required",
                    "use /v1/datasets:load or submit signed rows to :ingest-batch",
                ))
            }
            Route::Define(id) | Route::Load(id) => self.start_inline_load(
                (id, &host.scope().key()),
                request.body,
                &actor,
                now_ms,
                matches!(route, Route::Load(_)),
            ),
            Route::Ingest(id) => self.start_ingest(host, id, request.body, actor, now_ms),
            Route::Read => Routed::reply(self.read(&host.scope().key(), request.body, now_ms)),
            Route::Observations => Routed::reply(ingest::load_observations(
                host,
                request.body,
                &ingest::HOSTED_LOAD,
            )),
        })
    }

    fn start_ingest<E: SqlEngine>(
        &mut self,
        host: &DevHost<E>,
        id: &str,
        body: &str,
        actor: String,
        now_ms: u64,
    ) -> Routed {
        let plan = || {
            if self.worker_url.is_some() {
                let (_, size, _) = self
                    .resolve_kept(host, id)
                    .map_err(Refusal::host)?
                    .and_then(|upload| upload.completed)
                    .ok_or_else(|| Refusal::invalid("complete the upload before ingest"))?;
                uploads::check_upload_size(size)?;
            }
            serde_json::from_str::<PinnedIngestRequest>(body).map_err(|error| {
                Refusal::new(
                    http::StatusCode::BAD_REQUEST,
                    "upload.invalid_request",
                    error.to_string(),
                    "submit a pinned mapping request",
                )
            })
        };
        match plan() {
            Ok(request) => self.fetch_object((id, &host.scope().key()), now_ms, |upload| {
                Waiting::Ingest {
                    upload,
                    request,
                    actor,
                    started_ms: now_ms,
                }
            }),
            Err(error) => Routed::reply(crate::incident::respond(error)),
        }
    }

    fn begin(&mut self, scope_key: &str, body: &str, now_ms: u64) -> Response {
        let nonce = self.token(now_ms);
        let begun = match uploads::begin_upload(
            scope_key,
            body,
            &nonce,
            now_ms,
            self.worker_url.is_none(),
            |store| self.store(store),
        ) {
            Ok(begun) => begun,
            Err(error) => return crate::incident::respond(error),
        };
        self.uploads.insert(
            begun.id,
            Upload {
                store: begun.store,
                key: begun.key,
                file_name: begun.file_name,
                content_type: begun.content_type,
                columns: Vec::new(),
                uri: begun.uri,
                completed: None,
            },
        );
        json_response(200, &begun.response)
    }

    fn start_completion<E: SqlEngine>(
        &mut self,
        host: &DevHost<E>,
        (id, actor): (&str, &str),
        body: &str,
        now_ms: u64,
    ) -> Routed {
        let scope = host.scope().key();
        let reply = |error| Routed::reply(crate::incident::respond(error));
        let input = match worker::CompletionRequest::parse(body) {
            Ok(input) => input,
            Err(error) => return reply(error),
        };
        let Some(url) = self.worker_url.clone() else {
            if input.prepare || input.worker_receipt.is_some() {
                return reply(Refusal::invalid("upload worker is unconfigured"));
            }
            return self.fetch_object((id, &scope), now_ms, |upload| Waiting::Complete {
                upload,
                actor: actor.to_owned(),
                expected: input.expected_sha256,
            });
        };
        let Some((upload, s3)) = self.resolve(id, &scope).and_then(|u| {
            let s3 = self.store(u.store)?;
            Some((u, s3))
        }) else {
            return Routed::reply(refused(404, "upload.not_found", "no such upload"));
        };
        let object = upload_object(&upload, id, actor);
        let (job, request) = match input.plan(s3, &scope, object, url, now_ms) {
            Ok(worker::CompletionAction::Prepared(signed)) => {
                return Routed::reply(json_response(202, &json!({"workerJob": signed})));
            }
            Ok(worker::CompletionAction::Complete(job, signed)) => {
                return Routed::reply(self.complete_worker(host, &job, actor, &signed, now_ms));
            }
            Ok(worker::CompletionAction::Forward(job, request)) => (job, request),
            Err(error) => return reply(error),
        };
        let token = self.token(now_ms);
        self.waiting.insert(
            token.clone(),
            Waiting::Worker {
                job,
                actor: actor.to_owned(),
            },
        );
        Routed {
            response: json_response(202, &json!({"uploadId": id})),
            start_sync: None,
            then: Some((token, request)),
        }
    }

    fn ingest_batch<E: SqlEngine>(
        &self,
        host: &DevHost<E>,
        id: &str,
        actor: &str,
        body: &str,
        now_ms: u64,
    ) -> Response {
        let reply = || -> Result<Value, Refusal> {
            let upload = self
                .resolve(id, &host.scope().key())
                .ok_or_else(worker::invalid_receipt)?;
            let s3 = self
                .store(upload.store)
                .ok_or_else(worker::invalid_receipt)?;
            let auth = uploads::WorkerIngestContext {
                upload_id: id,
                uri: &upload.uri,
                actor,
                now_ms,
                budget: ingest::HOSTED_LOAD.budget,
            };
            uploads::ingest_worker_batch(host, s3, &auth, body).map(|receipt| receipt.to_json())
        };
        match reply() {
            Ok(body) => json_response(200, &body),
            Err(error) => crate::incident::respond(error),
        }
    }

    fn start_inline_load(
        &mut self,
        identity: (&str, &str),
        body: &str,
        actor: &str,
        now_ms: u64,
        rows: bool,
    ) -> Routed {
        match serde_json::from_str::<LoadRequest>(body) {
            Ok(request) => self.fetch_object(identity, now_ms, |upload| Waiting::Load {
                upload,
                request,
                actor: actor.to_owned(),
                started_ms: now_ms,
                rows,
            }),
            Err(error) => Routed::reply(refused(400, "upload.invalid_request", &error.to_string())),
        }
    }

    fn fetch_object(
        &mut self,
        (id, scope_key): (&str, &str),
        now_ms: u64,
        waiting: impl FnOnce(String) -> Waiting,
    ) -> Routed {
        let Some((s3, upload)) = self
            .resolve(id, scope_key)
            .and_then(|u| Some((self.store(u.store)?.clone(), u)))
        else {
            return Routed::reply(refused(404, "upload.not_found", "no such upload"));
        };
        let url = s3.presign("GET", &upload.key, now_ms, URL_SECONDS);
        let token = self.token(now_ms);
        self.waiting.insert(token.clone(), waiting(id.to_owned()));
        Routed {
            response: refused(500, "host.error", "the host did not complete the read"),
            start_sync: None,
            then: Some((
                token,
                HttpRequest {
                    method: "GET",
                    url,
                    headers: Vec::new(),
                    body: None,
                },
            )),
        }
    }

    /// Sign a scope-owned upload or a shared fixture for reading.
    fn read(&self, scope_key: &str, body: &str, now_ms: u64) -> Response {
        let not_found = || refused(404, "upload.not_found", "no such upload");
        let request: Value = serde_json::from_str(body).unwrap_or_default();
        let found = if let Some(id) = request.get("uploadId").and_then(Value::as_str) {
            self.resolve(id, scope_key)
                .and_then(|u| Some((self.store(u.store)?, u.key)))
        } else {
            let uri = request
                .get("uri")
                .and_then(Value::as_str)
                .unwrap_or_default();
            [Store::Uploads, Store::Documents]
                .into_iter()
                .filter_map(|store| self.store(store))
                .find_map(|s3| {
                    let key = uri.strip_prefix(&format!("s3://{}/", s3.bucket))?;
                    readable(key, scope_key).then(|| (s3, key.to_owned()))
                })
        };
        let Some((s3, key)) = found else {
            return not_found();
        };
        json_response(
            200,
            &json!({
                "getUrl": s3.presign("GET", &key, now_ms, 300),
                "expiresAt": norn_api::sources::rfc3339(now_ms.saturating_add(300_000)),
            }),
        )
    }

    /// Resume the host's planned fetch.
    pub fn resume<E: SqlEngine>(
        &mut self,
        host: Option<&DevHost<E>>,
        token: &str,
        status: u16,
        body: &[u8],
        now_ms: u64,
    ) -> Response {
        let (Some(waiting), Some(host)) = (self.waiting.remove(token), host) else {
            return refused(404, "upload.not_found", "no such continuation");
        };
        if let Waiting::Worker { job, actor } = waiting {
            if status != 200 {
                return refused(
                    502,
                    "upload.worker_failed",
                    "the upload worker did not complete the upload",
                );
            }
            return match worker::parse_message(body) {
                Ok(signed) => self.complete_worker(host, &job, &actor, &signed, now_ms),
                Err(error) => crate::incident::respond(error),
            };
        }
        if status != 200 {
            return refused(
                502,
                "upload.read_failed",
                &format!("the storage answered HTTP {status}"),
            );
        }
        if let Err(refusal) =
            uploads::check_upload_size(u64::try_from(body.len()).unwrap_or(u64::MAX))
        {
            return crate::incident::respond(refusal);
        }
        match waiting {
            Waiting::Complete {
                upload,
                actor,
                expected,
            } => self.complete(host, (&upload, &actor), body, expected.as_deref(), now_ms),
            Waiting::Worker { .. } => refused(500, "host.error", "invalid worker continuation"),
            Waiting::Load {
                upload,
                request,
                actor,
                started_ms,
                rows,
            } => self.load(
                host,
                (&upload, rows),
                &request,
                &actor,
                body,
                &uploads::sha256_hex(body),
                (started_ms, now_ms),
            ),
            Waiting::Ingest {
                upload,
                request,
                actor,
                started_ms,
            } => match self.resolve_kept(host, &upload) {
                Ok(Some(resolved)) => ingest::ingest_verified(
                    host,
                    &upload,
                    &resolved,
                    &request,
                    &actor,
                    body,
                    &uploads::sha256_hex(body),
                    (started_ms, now_ms),
                ),
                Ok(None) => refused(404, "upload.not_found", "no such upload"),
                Err(reason) => refused(500, "host.error", &reason),
            },
        }
    }

    fn complete_worker<E: SqlEngine>(
        &mut self,
        host: &DevHost<E>,
        job: &worker::Job,
        actor: &str,
        signed: &worker::Sealed,
        now_ms: u64,
    ) -> Response {
        let result = (|| {
            let mut upload = self
                .resolve(&job.upload_id, &job.scope)
                .ok_or_else(worker::invalid_receipt)?;
            let s3 = self
                .store(upload.store)
                .ok_or_else(worker::invalid_receipt)?;
            let object = upload_object(&upload, &job.upload_id, actor);
            let receipt = uploads::complete_worker_upload(host, object, s3, job, signed, now_ms)?;
            upload.completed = Some((
                receipt.sha256.clone(),
                receipt.size,
                job.format == Some(worker::Format::Csv),
            ));
            upload.columns.clone_from(&receipt.columns);
            self.uploads.insert(job.upload_id.clone(), upload);
            Ok::<_, Refusal>(receipt.document(signed))
        })();
        match result {
            Ok(body) => json_response(200, &body),
            Err(error) => crate::incident::respond(error),
        }
    }

    /// UPLOAD-RECORD-1: what the cell read back is kept in the cell before
    /// `:complete` answers, so the upload loads after the host restarts.
    fn complete<E: SqlEngine>(
        &mut self,
        host: &DevHost<E>,
        (id, actor): (&str, &str),
        body: &[u8],
        expected: Option<&str>,
        now_ms: u64,
    ) -> Response {
        let Some(mut upload) = self.resolve(id, &host.scope().key()) else {
            return refused(404, "upload.not_found", "no such upload");
        };
        let object = upload_object(&upload, id, actor);
        let (kept, table) = match uploads::complete_upload(host, object, body, expected, now_ms) {
            Ok(completion) => completion,
            Err(refusal) => return crate::incident::respond(refusal),
        };
        upload.completed = Some((kept.sha256.clone(), kept.size, kept.csv));
        upload.columns = kept.columns;
        self.uploads.insert(id.to_owned(), upload.clone());
        let mut document = serde_json::Map::new();
        document.insert("uploadId".into(), json!(id));
        document.insert("uri".into(), json!(upload.uri));
        document.insert("sha256".into(), json!(kept.sha256));
        document.insert("size".into(), json!(kept.size));
        match table {
            Ok(CsvProfile { columns, rows }) => {
                document.insert("rows".into(), json!(rows));
                document.insert("columns".into(), json!(columns));
            }
            Err(reason) => {
                document.insert("csvError".into(), json!(reason));
            }
        }
        json_response(200, &Value::Object(document))
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "one continuation's whole context"
    )]
    fn load<E: SqlEngine>(
        &mut self,
        host: &DevHost<E>,
        (id, rows): (&str, bool),
        request: &LoadRequest,
        actor: &str,
        body: &[u8],
        sha256: &str,
        (started_ms, now_ms): (u64, u64),
    ) -> Response {
        let upload = match self.resolve_kept(host, id) {
            Ok(Some(upload)) => upload,
            Ok(None) => return refused(404, "upload.not_found", "no such upload"),
            Err(reason) => return refused(500, "host.error", &reason),
        };
        match &upload.completed {
            Some((recorded, _, true))
                if recorded == sha256
                    && request
                        .sha256
                        .as_ref()
                        .is_none_or(|expected| expected == recorded) => {}
            Some((_, _, true)) => {
                return refused(
                    409,
                    "upload.changed",
                    "the object changed since it was completed",
                );
            }
            Some((_, _, false)) => return refused(422, "upload.not_csv", "only CSV uploads load"),
            None => return refused(409, "upload.not_completed", "complete the upload first"),
        }
        let context = uploads::InlineLoad {
            uri: &upload.uri,
            sha256,
            file_name: &upload.file_name,
            actor,
            started_ms,
            now_ms,
        };
        match uploads::load_inline(host, &context, request, body, rows) {
            Ok(document) => json_response(200, &document),
            Err(error) => crate::incident::respond(error),
        }
    }
}

/// `POST /v1/observations:load` on a host with no source connections (the
/// dev host): decided by the cell's policy as `Operation::SyncSource` first,
/// exactly as [`Connect::route`] decides it (CONNECT-AUTH-1), then loaded as
/// on a hosted cell. `None` for any other path.
pub fn observations<E: SqlEngine>(
    host: &DevHost<E>,
    principals: &dyn PrincipalResolver,
    request: &Request<'_>,
) -> Option<Response> {
    if !matches!(route_of(request.path), Some(Route::Observations)) {
        return None;
    }
    let _scope = RequestScope::new(principals);
    let actor = principals.resolve(request.authorization, request.now);
    let allowed = request.method == "POST"
        && authorize(
            host,
            &scope_of(request.query),
            actor.as_deref(),
            Operation::SyncSource("observations".to_owned()),
        )
        .is_ok();
    Some(if allowed {
        ingest::load_observations(host, request.body, &ingest::DEV_LOAD)
    } else {
        server::outside::<E>(request)
    })
}

#[cfg(test)]
#[allow(clippy::expect_used, reason = "route parsing scenarios")]
mod tests {
    use super::*;
    use crate::seed::demo_scope;
    use norn_api::uploads::upload_id;

    fn connect(secret: &str) -> Connect {
        let vars = json!({
            "NORN_S3_ENDPOINT": "https://storage.example.test",
            "NORN_S3_BUCKET": "uploads-bucket",
            "NORN_S3_DOCUMENTS_BUCKET": "documents-bucket",
            "NORN_S3_ACCESS_KEY_ID": "key-id",
            "NORN_S3_SECRET_ACCESS_KEY": secret,
            "NORN_S3_DOCUMENTS_ACCESS_KEY_ID": "documents-key-id",
            "NORN_S3_DOCUMENTS_SECRET_ACCESS_KEY": secret,
        });
        Connect::new(&demo_scope(), "[]", &vars.to_string())
            .unwrap_or_else(|error| unreachable!("the configuration is well formed: {error}"))
    }

    #[test]
    fn deployment_secrets_never_reach_connector_auth() {
        crate::property::assert_hegel(4, |case| {
            let sample: &str = &format!(
                "sample-{}",
                case.draw(norn_testkit::hegel::generators::integers::<u64>())
            );
            let vars = serde_json::from_value::<BTreeMap<String, String>>(json!({
                "NORN_S3_SECRET_ACCESS_KEY": "s3-secret",
                "NORN_S3_DOCUMENTS_SECRET_ACCESS_KEY": "documents-secret",
                "NORN_S3_UPLOAD_WORKER_URL": "https://worker.example",
                "NORN_OLAP_SIGNING_KEY": "olap-key",
                "NORN_SECRET_ERP_TOKEN": sample,
            }))
            .expect("server variables");
            let secrets = connection_secrets(&vars).expect("configured");
            assert_eq!(secrets.values().collect::<Vec<_>>(), [sample]);
            for old in [
                "NORN_SECRET_S3_SECRET_ACCESS_KEY",
                "NORN_SECRET_S3_DOCUMENTS_ACCESS_KEY_ID",
                "NORN_SECRET_OLAP_SIGNING_KEY",
                "NORN_SECRET_DUCKDB_TOKEN",
                "NORN_SECRET_UPLOAD_WORKER_KEY",
            ] {
                let mut stale = vars.clone();
                stale.insert(old.to_owned(), "x".to_owned());
                let vars = serde_json::to_string(&stale).expect("server variables");
                assert!(
                    Connect::new(&demo_scope(), "[]", &vars).is_err_and(|e| e.contains(old)),
                    "{old}"
                );
            }
        });
    }

    #[test]
    fn a_sealed_upload_id_survives_a_restart_and_stays_in_its_scope() {
        crate::property::assert_hegel(4, |case| {
            let sample: &str = &format!(
                "sample-{}",
                case.draw(norn_testkit::hegel::generators::integers::<u64>())
            );
            let cell = connect(sample);
            let s3 = cell.store(Store::Uploads).expect("uploads store");
            let key = "uploads/org_a/prod/0123456789abcdef0123-orders.csv";
            let id = upload_id(Store::Uploads, key, s3);
            let upload = cell.resolve(&id, "org_a/prod").expect("resolves");
            assert_eq!(upload.key, key);
            assert_eq!(upload.file_name, "orders.csv");
            assert_eq!(upload.uri, s3.uri(key));
            assert!(upload.completed.is_none());
            assert!(cell.issued_upload(&id, "org_a/prod", &upload.uri));
            let other_key = "uploads/org_b/prod/x.csv";
            let other = upload_id(Store::Uploads, other_key, s3);
            let (head, seal) = id.split_once('.').expect("sealed");
            let (_, other_seal) = other.split_once('.').expect("sealed");
            let wrong_seal = if seal.starts_with('0') { '1' } else { '0' };
            let tampered = format!("{head}.{wrong_seal}{}", seal.get(1..).expect("seal suffix"));
            let documents = format!("d{}", head.strip_prefix('u').expect("uploads"));
            let swapped = format!("{head}.{other_seal}");
            let wrong_store = format!("{documents}.{seal}");
            let corrupt = [tampered.as_str(), swapped.as_str(), wrong_store.as_str()];
            let malformed = ["", ".", "u.", "uzz.00", "x00.00", "u0.00", "u-forged"];
            for bad in corrupt.into_iter().chain(malformed) {
                assert!(cell.resolve(bad, "org_a/prod").is_none(), "{bad}");
            }
            for scope in ["org_a/pro", "org_b/prod"] {
                assert!(cell.resolve(&id, scope).is_none());
            }
            assert!(connect("secret-two").resolve(&id, "org_a/prod").is_none());
            assert!(!cell.issued_upload(&id, "org_a/prod", &s3.uri(other_key)));
            assert!(!cell.issued_upload(&other, "org_a/prod", &upload.uri));
        });
    }

    /// PUT and GET URLs stay inside the tenant's prefix, except that a
    /// tenant may read the host's shared fixtures.
    #[test]
    fn a_tenant_never_signs_another_scopes_key_or_writes_a_fixture() {
        crate::property::assert_hegel(4, |case| {
            let sample: &str = &format!(
                "sample-{}",
                case.draw(norn_testkit::hegel::generators::integers::<u64>())
            );
            let mut cell = connect(sample);
            let body = |prefix: Option<&str>| {
                json!({"fileName": "rows.csv", "contentType": "text/csv", "size": 3, "prefix": prefix})
                .to_string()
            };
            let begun = |cell: &mut Connect, scope: &str, prefix: Option<&str>| {
                let response = cell.begin(scope, &body(prefix), 1_000);
                assert_eq!(response.status, 200, "{}", response.body);
                serde_json::from_str::<Value>(&response.body).expect("a JSON answer")
            };
            for prefix in [None, Some("synthetic/scans"), Some("synthetic/")] {
                let upload = begun(&mut cell, "org_a/prod", prefix);
                let uri = upload["uri"].as_str().expect("a uri");
                let put = upload["putUrl"].as_str().expect("a put url");
                assert!(
                    uri.starts_with("s3://uploads-bucket/uploads/org_a/prod/"),
                    "{uri}"
                );
                assert!(put.contains("/uploads/org_a/prod/"), "{put}");
            }
            for prefix in [
                "uploads/org_b/prod",
                "../uploads/org_b/prod",
                "synthetic//x",
                "fixtures/scans",
                "synthetic/../fixtures/scans",
            ] {
                let response = cell.begin("org_a/prod", &body(Some(prefix)), 1_000);
                assert_eq!(response.status, 400, "{prefix}");
            }
            let other = begun(&mut cell, "org_b/prod", Some("synthetic/scans"));
            let b_id = other["uploadId"].as_str().expect("an id");
            let b_uri = other["uri"].as_str().expect("a uri");
            for request in [json!({"uploadId": b_id}), json!({"uri": b_uri})] {
                let body = request.to_string();
                assert_eq!(cell.read("org_a/prod", &body, 1_000).status, 404, "{body}");
                assert_eq!(cell.read("org_b/prod", &body, 1_000).status, 200, "{body}");
            }
            assert!(cell.resolve(b_id, "org_a/prod").is_none());
            let fixture = r#"{"uri":"s3://uploads-bucket/fixtures/scans/rows.csv"}"#;
            assert_eq!(cell.read("org_a/prod", fixture, 1_000).status, 200);
            assert!(b_uri.starts_with("s3://uploads-bucket/uploads/org_b/prod/"));
        });
    }
}
