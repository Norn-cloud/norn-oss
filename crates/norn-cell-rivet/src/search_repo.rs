//! Hibernatable Rivet Actor serving governed hybrid search (`norn-search`) and
//! content-addressed workspace/tool projections (`RepoStore`) on actor-local
//! SQLite (`RivetKit` `SqliteDb`).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use anyhow::{Context as _, Result};
use norn_search::repo_store::{Commit, ObjectId, RepoStore, TreeEntry};
use norn_search::segment::SearchSegment;
use norn_search::spfresh::SpFreshConfig;
use norn_search::{AllowedSet, SearchDoc, SearchError};
use rivetkit::action::Raw;
use rivetkit::{
    Actor, ActorHttpResponse, BindParam, ColumnValue, Ctx, Request, Response, SqliteDb,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::sync::Mutex;

use crate::actor::{json_response, now_ms, refusal};

/// Actor registry name for the governed search and repository actor.
pub const SEARCH_REPO_ACTOR: &str = "search_repo";

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS _norn_host_search_segment (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    segment BLOB NOT NULL,
    updated_at_ms INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS _norn_host_repo_objects (
    oid TEXT PRIMARY KEY,
    payload BLOB NOT NULL
);
CREATE TABLE IF NOT EXISTS _norn_host_repo_refs (
    ref_name TEXT PRIMARY KEY,
    commit_id TEXT NOT NULL
);
";

#[derive(Default)]
struct ActorState {
    hydrated: bool,
    segment: Option<SearchSegment>,
    repo: RepoStore,
}

/// One tenant-scoped governed search and content-addressed repository actor.
pub struct SearchRepoActor {
    state: Mutex<ActorState>,
}

/// Request body for `POST /v1/search/index`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IndexRequest {
    /// Documents to index into the tenant's segment.
    pub docs: Vec<SearchDoc>,
    /// Optional vector dimension for SPFresh posting indexing.
    pub dimension: Option<usize>,
}

/// Request body for `POST /v1/search/query`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QueryRequest {
    /// Full-text query string.
    pub query: String,
    /// Optional dense query embedding for hybrid RRF search.
    pub embedding: Option<Vec<f32>>,
    /// Authorized document keys (fail-closed when empty).
    pub allowed_keys: Vec<String>,
    /// Maximum hits to return (defaults to 10).
    pub top_k: Option<usize>,
}

/// Request body for `POST /v1/search/grep`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GrepRequest {
    /// Regular expression pattern.
    pub pattern: String,
    /// Optional literal substring hint for trigram pruning.
    pub literal_hint: Option<String>,
    /// Authorized document keys (fail-closed when empty).
    pub allowed_keys: Vec<String>,
    /// Maximum matches to return (defaults to 20).
    pub limit: Option<usize>,
}

/// One file entry inside a `POST /v1/repo/commit` request.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommitFile {
    /// Normalized relative repository path.
    pub path: String,
    /// UTF-8 file contents.
    pub content: String,
    /// Whether the file is marked executable.
    #[serde(default)]
    pub executable: bool,
}

/// Request body for `POST /v1/repo/commit`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommitRequest {
    /// Ref to update via compare-and-swap (e.g. `refs/heads/main`).
    pub ref_name: String,
    /// Expected current commit ID (`None` for the initial commit on `ref_name`).
    pub expected_parent: Option<String>,
    /// Verified author identifier.
    pub author: String,
    /// Commit summary message.
    pub message: String,
    /// Optional Norn `model_hash` pinning this virtual tool/skill tree.
    pub model_hash: Option<String>,
    /// Complete file list for this snapshot tree.
    pub files: Vec<CommitFile>,
}

/// Request body for `POST /v1/repo/project`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectRequest {
    /// Ref to resolve when `commit_id` is omitted (defaults to `refs/heads/main`).
    pub ref_name: Option<String>,
    /// Explicit commit ID to project.
    pub commit_id: Option<String>,
    /// Caller-permitted relative file paths (fail-closed when empty).
    pub allowed_paths: Vec<String>,
}

/// Response payload for `POST /v1/repo/project`.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectReply {
    /// Resolved commit SHA-256 ID.
    pub commit_id: String,
    /// Projected UTF-8 file map containing only caller-permitted paths.
    pub files: BTreeMap<String, String>,
}

impl Actor for SearchRepoActor {
    type Input = ();
    type Actions = ();
    type Events = ();
    type ConnParams = ();
    type Action = Raw;

    const CONCURRENT_HTTP_CALLBACKS: bool = false;

    async fn create(_ctx: &Ctx<Self>) -> Result<Self> {
        Ok(Self {
            state: Mutex::new(ActorState::default()),
        })
    }

    async fn on_start(self: Arc<Self>, ctx: Ctx<Self>) -> Result<()> {
        self.ensure_hydrated(&ctx).await
    }

    async fn on_fetch_response(
        self: Arc<Self>,
        ctx: Ctx<Self>,
        req: Request,
    ) -> Result<ActorHttpResponse> {
        Ok(self.handle_http(&ctx, req).await.into())
    }
}

impl SearchRepoActor {
    async fn ensure_hydrated(&self, ctx: &Ctx<Self>) -> Result<()> {
        {
            let state = self.state.lock().await;
            if state.hydrated {
                return Ok(());
            }
        }
        let db = ctx.sql();
        db.exec(SCHEMA)
            .await
            .context("initialize search/repo actor schema")?;

        let segment = load_segment(db).await?;
        let repo = load_repo(db).await?;

        let mut state = self.state.lock().await;
        if !state.hydrated {
            state.segment = segment;
            state.repo = repo;
            state.hydrated = true;
        }
        Ok(())
    }

    async fn handle_http(&self, ctx: &Ctx<Self>, req: Request) -> Response {
        if let Err(error) = self.ensure_hydrated(ctx).await {
            return refusal(
                500,
                "search_repo.hydrate_failed",
                "host",
                "failed to hydrate search/repo actor state",
                &format!("{error:#}"),
                true,
            );
        }

        let path = req.uri().path();
        if *req.method() != http::Method::POST {
            return refusal(
                405,
                "route.method_not_allowed",
                "invalid",
                "method not allowed",
                "search and repo actor endpoints accept POST",
                false,
            );
        }

        match path {
            "/v1/search/index" => self.handle_index(ctx, req.body()).await,
            "/v1/search/query" => self.handle_query(req.body()).await,
            "/v1/search/grep" => self.handle_grep(req.body()).await,
            "/v1/repo/commit" => self.handle_commit(ctx, req.body()).await,
            "/v1/repo/project" => self.handle_project(req.body()).await,
            _ => refusal(
                404,
                "route.not_found",
                "not_found",
                "search/repo route not found",
                "expected /v1/search/{index,query,grep} or /v1/repo/{commit,project}",
                false,
            ),
        }
    }

    async fn handle_index(&self, ctx: &Ctx<Self>, body: &[u8]) -> Response {
        let req: IndexRequest = match serde_json::from_slice(body) {
            Ok(parsed) => parsed,
            Err(error) => {
                return refusal(
                    400,
                    "search.invalid_request",
                    "invalid",
                    "invalid index request JSON",
                    &error.to_string(),
                    false,
                );
            }
        };
        let cfg = req.dimension.map(SpFreshConfig::new);
        let segment = match SearchSegment::build(&req.docs, cfg) {
            Ok(seg) => seg,
            Err(error) => return search_error_response(&error),
        };
        let encoded = match segment.encode() {
            Ok(bytes) => bytes,
            Err(error) => return search_error_response(&error),
        };
        if let Err(error) = persist_segment(ctx.sql(), &encoded, now_ms()).await {
            return refusal(
                500,
                "search.persist_failed",
                "host",
                "failed to persist search segment",
                &format!("{error:#}"),
                true,
            );
        }
        let doc_count = segment.doc_keys().len();
        {
            let mut state = self.state.lock().await;
            state.segment = Some(segment);
        }
        json_response(
            200,
            json!({
                "ok": true,
                "docs": doc_count,
                "bytes": encoded.len(),
            })
            .to_string(),
        )
    }

    async fn handle_query(&self, body: &[u8]) -> Response {
        let req: QueryRequest = match serde_json::from_slice(body) {
            Ok(parsed) => parsed,
            Err(error) => {
                return refusal(
                    400,
                    "search.invalid_request",
                    "invalid",
                    "invalid search query JSON",
                    &error.to_string(),
                    false,
                );
            }
        };
        let state = self.state.lock().await;
        let Some(segment) = state.segment.as_ref() else {
            return json_response(200, json!({ "hits": [] }).to_string());
        };
        let key_set: BTreeSet<String> = req.allowed_keys.into_iter().collect();
        let allowed = AllowedSet::from_allowed_keys(segment.doc_keys(), &key_set);
        let top_k = req.top_k.unwrap_or(10);
        match segment.search_hybrid(&req.query, req.embedding.as_deref(), top_k, &allowed) {
            Ok(hits) => json_response(200, json!({ "hits": hits }).to_string()),
            Err(error) => search_error_response(&error),
        }
    }

    async fn handle_grep(&self, body: &[u8]) -> Response {
        let req: GrepRequest = match serde_json::from_slice(body) {
            Ok(parsed) => parsed,
            Err(error) => {
                return refusal(
                    400,
                    "search.invalid_request",
                    "invalid",
                    "invalid grep request JSON",
                    &error.to_string(),
                    false,
                );
            }
        };
        let state = self.state.lock().await;
        let Some(segment) = state.segment.as_ref() else {
            return json_response(200, json!({ "matches": [] }).to_string());
        };
        let key_set: BTreeSet<String> = req.allowed_keys.into_iter().collect();
        let allowed = AllowedSet::from_allowed_keys(segment.doc_keys(), &key_set);
        let limit = req.limit.unwrap_or(20);
        match segment.grep(&req.pattern, req.literal_hint.as_deref(), limit, &allowed) {
            Ok(matches) => json_response(200, json!({ "matches": matches }).to_string()),
            Err(error) => search_error_response(&error),
        }
    }

    async fn handle_commit(&self, ctx: &Ctx<Self>, body: &[u8]) -> Response {
        let req: CommitRequest = match serde_json::from_slice(body) {
            Ok(parsed) => parsed,
            Err(error) => {
                return refusal(
                    400,
                    "repo.invalid_request",
                    "invalid",
                    "invalid commit request JSON",
                    &error.to_string(),
                    false,
                );
            }
        };

        let mut pending_objects: Vec<(String, Vec<u8>)> = Vec::new();
        let commit_id = {
            let mut state = self.state.lock().await;
            let expected_parent = req.expected_parent.map(ObjectId::from_hex);
            let mut entries = Vec::with_capacity(req.files.len());
            for file in req.files {
                let blob_id = match state.repo.put_blob(file.content.into_bytes()) {
                    Ok(id) => id,
                    Err(error) => return search_error_response(&error),
                };
                if let Some(raw) = state.repo.raw_object(&blob_id) {
                    pending_objects.push((blob_id.as_str().to_owned(), raw.to_vec()));
                }
                entries.push(TreeEntry {
                    path: file.path,
                    blob_id,
                    executable: file.executable,
                });
            }
            let tree_id = match state.repo.put_tree(entries) {
                Ok(id) => id,
                Err(error) => return search_error_response(&error),
            };
            if let Some(raw) = state.repo.raw_object(&tree_id) {
                pending_objects.push((tree_id.as_str().to_owned(), raw.to_vec()));
            }
            let timestamp_ms = i64::try_from(now_ms()).unwrap_or(i64::MAX);
            let commit_id = match state.repo.put_commit(Commit {
                tree_id,
                parent_id: expected_parent.clone(),
                author: req.author,
                message: req.message,
                model_hash: req.model_hash,
                timestamp_ms,
            }) {
                Ok(id) => id,
                Err(error) => return search_error_response(&error),
            };
            if let Some(raw) = state.repo.raw_object(&commit_id) {
                pending_objects.push((commit_id.as_str().to_owned(), raw.to_vec()));
            }
            if let Err(error) = state.repo.compare_and_swap_ref(
                &req.ref_name,
                expected_parent.as_ref(),
                commit_id.clone(),
            ) {
                return search_error_response(&error);
            }
            commit_id
        };

        if let Err(error) = persist_commit(
            ctx.sql(),
            &pending_objects,
            &req.ref_name,
            commit_id.as_str(),
        )
        .await
        {
            return refusal(
                500,
                "repo.persist_failed",
                "host",
                "failed to persist repository commit",
                &format!("{error:#}"),
                true,
            );
        }

        json_response(
            200,
            json!({
                "ok": true,
                "refName": req.ref_name,
                "commitId": commit_id.as_str(),
            })
            .to_string(),
        )
    }

    async fn handle_project(&self, body: &[u8]) -> Response {
        let req: ProjectRequest = match serde_json::from_slice(body) {
            Ok(parsed) => parsed,
            Err(error) => {
                return refusal(
                    400,
                    "repo.invalid_request",
                    "invalid",
                    "invalid project request JSON",
                    &error.to_string(),
                    false,
                );
            }
        };
        let state = self.state.lock().await;
        let commit_id = if let Some(explicit) = req.commit_id {
            ObjectId::from_hex(explicit)
        } else {
            let ref_name = req.ref_name.as_deref().unwrap_or("refs/heads/main");
            match state.repo.resolve_ref(ref_name) {
                Some(id) => id.clone(),
                None => {
                    return refusal(
                        404,
                        "repo.ref_not_found",
                        "not_found",
                        "repository ref not found",
                        ref_name,
                        false,
                    );
                }
            }
        };
        let allowed_paths: BTreeSet<String> = req.allowed_paths.into_iter().collect();
        let projected = match state.repo.project_tree(&commit_id, &allowed_paths) {
            Ok(map) => map,
            Err(error) => return search_error_response(&error),
        };
        let mut files = BTreeMap::new();
        for (path, bytes) in projected {
            let text = String::from_utf8_lossy(&bytes).into_owned();
            files.insert(path, text);
        }
        let reply = ProjectReply {
            commit_id: commit_id.as_str().to_owned(),
            files,
        };
        match serde_json::to_string(&reply) {
            Ok(serialized) => json_response(200, serialized),
            Err(error) => refusal(
                500,
                "repo.encode_failed",
                "host",
                "failed to encode projected tree",
                &error.to_string(),
                false,
            ),
        }
    }
}

fn search_error_response(error: &SearchError) -> Response {
    match error {
        SearchError::RefConflict { .. } => refusal(
            409,
            "repo.ref_conflict",
            "conflict",
            "compare-and-swap ref conflict",
            &error.to_string(),
            false,
        ),
        SearchError::MissingObject(_) => refusal(
            404,
            "repo.missing_object",
            "not_found",
            "missing repository object",
            &error.to_string(),
            false,
        ),
        SearchError::DimensionMismatch { .. }
        | SearchError::ZeroDimension
        | SearchError::InvalidRegex(_)
        | SearchError::InvalidPath(_) => refusal(
            400,
            "search.invalid_input",
            "invalid",
            "invalid search or repository input",
            &error.to_string(),
            false,
        ),
        SearchError::InvalidSegment(_)
        | SearchError::ChecksumMismatch { .. }
        | SearchError::IntegrityMismatch { .. }
        | SearchError::Codec(_)
        | SearchError::ObjectStore(_) => refusal(
            500,
            "search.integrity_error",
            "host",
            "search or repository integrity failure",
            &error.to_string(),
            false,
        ),
    }
}

async fn load_segment(db: &SqliteDb) -> Result<Option<SearchSegment>> {
    let rows = db
        .query(
            "SELECT segment FROM _norn_host_search_segment WHERE id = 1",
            None,
        )
        .await
        .context("read persisted search segment")?;
    let Some(row) = rows.rows.first() else {
        return Ok(None);
    };
    let Some(ColumnValue::Blob(bytes)) = row.first() else {
        return Ok(None);
    };
    let segment = SearchSegment::decode(bytes).context("verify persisted search segment")?;
    Ok(Some(segment))
}

async fn persist_segment(db: &SqliteDb, encoded: &[u8], updated_at_ms: u64) -> Result<()> {
    let signed_ts = i64::try_from(updated_at_ms).unwrap_or(i64::MAX);
    db.run(
        "INSERT OR REPLACE INTO _norn_host_search_segment (id, segment, updated_at_ms) VALUES (1, ?1, ?2)",
        Some(vec![
            BindParam::Blob(encoded.to_vec()),
            BindParam::Integer(signed_ts),
        ]),
    )
    .await
    .context("write search segment row")?;
    Ok(())
}

async fn load_repo(db: &SqliteDb) -> Result<RepoStore> {
    let mut repo = RepoStore::new();
    let objects = db
        .query("SELECT oid, payload FROM _norn_host_repo_objects", None)
        .await
        .context("read persisted repo objects")?;
    for row in &objects.rows {
        if let (Some(ColumnValue::Text(oid)), Some(ColumnValue::Blob(payload))) =
            (row.first(), row.get(1))
        {
            repo.hydrate_raw_object(ObjectId::from_hex(oid.clone()), payload.clone())
                .context("verify hydrated repo object")?;
        }
    }
    let refs = db
        .query("SELECT ref_name, commit_id FROM _norn_host_repo_refs", None)
        .await
        .context("read persisted repo refs")?;
    for row in &refs.rows {
        if let (Some(ColumnValue::Text(ref_name)), Some(ColumnValue::Text(commit_id))) =
            (row.first(), row.get(1))
        {
            repo.hydrate_ref(ref_name.clone(), ObjectId::from_hex(commit_id.clone()))
                .context("hydrate repo ref")?;
        }
    }
    Ok(repo)
}

async fn persist_commit(
    db: &SqliteDb,
    objects: &[(String, Vec<u8>)],
    ref_name: &str,
    commit_id: &str,
) -> Result<()> {
    for (oid, payload) in objects {
        db.run(
            "INSERT OR IGNORE INTO _norn_host_repo_objects (oid, payload) VALUES (?1, ?2)",
            Some(vec![
                BindParam::Text(oid.clone()),
                BindParam::Blob(payload.clone()),
            ]),
        )
        .await
        .context("persist repo object")?;
    }
    db.run(
        "INSERT OR REPLACE INTO _norn_host_repo_refs (ref_name, commit_id) VALUES (?1, ?2)",
        Some(vec![
            BindParam::Text(ref_name.to_owned()),
            BindParam::Text(commit_id.to_owned()),
        ]),
    )
    .await
    .context("persist repo ref")?;
    Ok(())
}
