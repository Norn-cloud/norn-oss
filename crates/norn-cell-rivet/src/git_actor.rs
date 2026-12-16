//! `GitRepoActor`: disaggregated Git Smart `HTTP` Rivet actor backed by immutable pack
//! layers in [`DisaggregatedBlobStore`], a bounded [`DisposableByteCache`], and fail-closed
//! Ring-0 push governance via [`CellGovernanceBridge`].

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::fmt;
use std::sync::{Arc, OnceLock};

use anyhow::{Result, anyhow};
use http::{HeaderMap, HeaderValue, Method, StatusCode};
use norn_api::scope::CellScope;
use norn_cell::git_lake::GitLakeError;
use norn_cell::git_lake::hash::{
    GitHashFormat, GitObjectKind, GitOid, parse_commit_parents_and_tree, parse_tag_target,
    parse_tree_children, sha256_hex,
};
use norn_cell::git_lake::manifest::{
    CompactionOutcome, DEFAULT_HEAD_REF, GitRepoManifest, PackLayerMeta, PushJudgmentRequest,
    PushPolicyDecision, ReceivePackOutcome, RefUpdateIntent,
};
use norn_cell::git_lake::pack::{
    GitObject, PackLimits, build_pack, decode_single_pack_entry, parse_pack,
};
use norn_cell::git_lake::pktline::{
    GitService, ReceivePackCommand, advertise_refs, encode_receive_pack_response,
    encode_upload_pack_response, parse_receive_pack_request, parse_upload_pack_request,
};
use rivetkit::action::Raw;
use rivetkit::client::{Client, GetOrCreateOptions};
use rivetkit::{Actor, ActorHttpResponse, Ctx, Request, Response};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::actor::{CELL_ACTOR, CELL_HEADER, cell_key};
use crate::blob_store::{
    BlobError, DisaggregatedBlobStore, DisposableByteCache, ObjectVersion, blob_store,
    collect_body, json_refusal_rivet_response, json_rivet_response, parse_repo_actor_key,
    validate_safe_segment,
};

type VerifiedLayers = BTreeMap<String, Option<Arc<[u8]>>>;

/// The Git repository actor's name in the `RivetKit` registry.
pub const GIT_REPO_ACTOR: &str = "git_repo";
/// Default bounded in-memory pack cache size (64 MiB).
pub const GIT_DEFAULT_CACHE_BYTES: u64 = 67_108_864;
/// Maximum `HTTP` request body accepted by [`GitRepoActor`] (32 MiB).
pub const GIT_MAX_BODY_BYTES: usize = 33_554_432;
/// Ring-0 action invoked on [`CellActor`](crate::actor::CellActor) to judge Git pushes.
pub const GIT_GOVERNANCE_ACTION: &str = "code.judge_git_push";

/// Canonical `RivetKit` actor key for a Git repository (`{org_id}/{environment_id}/{repo_id}`).
#[must_use]
pub fn git_repo_key(scope: &CellScope, repo_id: &str) -> String {
    format!("{}/{}/{repo_id}", scope.org_id, scope.environment_id)
}

/// Async governance bridge invoked by [`GitRepoService`] before staging any pack layer or
/// advancing repository refs.
#[async_trait::async_trait]
pub trait CellGovernanceBridge: Send + Sync + fmt::Debug {
    /// Evaluate whether a `git-receive-pack` push batch is permitted by Ring-0 cell policy.
    ///
    /// # Errors
    /// Returns an error string when governance evaluation cannot be completed; callers treat
    /// any error fail-closed as a refusal.
    async fn judge_git_push(
        &self,
        scope: &CellScope,
        req: &PushJudgmentRequest,
        auth_headers: &HeaderMap,
    ) -> Result<PushPolicyDecision, String>;
}

/// Fail-closed default [`CellGovernanceBridge`] refusing every push when unconfigured.
#[derive(Debug, Default, Clone, Copy)]
pub struct FailClosedGovernanceBridge;

#[async_trait::async_trait]
impl CellGovernanceBridge for FailClosedGovernanceBridge {
    async fn judge_git_push(
        &self,
        _scope: &CellScope,
        _req: &PushJudgmentRequest,
        _auth_headers: &HeaderMap,
    ) -> Result<PushPolicyDecision, String> {
        Ok(PushPolicyDecision::deny(
            "governance.unconfigured",
            "cell governance bridge is not configured",
        ))
    }
}

/// [`CellGovernanceBridge`] forwarding push judgments to [`CellActor`](crate::actor::CellActor)
/// via `POST /v2/actions/code.judge_git_push` over a `RivetKit` [`Client`].
#[derive(Debug, Clone)]
pub struct RivetCellGovernanceBridge {
    client: Client,
}

impl RivetCellGovernanceBridge {
    /// Construct a governance bridge backed by `client`.
    #[must_use]
    pub const fn new(client: Client) -> Self {
        Self { client }
    }
}

#[async_trait::async_trait]
impl CellGovernanceBridge for RivetCellGovernanceBridge {
    async fn judge_git_push(
        &self,
        scope: &CellScope,
        req: &PushJudgmentRequest,
        auth_headers: &HeaderMap,
    ) -> Result<PushPolicyDecision, String> {
        let Ok(handle) = self.client.get_or_create(
            CELL_ACTOR,
            vec![cell_key(scope)],
            GetOrCreateOptions::default(),
        ) else {
            return Ok(PushPolicyDecision::deny(
                "governance.unavailable",
                "cell actor handle unavailable for push judgment",
            ));
        };

        let idempotency_key = git_push_idempotency_key(req);
        let payload = match serde_json::to_string(&json!({
            "actionId": GIT_GOVERNANCE_ACTION,
            "ids": { "repo": req.repo_id },
            "input": req,
            "idempotencyKey": idempotency_key,
        })) {
            Ok(encoded) => encoded.into_bytes(),
            Err(err) => {
                return Ok(PushPolicyDecision::deny(
                    "governance.encode_error",
                    format!("failed to encode push judgment request: {err}"),
                ));
            }
        };

        let headers = build_governance_headers(auth_headers, scope);
        if !crate::router::scope_part(&scope.org_id, 128)
            || !crate::router::scope_part(&scope.environment_id, 64)
        {
            return Ok(PushPolicyDecision::deny(
                "scope.invalid",
                "invalid Git actor scope",
            ));
        }
        let path = format!(
            "/v2/actions/{GIT_GOVERNANCE_ACTION}?orgId={}&environmentId={}",
            scope.org_id, scope.environment_id
        );
        let response = match handle
            .fetch(
                &path,
                Method::POST,
                headers,
                Some(axum::body::Bytes::from(payload)),
            )
            .await
        {
            Ok(resp) => resp,
            Err(err) => {
                return Ok(PushPolicyDecision::deny(
                    "governance.transport_error",
                    format!("cell actor push judgment request failed: {err}"),
                ));
            }
        };

        let status = response.status();
        let body = match response.bytes().await {
            Ok(bytes) => bytes,
            Err(err) => {
                return Ok(PushPolicyDecision::deny(
                    "governance.transport_error",
                    format!("cell actor push judgment body interrupted: {err}"),
                ));
            }
        };
        Ok(parse_governance_action_response(status, &body))
    }
}

/// Parse a `CellActor` `/v2/actions/code.judge_git_push` `HTTP` response fail-closed.
///
/// Only a `2xx` status carrying either an explicit `allowed: true` verdict (inside `output`
/// or at the top level, with `ok` not `false`) or a committed `norn-code` receipt (`ok: true`
/// with `output.receipt.verdict == "allowed"`) allows the push. Every refusal, non-`2xx`
/// status, malformed payload, or missing allow verdict denies with a reason.
#[must_use]
pub fn parse_governance_action_response(status: StatusCode, body: &[u8]) -> PushPolicyDecision {
    let Ok(doc) = serde_json::from_slice::<Value>(body) else {
        return PushPolicyDecision::deny(
            "governance.invalid_response",
            format!(
                "cell actor returned HTTP {} with non-JSON body",
                status.as_u16()
            ),
        );
    };

    if !status.is_success() {
        let code = extract_str(&doc, &["/refusal/code", "/code"]).unwrap_or("governance.refused");
        let fallback = format!("cell actor refused push with HTTP {}", status.as_u16());
        let reason = extract_str(
            &doc,
            &[
                "/refusal/explanation",
                "/refusal/message",
                "/explanation",
                "/message",
                "/reason",
            ],
        )
        .unwrap_or(&fallback);
        return PushPolicyDecision::deny(code, reason);
    }

    if doc.get("ok").and_then(Value::as_bool) == Some(false) || doc.get("refusal").is_some() {
        let code = extract_str(&doc, &["/refusal/code", "/code"]).unwrap_or("governance.refused");
        let reason = extract_str(
            &doc,
            &[
                "/refusal/explanation",
                "/refusal/message",
                "/explanation",
                "/message",
                "/reason",
            ],
        )
        .unwrap_or("push refused by cell policy");
        return PushPolicyDecision::deny(code, reason);
    }

    if let Some(output) = doc.get("output").and_then(Value::as_object) {
        match output.get("allowed").and_then(Value::as_bool) {
            Some(true) => {
                let receipt = output
                    .get("receiptHash")
                    .or_else(|| doc.get("receiptHash"))
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                return PushPolicyDecision::allow(receipt);
            }
            Some(false) => {
                let code = output
                    .get("refusalCode")
                    .or_else(|| output.get("code"))
                    .and_then(Value::as_str)
                    .unwrap_or("governance.denied");
                let reason = output
                    .get("reason")
                    .or_else(|| output.get("message"))
                    .and_then(Value::as_str)
                    .unwrap_or("push denied by cell policy");
                return PushPolicyDecision::deny(code, reason);
            }
            None => {
                if doc.get("ok").and_then(Value::as_bool) == Some(true)
                    && output
                        .get("receipt")
                        .and_then(|receipt| receipt.get("verdict"))
                        .and_then(Value::as_str)
                        == Some("allowed")
                {
                    let receipt = doc
                        .get("receiptHash")
                        .or_else(|| output.get("receiptHash"))
                        .and_then(Value::as_str)
                        .map(str::to_owned);
                    return PushPolicyDecision::allow(receipt);
                }
            }
        }
    }

    if doc.get("allowed").and_then(Value::as_bool) == Some(true) {
        let receipt = doc
            .get("receiptHash")
            .and_then(Value::as_str)
            .map(str::to_owned);
        return PushPolicyDecision::allow(receipt);
    }

    PushPolicyDecision::deny(
        "governance.denied",
        "cell actor response did not explicitly allow push",
    )
}

fn extract_str<'a>(doc: &'a Value, pointers: &[&str]) -> Option<&'a str> {
    for ptr in pointers {
        if let Some(text) = doc.pointer(ptr).and_then(Value::as_str)
            && !text.trim().is_empty()
        {
            return Some(text);
        }
    }
    None
}

fn git_push_idempotency_key(req: &PushJudgmentRequest) -> String {
    let encoded = serde_json::to_string(req).unwrap_or_default();
    let digest = sha256_hex(encoded.as_bytes());
    let short = digest.get(..24).unwrap_or(digest.as_str());
    format!("git-push-{short}")
}

fn build_governance_headers(auth_headers: &HeaderMap, scope: &CellScope) -> HeaderMap {
    let mut out = HeaderMap::new();
    for (name, value) in auth_headers {
        if matches!(
            name.as_str(),
            "authorization"
                | "x-norn-dev-token"
                | "x-norn-actor"
                | "x-norn-roles"
                | "x-norn-represents-type"
                | "x-norn-represents-key"
        ) {
            out.append(name.clone(), value.clone());
        }
    }
    out.insert("content-type", HeaderValue::from_static("application/json"));
    if let Ok(cell_val) =
        HeaderValue::from_str(&json!([scope.org_id, scope.environment_id]).to_string())
    {
        out.insert(CELL_HEADER, cell_val);
    }
    out
}

static GOVERNANCE_BRIDGE: OnceLock<Arc<dyn CellGovernanceBridge>> = OnceLock::new();

/// Install the process-wide [`CellGovernanceBridge`] used by [`GitRepoActor`].
pub fn install_governance_bridge(bridge: Arc<dyn CellGovernanceBridge>) {
    let _installed = GOVERNANCE_BRIDGE.set(bridge);
}

/// Return the process-wide [`CellGovernanceBridge`], defaulting to [`FailClosedGovernanceBridge`].
#[must_use]
pub fn governance_bridge() -> Arc<dyn CellGovernanceBridge> {
    Arc::clone(GOVERNANCE_BRIDGE.get_or_init(|| Arc::new(FailClosedGovernanceBridge)))
}

/// Configuration for a disaggregated Git repository served by [`GitRepoService`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitRepoConfig {
    /// Owning organization identifier.
    pub org_id: String,
    /// Owning environment identifier.
    pub environment_id: String,
    /// Repository identifier.
    pub repo_id: String,
    /// Git object hash format (`sha1` or `sha256`).
    pub hash_format: GitHashFormat,
    /// Default symbolic `HEAD` reference advertised when present.
    pub head_ref: String,
    /// Resource limits enforced when unpacking client `PACK` v2 streams.
    pub pack_limits: PackLimits,
    /// Maximum resident bytes in the disposable pack cache.
    pub cache_max_bytes: u64,
}

impl GitRepoConfig {
    /// Construct a default repository configuration (`SHA-1`, `refs/heads/main`, 64 MiB cache).
    #[must_use]
    pub fn new(
        org_id: impl Into<String>,
        environment_id: impl Into<String>,
        repo_id: impl Into<String>,
    ) -> Self {
        Self {
            org_id: org_id.into(),
            environment_id: environment_id.into(),
            repo_id: repo_id.into(),
            hash_format: GitHashFormat::Sha1,
            head_ref: DEFAULT_HEAD_REF.to_owned(),
            pack_limits: PackLimits::default(),
            cache_max_bytes: GIT_DEFAULT_CACHE_BYTES,
        }
    }

    /// Override the repository [`GitHashFormat`].
    #[must_use]
    pub const fn with_hash_format(mut self, hash_format: GitHashFormat) -> Self {
        self.hash_format = hash_format;
        self
    }

    /// Override the default symbolic `HEAD` reference.
    #[must_use]
    pub fn with_head_ref(mut self, head_ref: impl Into<String>) -> Self {
        self.head_ref = head_ref.into();
        self
    }

    /// Override the disposable pack cache byte capacity.
    #[must_use]
    pub const fn with_cache_max_bytes(mut self, cache_max_bytes: u64) -> Self {
        self.cache_max_bytes = cache_max_bytes;
        self
    }

    /// Extract the owning [`CellScope`].
    #[must_use]
    pub fn scope(&self) -> CellScope {
        CellScope {
            org_id: self.org_id.clone(),
            environment_id: self.environment_id.clone(),
        }
    }
}

/// Disaggregated Git Smart `HTTP` service backed by [`DisaggregatedBlobStore`],
/// [`DisposableByteCache`], and [`CellGovernanceBridge`].
#[derive(Debug)]
pub struct GitRepoService {
    store: Arc<dyn DisaggregatedBlobStore>,
    config: GitRepoConfig,
    cache: DisposableByteCache,
    governance: Arc<dyn CellGovernanceBridge>,
}

impl GitRepoService {
    /// Construct a [`GitRepoService`] for one repository.
    #[must_use]
    pub fn new(
        store: Arc<dyn DisaggregatedBlobStore>,
        config: GitRepoConfig,
        governance: Arc<dyn CellGovernanceBridge>,
    ) -> Self {
        let cache = DisposableByteCache::new(config.cache_max_bytes);
        Self {
            store,
            config,
            cache,
            governance,
        }
    }

    /// Borrow the disposable pack cache (for telemetry or cold-restart wipes).
    #[must_use]
    pub const fn cache(&self) -> &DisposableByteCache {
        &self.cache
    }

    /// Borrow the repository configuration.
    #[must_use]
    pub const fn config(&self) -> &GitRepoConfig {
        &self.config
    }

    /// Canonical blob key for `manifest.json`.
    ///
    /// # Errors
    /// Returns [`GitLakeError::Manifest`] if any scope or repo segment fails validation.
    pub fn manifest_key(&self) -> Result<String, GitLakeError> {
        validate_repo_segments(&self.config)?;
        Ok(format!(
            "git/{}/{}/{}/manifest.json",
            self.config.org_id, self.config.environment_id, self.config.repo_id
        ))
    }

    /// Canonical blob key for an immutable pack layer.
    ///
    /// # Errors
    /// Returns [`GitLakeError::Manifest`] if any scope, repo, or layer segment fails validation.
    pub fn layer_key(&self, level: u8, layer_id: &str) -> Result<String, GitLakeError> {
        validate_repo_segments(&self.config)?;
        validate_layer_id(layer_id)?;
        Ok(format!(
            "git/{}/{}/{}/layers/L{level}/{layer_id}.pack",
            self.config.org_id, self.config.environment_id, self.config.repo_id
        ))
    }

    /// Load the current [`GitRepoManifest`], returning an empty genesis manifest when absent.
    ///
    /// # Errors
    /// Returns [`GitLakeError`] on storage failure or manifest validation failure.
    pub async fn load_manifest(&self) -> Result<GitRepoManifest, GitLakeError> {
        let (manifest, _, _) = self.load_manifest_with_version().await?;
        Ok(manifest)
    }

    /// Serve Smart `HTTP` `/info/refs?service=...` advertisement bytes.
    ///
    /// # Errors
    /// Returns [`GitLakeError`] if the manifest cannot be loaded or parsed.
    pub async fn info_refs(&self, service: GitService) -> Result<Vec<u8>, GitLakeError> {
        let manifest = self.load_manifest().await?;
        let mut refs = manifest.parsed_refs()?;
        if let Some(head_oid) = refs.get(&manifest.head_ref).cloned() {
            refs.insert("HEAD".to_owned(), head_oid);
        }
        Ok(advertise_refs(service, manifest.hash_format, &refs))
    }

    /// Handle a Smart `HTTP` `git-receive-pack` push atomically with Ring-0 governance and `CAS`.
    ///
    /// Invokes [`CellGovernanceBridge::judge_git_push`] BEFORE staging any L0 pack layer or
    /// committing `manifest.json`.
    ///
    /// # Errors
    /// Returns [`GitLakeError`] on malformed protocol/pack payloads, missing reachable objects,
    /// `CAS` ref conflicts, or storage errors.
    pub async fn receive_pack(
        &self,
        actor: &str,
        body: &[u8],
        auth_headers: &HeaderMap,
    ) -> Result<ReceivePackOutcome, GitLakeError> {
        let req = parse_receive_pack_request(self.config.hash_format, body)?;
        if req.commands.is_empty() {
            return Err(GitLakeError::Protocol(
                "receive-pack requires at least one ref command".to_owned(),
            ));
        }
        ensure_unique_command_refs(&req.commands)?;

        let incoming = decode_incoming_pack(&self.config, &req.pack_bytes)?;
        let (current, cas_version, parent_sha256) = self.load_manifest_with_version().await?;
        verify_expected_old_oids(&current, &req.commands)?;
        verify_push_reachability(&current, &incoming, &req.commands)?;

        let scope = self.config.scope();
        let judgment_req = build_judgment_request(&self.config, actor, &req.commands);
        let decision = match self
            .governance
            .judge_git_push(&scope, &judgment_req, auth_headers)
            .await
        {
            Ok(verdict) => verdict,
            Err(err) => PushPolicyDecision::deny("governance.error", err),
        };
        if !decision.allowed {
            return Ok(build_denied_outcome(
                current.generation,
                &req.commands,
                decision,
            ));
        }

        let next_gen = current
            .generation
            .checked_add(1)
            .ok_or_else(|| GitLakeError::Manifest("manifest generation overflow".to_owned()))?;
        let new_layer = self.stage_l0_layer(&current, &incoming, next_gen).await?;
        let layer_id = new_layer.as_ref().map(|meta| meta.layer_id.clone());
        let (next_manifest, updated_refs) =
            advance_manifest_for_push(current, next_gen, parent_sha256, &req.commands, new_layer);

        self.commit_manifest(&next_manifest, cas_version.as_ref())
            .await?;

        let ok_results: Vec<(&str, Result<(), &str>)> = updated_refs
            .iter()
            .map(|name| (name.as_str(), Ok(())))
            .collect();
        let response_bytes = encode_receive_pack_response(Ok(()), &ok_results);
        Ok(ReceivePackOutcome {
            applied: true,
            generation: next_gen,
            layer_id,
            updated_refs,
            decision,
            response_bytes,
        })
    }

    /// Handle a Smart `HTTP` `git-upload-pack` clone or incremental fetch request.
    ///
    /// # Errors
    /// Returns [`GitLakeError`] on malformed request, missing object, digest mismatch, or I/O error.
    pub async fn upload_pack(&self, body: &[u8]) -> Result<Vec<u8>, GitLakeError> {
        let req = parse_upload_pack_request(self.config.hash_format, body)?;
        let manifest = self.load_manifest().await?;
        for want in &req.wants {
            if !manifest.contains_object(want) {
                return Err(GitLakeError::MissingObject(want.as_str().to_owned()));
            }
        }

        let mut verified = BTreeMap::new();
        let excluded = self
            .collect_excluded_oids(&manifest, &req.haves, &mut verified)
            .await?;
        let needed = self
            .collect_wanted_objects(&manifest, &req.wants, &excluded, &mut verified)
            .await?;
        drop(verified);
        let built = build_pack(manifest.hash_format, &needed)?;
        let use_sideband = req
            .capabilities
            .iter()
            .any(|cap| cap == "side-band-64k" || cap == "side-band");
        Ok(encode_upload_pack_response(&built.pack_bytes, use_sideband))
    }

    /// Merge active L0 pack layers into a single deduplicated L1 layer and `CAS`-advance
    /// the repository manifest once at least `min_l0_layers` accumulate.
    ///
    /// # Errors
    /// Returns [`GitLakeError`] on storage error, digest mismatch, or `CAS` conflict.
    pub async fn compact(
        &self,
        min_l0_layers: usize,
    ) -> Result<Option<CompactionOutcome>, GitLakeError> {
        let (manifest, cas_version, parent_sha256) = self.load_manifest_with_version().await?;
        let l0_layers: Vec<PackLayerMeta> = manifest
            .layers
            .iter()
            .filter(|layer| layer.level == 0)
            .cloned()
            .collect();
        if l0_layers.is_empty() || l0_layers.len() < min_l0_layers {
            return Ok(None);
        }

        let retained_layers: Vec<PackLayerMeta> = manifest
            .layers
            .iter()
            .filter(|layer| layer.level > 0)
            .cloned()
            .collect();
        let merged = self
            .collect_l0_objects(manifest.hash_format, &l0_layers, &retained_layers)
            .await?;
        let compacted_layer_count = u64::try_from(l0_layers.len())
            .map_err(|_err| GitLakeError::Manifest("L0 layer count overflow".to_owned()))?;
        let next_gen = manifest
            .generation
            .checked_add(1)
            .ok_or_else(|| GitLakeError::Manifest("manifest generation overflow".to_owned()))?;

        let new_meta = self
            .publish_built_layer(manifest.hash_format, &merged, 1, next_gen)
            .await?;
        let outcome = CompactionOutcome {
            compacted_layer_count,
            new_layer_id: new_meta.layer_id.clone(),
            object_count: new_meta.object_count,
            total_bytes: new_meta.total_bytes,
            generation: next_gen,
        };

        let mut next_layers = retained_layers;
        next_layers.push(new_meta);
        let mut next_manifest = manifest;
        next_manifest.generation = next_gen;
        next_manifest.parent_manifest_sha256 = parent_sha256;
        next_manifest.layers = next_layers;
        self.commit_manifest(&next_manifest, cas_version.as_ref())
            .await?;

        Ok(Some(outcome))
    }

    /// Dispatch a Git Smart `HTTP` or compaction request against this repository service.
    pub async fn handle_http(
        &self,
        method: &Method,
        path: &str,
        query: &str,
        headers: &HeaderMap,
        body: &[u8],
    ) -> Response {
        let suffix = git_subpath(path);
        match (method.as_str(), suffix) {
            ("GET", "info/refs") => self.handle_info_refs_http(query).await,
            ("POST", "git-receive-pack") => self.handle_receive_pack_http(headers, body).await,
            ("POST", "git-upload-pack") => self.handle_upload_pack_http(body).await,
            ("POST", "compact") => self.handle_compact_http(body).await,
            _ => json_refusal_rivet_response(
                404,
                "git.route_not_found",
                &format!("unknown git repository endpoint `{path}`"),
            ),
        }
    }

    async fn handle_info_refs_http(&self, query: &str) -> Response {
        let params = norn_api::runtime::parse_query(query);
        let service = match params.get("service").map(String::as_str) {
            Some("git-upload-pack") => GitService::UploadPack,
            Some("git-receive-pack") => GitService::ReceivePack,
            Some(other) => {
                return json_refusal_rivet_response(
                    400,
                    "git.unsupported_service",
                    &format!("unsupported git service `{other}`"),
                );
            }
            None => {
                return json_refusal_rivet_response(
                    400,
                    "git.missing_service",
                    "missing required `service` query parameter",
                );
            }
        };
        match self.info_refs(service).await {
            Ok(bytes) => git_wire_response(200, service.advertisement_content_type(), None, bytes),
            Err(err) => git_error_response(&err),
        }
    }

    async fn handle_receive_pack_http(&self, headers: &HeaderMap, body: &[u8]) -> Response {
        let actor = headers
            .get("x-norn-actor")
            .and_then(|val| val.to_str().ok())
            .filter(|text| !text.trim().is_empty())
            .unwrap_or("anonymous");
        match self.receive_pack(actor, body, headers).await {
            Ok(outcome) if outcome.applied => git_wire_response(
                200,
                GitService::ReceivePack.result_content_type(),
                None,
                outcome.response_bytes,
            ),
            Ok(outcome) => git_wire_response(
                403,
                GitService::ReceivePack.result_content_type(),
                outcome.decision.refusal_code.as_deref(),
                outcome.response_bytes,
            ),
            Err(err) => git_error_response(&err),
        }
    }

    async fn handle_upload_pack_http(&self, body: &[u8]) -> Response {
        match self.upload_pack(body).await {
            Ok(bytes) => git_wire_response(
                200,
                GitService::UploadPack.result_content_type(),
                None,
                bytes,
            ),
            Err(err) => git_error_response(&err),
        }
    }

    async fn handle_compact_http(&self, body: &[u8]) -> Response {
        #[derive(Debug, Default, Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct CompactBody {
            #[serde(default)]
            min_l0_layers: Option<usize>,
        }
        let min_l0_layers = if body.is_empty() {
            1
        } else {
            match serde_json::from_slice::<CompactBody>(body) {
                Ok(parsed) => parsed.min_l0_layers.unwrap_or(1),
                Err(err) => {
                    return json_refusal_rivet_response(
                        400,
                        "git.invalid_compact_request",
                        &format!("invalid compact payload: {err}"),
                    );
                }
            }
        };
        match self.compact(min_l0_layers).await {
            Ok(outcome) => json_rivet_response(200, json!({ "compacted": outcome }).to_string()),
            Err(err) => git_error_response(&err),
        }
    }

    async fn load_manifest_with_version(
        &self,
    ) -> Result<(GitRepoManifest, Option<ObjectVersion>, Option<String>), GitLakeError> {
        let key = self.manifest_key()?;
        match self.store.get(&key).await {
            Ok((bytes, version)) => {
                let sha256 = sha256_hex(&bytes);
                let manifest = GitRepoManifest::from_json_bytes(&bytes)?;
                if manifest.org_id != self.config.org_id
                    || manifest.environment_id != self.config.environment_id
                    || manifest.repo_id != self.config.repo_id
                    || manifest.hash_format != self.config.hash_format
                {
                    return Err(GitLakeError::Manifest(
                        "stored git manifest identity or hash format mismatch".to_owned(),
                    ));
                }
                for layer in &manifest.layers {
                    let _validated = self.resolve_layer_key(layer)?;
                }
                Ok((manifest, Some(version), Some(sha256)))
            }
            Err(BlobError::NotFound(_)) => Ok((
                GitRepoManifest::empty(
                    &self.config.org_id,
                    &self.config.environment_id,
                    &self.config.repo_id,
                    self.config.hash_format,
                    &self.config.head_ref,
                ),
                None,
                None,
            )),
            Err(
                err @ (BlobError::AlreadyExists(_)
                | BlobError::PreconditionFailed(_)
                | BlobError::InvalidPath { .. }
                | BlobError::Io(_)
                | BlobError::Internal(_)),
            ) => Err(GitLakeError::Storage(err.to_string())),
        }
    }

    fn resolve_layer_key(&self, layer: &PackLayerMeta) -> Result<String, GitLakeError> {
        validate_sha256_hex("layer.whole_sha256", &layer.whole_sha256)?;
        let expected = self.layer_key(layer.level, &layer.layer_id)?;
        if layer.object_path != expected {
            return Err(GitLakeError::Manifest(format!(
                "pack layer `{}` object_path `{}` escapes canonical path `{expected}`",
                layer.layer_id, layer.object_path
            )));
        }
        Ok(expected)
    }

    async fn commit_manifest(
        &self,
        manifest: &GitRepoManifest,
        cas_version: Option<&ObjectVersion>,
    ) -> Result<(), GitLakeError> {
        manifest.validate()?;
        for layer in &manifest.layers {
            let _validated = self.resolve_layer_key(layer)?;
        }
        let key = self.manifest_key()?;
        let bytes = manifest.canonical_bytes()?;
        match self.store.put_cas(&key, cas_version, bytes).await {
            Ok(_ver) => Ok(()),
            Err(BlobError::AlreadyExists(_) | BlobError::PreconditionFailed(_)) => {
                Err(GitLakeError::RefConflict {
                    ref_name: "manifest.json".to_owned(),
                    expected: format!("generation {}", manifest.generation.saturating_sub(1)),
                    actual: "concurrent manifest update".to_owned(),
                })
            }
            Err(
                err @ (BlobError::NotFound(_)
                | BlobError::InvalidPath { .. }
                | BlobError::Io(_)
                | BlobError::Internal(_)),
            ) => Err(GitLakeError::Storage(err.to_string())),
        }
    }

    async fn stage_l0_layer(
        &self,
        current: &GitRepoManifest,
        incoming: &BTreeMap<GitOid, GitObject>,
        next_gen: u64,
    ) -> Result<Option<PackLayerMeta>, GitLakeError> {
        let new_objects: Vec<GitObject> = incoming
            .values()
            .filter(|obj| !current.contains_object(&obj.oid))
            .cloned()
            .collect();
        if new_objects.is_empty() {
            return Ok(None);
        }
        let meta = self
            .publish_built_layer(self.config.hash_format, &new_objects, 0, next_gen)
            .await?;
        Ok(Some(meta))
    }

    async fn publish_built_layer(
        &self,
        format: GitHashFormat,
        objects: &[GitObject],
        level: u8,
        next_gen: u64,
    ) -> Result<PackLayerMeta, GitLakeError> {
        let built = build_pack(format, objects)?;
        let short_hash = built
            .pack_sha256
            .get(..16)
            .unwrap_or(built.pack_sha256.as_str());
        let layer_id = format!("l{level}-g{next_gen:08}-{short_hash}");
        let object_path = self.layer_key(level, &layer_id)?;
        self.publish_immutable_layer(&object_path, &built.pack_bytes, &built.pack_sha256)
            .await?;
        let cache_key = layer_cache_key(&object_path);
        self.cache
            .put_verified(&cache_key, &built.pack_sha256, &built.pack_bytes)
            .map_err(|err| GitLakeError::Storage(err.to_string()))?;

        let total_bytes = u64::try_from(built.pack_bytes.len())
            .map_err(|_err| GitLakeError::Pack("pack layer length exceeds u64".to_owned()))?;
        Ok(PackLayerMeta {
            layer_id,
            level,
            object_path,
            whole_sha256: built.pack_sha256,
            total_bytes,
            object_count: built.object_count,
            index: built.index,
        })
    }

    async fn publish_immutable_layer(
        &self,
        key: &str,
        pack_bytes: &[u8],
        expected_sha256: &str,
    ) -> Result<(), GitLakeError> {
        match self.store.put_create(key, pack_bytes.to_vec()).await {
            Ok(_ver) => Ok(()),
            Err(BlobError::AlreadyExists(_)) => {
                let (existing, _) = self
                    .store
                    .get(key)
                    .await
                    .map_err(|err| GitLakeError::Storage(err.to_string()))?;
                let actual = sha256_hex(&existing);
                if actual != expected_sha256 {
                    return Err(GitLakeError::DigestMismatch {
                        context: format!("existing immutable pack layer {key}"),
                        expected: expected_sha256.to_owned(),
                        actual,
                    });
                }
                Ok(())
            }
            Err(
                err @ (BlobError::NotFound(_)
                | BlobError::PreconditionFailed(_)
                | BlobError::InvalidPath { .. }
                | BlobError::Io(_)
                | BlobError::Internal(_)),
            ) => Err(GitLakeError::Storage(err.to_string())),
        }
    }

    async fn fetch_verified_layer(&self, layer: &PackLayerMeta) -> Result<Vec<u8>, GitLakeError> {
        let key = self.resolve_layer_key(layer)?;
        let cache_key = layer_cache_key(&key);
        if let Some(cached) = self.cache.get_verified(&cache_key, &layer.whole_sha256) {
            return Ok(cached);
        }
        let (bytes, _) = self
            .store
            .get(&key)
            .await
            .map_err(|err| GitLakeError::Storage(err.to_string()))?;
        let actual = sha256_hex(&bytes);
        if actual != layer.whole_sha256 {
            return Err(GitLakeError::DigestMismatch {
                context: format!("pack layer {}", layer.layer_id),
                expected: layer.whole_sha256.clone(),
                actual,
            });
        }
        self.cache
            .put_verified(&cache_key, &layer.whole_sha256, &bytes)
            .map_err(|err| GitLakeError::Storage(err.to_string()))?;
        Ok(bytes)
    }

    async fn fetch_object(
        &self,
        manifest: &GitRepoManifest,
        oid: &GitOid,
        verified: &mut VerifiedLayers,
    ) -> Result<GitObject, GitLakeError> {
        let (layer, entry) = manifest
            .find_object(oid)
            .ok_or_else(|| GitLakeError::MissingObject(oid.as_str().to_owned()))?;
        let max_obj_usize = usize::try_from(self.config.pack_limits.max_object_bytes)
            .map_err(|_err| GitLakeError::Pack("max_object_bytes exceeds usize".to_owned()))?;
        let key = self.resolve_layer_key(layer)?;
        let cache_key = layer_cache_key(&key);

        let cached = verified
            .entry(layer.whole_sha256.clone())
            .or_insert_with(|| self.cache.shared_verified(&cache_key, &layer.whole_sha256));
        let entry_bytes = if let Some(cached_layer) = cached.as_ref()
            && let Ok(start) = usize::try_from(entry.offset)
            && let Ok(len) = usize::try_from(entry.encoded_len)
            && let Some(end) = start.checked_add(len)
            && let Some(slice) = cached_layer.get(start..end)
        {
            slice.to_vec()
        } else {
            let end = entry
                .offset
                .checked_add(entry.encoded_len)
                .ok_or_else(|| GitLakeError::Pack("pack object range end overflow".to_owned()))?;
            let fetched = self
                .store
                .get_range(&key, entry.offset, end)
                .await
                .map_err(|err| GitLakeError::Storage(err.to_string()))?;
            let actual_len = u64::try_from(fetched.len())
                .map_err(|_err| GitLakeError::Pack("fetched range length overflow".to_owned()))?;
            if actual_len != entry.encoded_len {
                return Err(GitLakeError::DigestMismatch {
                    context: format!("pack layer {} object {oid}", layer.layer_id),
                    expected: format!("{} bytes", entry.encoded_len),
                    actual: format!("{actual_len} bytes"),
                });
            }
            fetched
        };

        decode_single_pack_entry(
            manifest.hash_format,
            &entry_bytes,
            oid,
            entry.kind,
            max_obj_usize,
        )
        .map_err(|err| {
            if let GitLakeError::Zlib(detail) | GitLakeError::Pack(detail) = err {
                GitLakeError::DigestMismatch {
                    context: format!("pack layer {} object {oid}", layer.layer_id),
                    expected: oid.as_str().to_owned(),
                    actual: format!("corrupt entry ({detail})"),
                }
            } else {
                err
            }
        })
    }

    async fn collect_l0_objects(
        &self,
        format: GitHashFormat,
        l0_layers: &[PackLayerMeta],
        retained_layers: &[PackLayerMeta],
    ) -> Result<Vec<GitObject>, GitLakeError> {
        let retained_oids: BTreeSet<&str> = retained_layers
            .iter()
            .flat_map(|layer| layer.index.entries.keys().map(String::as_str))
            .collect();
        let mut merged: BTreeMap<GitOid, GitObject> = BTreeMap::new();
        for layer in l0_layers {
            let bytes = self.fetch_verified_layer(layer).await?;
            let objects = parse_pack(format, &bytes, &self.config.pack_limits)?;
            for object in objects {
                if !retained_oids.contains(object.oid.as_str()) {
                    merged.entry(object.oid.clone()).or_insert(object);
                }
            }
        }
        Ok(merged.into_values().collect())
    }

    async fn collect_excluded_oids(
        &self,
        manifest: &GitRepoManifest,
        haves: &[GitOid],
        verified: &mut VerifiedLayers,
    ) -> Result<BTreeSet<GitOid>, GitLakeError> {
        let mut excluded = BTreeSet::new();
        let mut queue = VecDeque::new();
        for have in haves {
            if manifest.contains_object(have) {
                queue.push_back(have.clone());
            }
        }
        while let Some(oid) = queue.pop_front() {
            if !excluded.insert(oid.clone()) {
                continue;
            }
            let Some((_, entry)) = manifest.find_object(&oid) else {
                continue;
            };
            if entry.kind == GitObjectKind::Blob {
                continue;
            }
            let object = self.fetch_object(manifest, &oid, verified).await?;
            for child in object_children(manifest.hash_format, &object)? {
                if !excluded.contains(&child) && manifest.contains_object(&child) {
                    queue.push_back(child);
                }
            }
        }
        Ok(excluded)
    }

    async fn collect_wanted_objects(
        &self,
        manifest: &GitRepoManifest,
        wants: &[GitOid],
        excluded: &BTreeSet<GitOid>,
        verified: &mut VerifiedLayers,
    ) -> Result<Vec<GitObject>, GitLakeError> {
        let mut visited = excluded.clone();
        let mut queue: VecDeque<GitOid> = wants.iter().cloned().collect();
        let mut needed = Vec::new();
        while let Some(oid) = queue.pop_front() {
            if !visited.insert(oid.clone()) {
                continue;
            }
            let object = self.fetch_object(manifest, &oid, verified).await?;
            for child in object_children(manifest.hash_format, &object)? {
                if !visited.contains(&child) {
                    queue.push_back(child);
                }
            }
            needed.push(object);
        }
        Ok(needed)
    }
}

/// Per-repository `RivetKit` actor serving Git Smart `HTTP` over [`GitRepoService`].
#[derive(Debug)]
pub struct GitRepoActor {
    service: GitRepoService,
}

#[async_trait::async_trait]
impl Actor for GitRepoActor {
    type Input = ();
    type Actions = ();
    type Events = ();
    type ConnParams = ();
    type Action = Raw;

    const CONCURRENT_HTTP_CALLBACKS: bool = true;

    async fn create(ctx: &Ctx<Self>) -> Result<Self> {
        let (scope, repo_id) = parse_repo_actor_key(ctx.key())
            .map_err(|err| anyhow!("invalid git_repo key: {err}"))?;
        let config = GitRepoConfig::new(scope.org_id, scope.environment_id, repo_id);
        let service = GitRepoService::new(blob_store(), config, governance_bridge());
        Ok(Self { service })
    }

    async fn on_fetch_response(
        self: Arc<Self>,
        _ctx: Ctx<Self>,
        mut req: Request,
    ) -> Result<ActorHttpResponse> {
        if let Some(refused) = collect_body(GIT_REPO_ACTOR, &mut req, GIT_MAX_BODY_BYTES).await {
            return Ok(refused.into());
        }
        let method = req.method().clone();
        let path = req.uri().path().to_owned();
        let query = req.uri().query().unwrap_or_default().to_owned();
        let headers = req.headers().clone();
        let response = self
            .service
            .handle_http(&method, &path, &query, &headers, req.body())
            .await;
        Ok(response.into())
    }
}

fn git_subpath(path: &str) -> &str {
    if let Some(tail) = path.strip_prefix("/git/") {
        let mut segments = tail.splitn(4, '/');
        let _org = segments.next();
        let _env = segments.next();
        let _repo = segments.next();
        return segments.next().unwrap_or_default();
    }
    path.trim_start_matches('/')
}

fn git_wire_response(
    status: u16,
    content_type: &str,
    refusal_code: Option<&str>,
    body: Vec<u8>,
) -> Response {
    let mut headers = HashMap::from([
        ("content-type".to_owned(), content_type.to_owned()),
        ("cache-control".to_owned(), "no-cache".to_owned()),
    ]);
    if let Some(code) = refusal_code {
        headers.insert("x-norn-refusal-code".to_owned(), code.to_owned());
    }
    Response::from_parts(status, headers, body).unwrap_or_else(|_err| Response::new(Vec::new()))
}

fn git_error_response(err: &GitLakeError) -> Response {
    let (status, code) = match err {
        GitLakeError::RefConflict { .. } => (409, "git.ref_conflict"),
        GitLakeError::Policy(_) => (403, "git.policy_refused"),
        GitLakeError::MissingObject(_) => (422, "git.missing_object"),
        GitLakeError::InvalidOid(_)
        | GitLakeError::InvalidObject(_)
        | GitLakeError::Zlib(_)
        | GitLakeError::Pack(_)
        | GitLakeError::Protocol(_)
        | GitLakeError::Json(_) => (400, "git.invalid_request"),
        GitLakeError::Manifest(_)
        | GitLakeError::DigestMismatch { .. }
        | GitLakeError::Storage(_) => (500, "git.storage_error"),
    };
    json_refusal_rivet_response(status, code, &err.to_string())
}

fn layer_cache_key(object_path: &str) -> String {
    format!("git-layer:{object_path}")
}

fn validate_repo_segments(config: &GitRepoConfig) -> Result<(), GitLakeError> {
    validate_safe_segment("org_id", &config.org_id)
        .map_err(|err| GitLakeError::Manifest(err.to_string()))?;
    validate_safe_segment("environment_id", &config.environment_id)
        .map_err(|err| GitLakeError::Manifest(err.to_string()))?;
    validate_safe_segment("repo_id", &config.repo_id)
        .map_err(|err| GitLakeError::Manifest(err.to_string()))?;
    Ok(())
}

fn validate_layer_id(layer_id: &str) -> Result<(), GitLakeError> {
    if layer_id.is_empty()
        || !layer_id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
    {
        return Err(GitLakeError::Manifest(format!(
            "invalid pack layer identifier `{layer_id}`"
        )));
    }
    Ok(())
}

fn validate_sha256_hex(label: &str, digest: &str) -> Result<(), GitLakeError> {
    let valid = digest.len() == 64
        && digest
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte));
    if !valid {
        return Err(GitLakeError::Manifest(format!(
            "invalid SHA-256 hex digest in `{label}`"
        )));
    }
    Ok(())
}

fn decode_incoming_pack(
    config: &GitRepoConfig,
    pack_bytes: &[u8],
) -> Result<BTreeMap<GitOid, GitObject>, GitLakeError> {
    if pack_bytes.is_empty() {
        return Ok(BTreeMap::new());
    }
    let objects = parse_pack(config.hash_format, pack_bytes, &config.pack_limits)?;
    Ok(objects
        .into_iter()
        .map(|obj| (obj.oid.clone(), obj))
        .collect())
}

fn ensure_unique_command_refs(commands: &[ReceivePackCommand]) -> Result<(), GitLakeError> {
    let mut seen = BTreeSet::new();
    for cmd in commands {
        if !seen.insert(cmd.ref_name.as_str()) {
            return Err(GitLakeError::Protocol(format!(
                "duplicate ref update in receive-pack: `{}`",
                cmd.ref_name
            )));
        }
    }
    Ok(())
}

fn verify_expected_old_oids(
    manifest: &GitRepoManifest,
    commands: &[ReceivePackCommand],
) -> Result<(), GitLakeError> {
    let zero = GitOid::zero(manifest.hash_format);
    for cmd in commands {
        let actual = if let Some(oid_hex) = manifest.refs.get(&cmd.ref_name) {
            GitOid::parse(manifest.hash_format, oid_hex)?
        } else {
            zero.clone()
        };
        if actual != cmd.old_oid {
            return Err(GitLakeError::RefConflict {
                ref_name: cmd.ref_name.clone(),
                expected: cmd.old_oid.as_str().to_owned(),
                actual: actual.as_str().to_owned(),
            });
        }
    }
    Ok(())
}

fn verify_push_reachability(
    manifest: &GitRepoManifest,
    incoming: &BTreeMap<GitOid, GitObject>,
    commands: &[ReceivePackCommand],
) -> Result<(), GitLakeError> {
    let mut visited = BTreeSet::new();
    let mut queue = VecDeque::new();
    for cmd in commands {
        if !cmd.new_oid.is_zero() {
            queue.push_back(cmd.new_oid.clone());
        }
    }
    while let Some(oid) = queue.pop_front() {
        if !visited.insert(oid.clone()) {
            continue;
        }
        if let Some(object) = incoming.get(&oid) {
            for child in object_children(manifest.hash_format, object)? {
                if !visited.contains(&child) {
                    queue.push_back(child);
                }
            }
        } else if !manifest.contains_object(&oid) {
            return Err(GitLakeError::MissingObject(oid.as_str().to_owned()));
        }
    }
    Ok(())
}

fn build_judgment_request(
    config: &GitRepoConfig,
    actor: &str,
    commands: &[ReceivePackCommand],
) -> PushJudgmentRequest {
    let updates = commands
        .iter()
        .map(|cmd| RefUpdateIntent {
            ref_name: cmd.ref_name.clone(),
            old_oid: cmd.old_oid.clone(),
            new_oid: cmd.new_oid.clone(),
        })
        .collect();
    PushJudgmentRequest {
        org_id: config.org_id.clone(),
        environment_id: config.environment_id.clone(),
        repo_id: config.repo_id.clone(),
        actor: actor.to_owned(),
        updates,
    }
}

fn build_denied_outcome(
    generation: u64,
    commands: &[ReceivePackCommand],
    decision: PushPolicyDecision,
) -> ReceivePackOutcome {
    let reason = decision
        .reason
        .as_deref()
        .or(decision.refusal_code.as_deref())
        .unwrap_or("push refused by policy");
    let ref_results: Vec<(&str, Result<(), &str>)> = commands
        .iter()
        .map(|cmd| (cmd.ref_name.as_str(), Err(reason)))
        .collect();
    let response_bytes = encode_receive_pack_response(Ok(()), &ref_results);
    ReceivePackOutcome {
        applied: false,
        generation,
        layer_id: None,
        updated_refs: Vec::new(),
        decision,
        response_bytes,
    }
}

fn advance_manifest_for_push(
    mut manifest: GitRepoManifest,
    next_gen: u64,
    parent_sha256: Option<String>,
    commands: &[ReceivePackCommand],
    new_layer: Option<PackLayerMeta>,
) -> (GitRepoManifest, Vec<String>) {
    manifest.generation = next_gen;
    manifest.parent_manifest_sha256 = parent_sha256;
    let mut updated_refs = Vec::with_capacity(commands.len());
    for cmd in commands {
        if cmd.new_oid.is_zero() {
            manifest.refs.remove(&cmd.ref_name);
        } else {
            manifest
                .refs
                .insert(cmd.ref_name.clone(), cmd.new_oid.as_str().to_owned());
        }
        updated_refs.push(cmd.ref_name.clone());
    }
    if let Some(meta) = new_layer {
        manifest.layers.push(meta);
    }
    (manifest, updated_refs)
}

fn object_children(format: GitHashFormat, object: &GitObject) -> Result<Vec<GitOid>, GitLakeError> {
    match object.kind {
        GitObjectKind::Blob => Ok(Vec::new()),
        GitObjectKind::Commit => {
            let (tree, parents) = parse_commit_parents_and_tree(&object.body);
            let Some(tree_oid) = tree else {
                return Err(GitLakeError::InvalidObject(format!(
                    "commit {} missing root tree header",
                    object.oid
                )));
            };
            let mut out = Vec::with_capacity(parents.len().saturating_add(1));
            out.push(tree_oid);
            out.extend(parents);
            Ok(out)
        }
        GitObjectKind::Tree => parse_tree_children(format, &object.body),
        GitObjectKind::Tag => {
            let Some(target) = parse_tag_target(&object.body) else {
                return Err(GitLakeError::InvalidObject(format!(
                    "tag {} missing target object header",
                    object.oid
                )));
            };
            Ok(vec![target])
        }
    }
}
