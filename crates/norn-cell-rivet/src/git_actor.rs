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
    BlobError, BlockKey, DisaggregatedBlobStore, DisposableByteCache, ObjectVersion, blob_store,
    json_refusal_rivet_response, json_rivet_response, parse_repo_actor_key, validate_safe_segment,
};

type VerifiedLayers = BTreeMap<BlockKey, Option<Arc<[u8]>>>;

#[doc = "`pub const GIT_REPO_ACTOR: &str`"]
pub const GIT_REPO_ACTOR: &str = "git_repo";
#[doc = "`pub const GIT_DEFAULT_CACHE_BYTES: u64`"]
pub const GIT_DEFAULT_CACHE_BYTES: u64 = 67_108_864;
#[doc = "`pub const GIT_MAX_BODY_BYTES: usize`"]
pub const GIT_MAX_BODY_BYTES: usize = 33_554_432;
#[doc = "`pub const GIT_GOVERNANCE_ACTION: &str`"]
pub const GIT_GOVERNANCE_ACTION: &str = "code.judge_git_push";

#[must_use]
#[doc = "`pub fn git_repo_key(scope: &CellScope, repo_id: &str) -> String`"]
pub fn git_repo_key(scope: &CellScope, repo_id: &str) -> String {
    format!("{}/{}/{repo_id}", scope.org_id, scope.environment_id)
}

#[async_trait::async_trait]
#[doc = "`pub trait CellGovernanceBridge: Send + Sync + fmt::Debug`"]
pub trait CellGovernanceBridge: Send + Sync + fmt::Debug {
    #[doc = "`async fn publication_guard(&self, scope: &CellScope, req: &PushJudgmentRequest, forced: &BTreeSet<String>, auth_headers: &HeaderMap) -> Result<Box<dyn Send>, String>`\n\n# Errors\n\n`Result<Box<dyn Send>, String>`"]
    async fn publication_guard(
        &self,
        scope: &CellScope,
        req: &PushJudgmentRequest,
        forced: &BTreeSet<String>,
        auth_headers: &HeaderMap,
    ) -> Result<Box<dyn Send>, String>;

    #[doc = "`async fn judge_git_push(&self, scope: &CellScope, req: &PushJudgmentRequest, forced: &BTreeSet<String>, auth_headers: &HeaderMap) -> Result<PushPolicyDecision, String>`\n\n# Errors\n\n`Result<PushPolicyDecision, String>`"]
    async fn judge_git_push(
        &self,
        scope: &CellScope,
        req: &PushJudgmentRequest,
        forced: &BTreeSet<String>,
        auth_headers: &HeaderMap,
    ) -> Result<PushPolicyDecision, String>;
}

#[derive(Debug, Default, Clone, Copy)]
#[doc = "`pub struct FailClosedGovernanceBridge`"]
pub struct FailClosedGovernanceBridge;

#[async_trait::async_trait]
impl CellGovernanceBridge for FailClosedGovernanceBridge {
    async fn publication_guard(
        &self,
        _scope: &CellScope,
        _req: &PushJudgmentRequest,
        _forced: &BTreeSet<String>,
        _auth_headers: &HeaderMap,
    ) -> Result<Box<dyn Send>, String> {
        Err("cell governance unavailable".to_owned())
    }

    async fn judge_git_push(
        &self,
        _scope: &CellScope,
        _req: &PushJudgmentRequest,
        _forced: &std::collections::BTreeSet<String>,
        _auth_headers: &HeaderMap,
    ) -> Result<PushPolicyDecision, String> {
        Ok(PushPolicyDecision::deny(
            "governance.unconfigured",
            "cell governance bridge is not configured",
        ))
    }
}

#[derive(Debug, Clone)]
#[doc = "`pub struct RivetCellGovernanceBridge`"]
pub struct RivetCellGovernanceBridge {
    client: Client,
}

impl RivetCellGovernanceBridge {
    #[must_use]
    #[doc = "`pub const fn new(client: Client) -> Self`"]
    pub const fn new(client: Client) -> Self {
        Self { client }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Binding {
    ref_name: String,
    rule: String,
    pr: Option<String>,
}

struct Judgment {
    action: &'static str,
    payload: Value,
}

fn judgments(
    req: &PushJudgmentRequest,
    forced: &BTreeSet<String>,
    headers: &HeaderMap,
) -> Result<Vec<Judgment>, String> {
    let mut values = headers.get_all("x-norn-git-bindings").iter();
    let raw = values.next().ok_or("missing Git bindings")?;
    let bindings: Vec<Binding> =
        serde_json::from_slice(raw.as_bytes()).map_err(|_err| "invalid Git bindings")?;
    if values.next().is_some() || bindings.len() != req.updates.len() || bindings.is_empty() {
        return Err("ambiguous Git bindings".to_owned());
    }
    let mut by_ref: BTreeMap<_, _> = bindings
        .into_iter()
        .map(|b| (b.ref_name.clone(), b))
        .collect();
    let mut plans = Vec::with_capacity(req.updates.len());
    for update in &req.updates {
        let binding = by_ref
            .remove(&update.ref_name)
            .ok_or("missing branch rule")?;
        if binding.rule.trim().is_empty()
            || binding.pr.as_ref().is_some_and(|pr| pr.trim().is_empty())
        {
            return Err("blank Git binding".to_owned());
        }
        let receipt = norn_api::http_server::generate_random_hex_token()?;
        let mut ids = BTreeMap::from([
            ("repo", req.repo_id.as_str()),
            ("rule", binding.rule.as_str()),
            ("receipt", receipt.as_str()),
        ]);
        let action = if let Some(pr) = binding.pr.as_deref() {
            ids.insert("pr", pr);
            GIT_GOVERNANCE_ACTION
        } else {
            "code.judge_direct_git_push"
        };
        let payload = json!({
            "actionId":action,"ids":ids,"idempotencyKey":receipt,
            "input":{
                "receipt_id":receipt,"ref_name":update.ref_name,
                "old_oid":update.old_oid,"new_oid":update.new_oid,
                "is_force_push":forced.contains(&update.ref_name),"reason":"git-receive-pack"
            }
        });
        plans.push(Judgment { action, payload });
    }
    Ok(plans)
}

impl Judgment {
    fn matches(&self, doc: &Value, actor: &str) -> bool {
        let Some(row) = doc.pointer("/output/receipt") else {
            return false;
        };
        let Some(input) = self.payload.get("input") else {
            return false;
        };
        row.get("actor_id").and_then(Value::as_str) == Some(actor)
            && row.get("id") == input.get("receipt_id")
            && ["ref_name", "old_oid", "new_oid"]
                .iter()
                .all(|key| row.get(*key) == input.get(*key))
            && row.get("pull_request_id").filter(|id| !id.is_null())
                == self.payload.pointer("/ids/pr")
    }
}

#[async_trait::async_trait]
impl CellGovernanceBridge for RivetCellGovernanceBridge {
    async fn publication_guard(
        &self,
        scope: &CellScope,
        req: &PushJudgmentRequest,
        forced: &BTreeSet<String>,
        auth_headers: &HeaderMap,
    ) -> Result<Box<dyn Send>, String> {
        let target = crate::router::RouteTarget::GitRepo {
            scope: scope.clone(),
            repo_id: req.repo_id.clone(),
        };
        let uri = format!(
            "/git/{}/{}/{}/git-receive-pack",
            scope.org_id, scope.environment_id, req.repo_id
        )
        .parse()
        .map_err(|_err| "invalid Git route")?;
        let actor = crate::access::authorize(&target, &Method::POST, &uri, auth_headers)
            .await
            .filter(|actor| actor.user_id == req.actor)
            .ok_or("Git principal unavailable")?;
        let plans = judgments(req, forced, auth_headers)?;
        let query = format!(
            "orgId={}&environmentId={}",
            scope.org_id, scope.environment_id
        );
        let guard = crate::thread::lock_for_publication(scope, move |runtime| {
            plans.iter().all(|plan| {
                let request = norn_api::HttpRequest {
                    method: "POST".to_owned(),
                    path: format!("/v2/actions/{}/preflight", plan.action),
                    query: query.clone(),
                    headers: BTreeMap::new(),
                    body: plan.payload.to_string(),
                };
                let response = runtime.dispatch(&request, Some(&actor));
                response.status == 200
                    && serde_json::from_str::<Value>(&response.body)
                        .is_ok_and(|doc| doc == json!({"ok":true}))
            })
        })
        .await
        .ok_or("local cell unavailable or push policy changed")?;
        Ok(Box::new(guard))
    }

    async fn judge_git_push(
        &self,
        scope: &CellScope,
        req: &PushJudgmentRequest,
        forced: &BTreeSet<String>,
        auth_headers: &HeaderMap,
    ) -> Result<PushPolicyDecision, String> {
        if !crate::router::scope_part(&scope.org_id, 128)
            || !crate::router::scope_part(&scope.environment_id, 64)
            || scope.org_id != req.org_id
            || scope.environment_id != req.environment_id
        {
            return Err("invalid Git actor scope".to_owned());
        }
        let plans = judgments(req, forced, auth_headers)?;
        let handle = self
            .client
            .get_or_create(
                CELL_ACTOR,
                vec![cell_key(scope)],
                GetOrCreateOptions::default(),
            )
            .map_err(|_err| "cell actor unavailable")?;
        let headers = build_governance_headers(auth_headers, scope);
        let mut last = None;
        for suffix in ["/preflight", ""] {
            for plan in &plans {
                let path = format!(
                    "/v2/actions/{}{suffix}?orgId={}&environmentId={}",
                    plan.action, scope.org_id, scope.environment_id
                );
                let payload =
                    serde_json::to_string(&plan.payload).map_err(|_err| "invalid judgment")?;
                let response = handle
                    .fetch(&path, Method::POST, headers.clone(), Some(payload.into()))
                    .await
                    .map_err(|_err| "cell judgment unavailable")?;
                let status = response.status();
                let body = response
                    .bytes()
                    .await
                    .map_err(|_err| "incomplete cell judgment")?;
                let doc: Value =
                    serde_json::from_slice(&body).map_err(|_err| "invalid cell judgment")?;
                if !suffix.is_empty() {
                    if status != StatusCode::OK || doc != json!({"ok":true}) {
                        return Ok(PushPolicyDecision::deny(
                            "governance.preflight",
                            "push preflight refused",
                        ));
                    }
                    continue;
                }
                let decision = parse_governance_action_response(status, &body);
                if !decision.allowed {
                    return Ok(decision);
                }
                if !plan.matches(&doc, &req.actor) {
                    return Err("push receipt mismatch".to_owned());
                }
                last = Some(decision);
            }
        }
        last.ok_or_else(|| "missing push receipt".to_owned())
    }
}

#[must_use]
#[doc = "`pub fn parse_governance_action_response(status: StatusCode, body: &[u8]) -> PushPolicyDecision`"]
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

    if doc.pointer("/output/allowed") == Some(&Value::Bool(false)) {
        return PushPolicyDecision::deny(
            extract_str(&doc, &["/output/refusalCode", "/output/code"])
                .unwrap_or("governance.denied"),
            extract_str(&doc, &["/output/reason"]).unwrap_or("push denied"),
        );
    }
    if doc.get("ok") == Some(&Value::Bool(true))
        && doc.get("allowed").is_none()
        && doc.pointer("/output/allowed").is_none()
        && extract_str(&doc, &["/output/receipt/verdict"]) == Some("allowed")
        && let Some(hash) = extract_str(&doc, &["/receiptHash"])
    {
        return PushPolicyDecision::allow(Some(hash.to_owned()));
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

pub(crate) fn build_governance_headers(auth_headers: &HeaderMap, scope: &CellScope) -> HeaderMap {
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

#[doc = "`pub fn install_governance_bridge(bridge: Arc<dyn CellGovernanceBridge>)`"]
pub fn install_governance_bridge(bridge: Arc<dyn CellGovernanceBridge>) {
    let _installed = GOVERNANCE_BRIDGE.set(bridge);
}

#[must_use]
#[doc = "`pub fn governance_bridge() -> Arc<dyn CellGovernanceBridge>`"]
pub fn governance_bridge() -> Arc<dyn CellGovernanceBridge> {
    Arc::clone(GOVERNANCE_BRIDGE.get_or_init(|| Arc::new(FailClosedGovernanceBridge)))
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[doc = "`pub struct GitRepoConfig`"]
pub struct GitRepoConfig {
    #[doc = "`pub org_id: String`"]
    pub org_id: String,
    #[doc = "`pub environment_id: String`"]
    pub environment_id: String,
    #[doc = "`pub repo_id: String`"]
    pub repo_id: String,
    #[doc = "`pub hash_format: GitHashFormat`"]
    pub hash_format: GitHashFormat,
    #[doc = "`pub head_ref: String`"]
    pub head_ref: String,
    #[doc = "`pub pack_limits: PackLimits`"]
    pub pack_limits: PackLimits,
    #[doc = "`pub cache_max_bytes: u64`"]
    pub cache_max_bytes: u64,
}

impl GitRepoConfig {
    #[must_use]
    #[doc = "`pub fn new(org_id: impl Into<String>, environment_id: impl Into<String>, repo_id: impl Into<String>) -> Self`"]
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

    #[must_use]
    #[doc = "`pub const fn with_hash_format(mut self, hash_format: GitHashFormat) -> Self`"]
    pub const fn with_hash_format(mut self, hash_format: GitHashFormat) -> Self {
        self.hash_format = hash_format;
        self
    }

    #[must_use]
    #[doc = "`pub fn with_head_ref(mut self, head_ref: impl Into<String>) -> Self`"]
    pub fn with_head_ref(mut self, head_ref: impl Into<String>) -> Self {
        self.head_ref = head_ref.into();
        self
    }

    #[must_use]
    #[doc = "`pub const fn with_cache_max_bytes(mut self, cache_max_bytes: u64) -> Self`"]
    pub const fn with_cache_max_bytes(mut self, cache_max_bytes: u64) -> Self {
        self.cache_max_bytes = cache_max_bytes;
        self
    }

    #[must_use]
    #[doc = "`pub fn scope(&self) -> CellScope`"]
    pub fn scope(&self) -> CellScope {
        CellScope {
            org_id: self.org_id.clone(),
            environment_id: self.environment_id.clone(),
        }
    }
}

#[derive(Debug)]
#[doc = "`pub struct GitRepoService`"]
pub struct GitRepoService {
    store: Arc<dyn DisaggregatedBlobStore>,
    config: GitRepoConfig,
    cache: DisposableByteCache,
    governance: Arc<dyn CellGovernanceBridge>,
}

impl GitRepoService {
    #[must_use]
    #[doc = "`pub fn new(store: Arc<dyn DisaggregatedBlobStore>, config: GitRepoConfig, governance: Arc<dyn CellGovernanceBridge>) -> Self`"]
    pub fn new(
        store: Arc<dyn DisaggregatedBlobStore>,
        config: GitRepoConfig,
        governance: Arc<dyn CellGovernanceBridge>,
    ) -> Self {
        let scope = config.scope();
        let backend = store.storage_scope(&format!(
            "git/{}/manifest.json",
            git_repo_key(&scope, &config.repo_id)
        ));
        let cache = DisposableByteCache::scoped(
            GIT_REPO_ACTOR,
            &scope,
            &config.repo_id,
            backend,
            config.cache_max_bytes,
        );
        Self {
            store,
            config,
            cache,
            governance,
        }
    }

    #[must_use]
    #[doc = "`pub const fn cache(&self) -> &DisposableByteCache`"]
    pub const fn cache(&self) -> &DisposableByteCache {
        &self.cache
    }

    #[must_use]
    #[doc = "`pub const fn config(&self) -> &GitRepoConfig`"]
    pub const fn config(&self) -> &GitRepoConfig {
        &self.config
    }

    #[doc = "`pub fn manifest_key(&self) -> Result<String, GitLakeError>`\n\n# Errors\n\n`Result<String, GitLakeError>`"]
    pub fn manifest_key(&self) -> Result<String, GitLakeError> {
        validate_repo_segments(&self.config)?;
        Ok(format!(
            "git/{}/{}/{}/manifest.json",
            self.config.org_id, self.config.environment_id, self.config.repo_id
        ))
    }

    #[doc = "`pub fn layer_key(&self, level: u8, layer_id: &str) -> Result<String, GitLakeError>`\n\n# Errors\n\n`Result<String, GitLakeError>`"]
    pub fn layer_key(&self, level: u8, layer_id: &str) -> Result<String, GitLakeError> {
        validate_repo_segments(&self.config)?;
        validate_layer_id(layer_id)?;
        Ok(format!(
            "git/{}/{}/{}/layers/L{level}/{layer_id}.pack",
            self.config.org_id, self.config.environment_id, self.config.repo_id
        ))
    }

    #[doc = "`pub async fn load_manifest(&self) -> Result<GitRepoManifest, GitLakeError>`\n\n# Errors\n\n`Result<GitRepoManifest, GitLakeError>`"]
    pub async fn load_manifest(&self) -> Result<GitRepoManifest, GitLakeError> {
        let (manifest, _, _) = self.load_manifest_with_version().await?;
        Ok(manifest)
    }

    #[doc = "`pub async fn info_refs(&self, service: GitService) -> Result<Vec<u8>, GitLakeError>`\n\n# Errors\n\n`Result<Vec<u8>, GitLakeError>`"]
    pub async fn info_refs(&self, service: GitService) -> Result<Vec<u8>, GitLakeError> {
        let manifest = self.load_manifest().await?;
        let mut refs = manifest.parsed_refs()?;
        if let Some(head_oid) = refs.get(&manifest.head_ref).cloned() {
            refs.insert("HEAD".to_owned(), head_oid);
        }
        Ok(advertise_refs(service, manifest.hash_format, &refs))
    }

    fn coordination(&self) -> Result<Arc<crate::blob_store::StorageScope>, GitLakeError> {
        Ok(self.store.storage_scope(&self.manifest_key()?))
    }

    async fn recover_layers(&self, manifest: &GitRepoManifest) -> Result<(), GitLakeError> {
        let live = manifest
            .layers
            .iter()
            .map(|layer| layer.object_path.clone())
            .collect();
        crate::blob_store::finish_cleanup(self.store.as_ref(), &self.manifest_key()?, &live)
            .await
            .map_err(|err| GitLakeError::Storage(err.to_string()))
    }

    #[doc = "`pub async fn receive_pack(&self, actor: &str, body: &[u8], auth_headers: &HeaderMap) -> Result<ReceivePackOutcome, GitLakeError>`\n\n# Errors\n\n`Result<ReceivePackOutcome, GitLakeError>`"]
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

        let coordination = self.coordination()?;
        let _writer = coordination.gate.write().await;
        let mut incoming = decode_incoming_pack(&self.config, &req.pack_bytes)?;
        let (current, cas_version, parent_sha256) = self.load_manifest_with_version().await?;
        verify_expected_old_oids(&current, &req.commands)?;
        check_ref_namespace(&current, &req.commands)?;
        verify_push_reachability(&current, &mut incoming, &req.commands)?;

        let scope = self.config.scope();
        let mut forced = BTreeSet::new();
        let mut verified = VerifiedLayers::new();
        for cmd in &req.commands {
            if self
                .rewrites_history(&current, &incoming, cmd, &mut verified)
                .await?
            {
                forced.insert(cmd.ref_name.clone());
            }
        }
        let judgment_req = build_judgment_request(&self.config, actor, &req.commands);
        let decision = match self
            .governance
            .judge_git_push(&scope, &judgment_req, &forced, auth_headers)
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
        let _publication = match self
            .governance
            .publication_guard(&scope, &judgment_req, &forced, auth_headers)
            .await
        {
            Ok(guard) => guard,
            Err(reason) => {
                return Ok(build_denied_outcome(
                    current.generation,
                    &req.commands,
                    PushPolicyDecision::deny("governance.publication_refused", reason),
                ));
            }
        };
        self.recover_layers(&current).await?;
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

    #[doc = "`pub async fn upload_pack(&self, body: &[u8]) -> Result<Vec<u8>, GitLakeError>`\n\n# Errors\n\n`Result<Vec<u8>, GitLakeError>`"]
    pub async fn upload_pack(&self, body: &[u8]) -> Result<Vec<u8>, GitLakeError> {
        let coordination = self.coordination()?;
        let _reader = coordination.gate.read().await;
        let req = parse_upload_pack_request(self.config.hash_format, body)?;
        let manifest = self.load_manifest().await?;
        for want in &req.wants {
            if !manifest.contains_object(want) {
                return Err(GitLakeError::MissingObject(want.as_str().to_owned()));
            }
        }

        if !req.done {
            return norn_cell::git_lake::pktline::encode_pkt_line(b"NAK\n");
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

    #[doc = "`pub async fn compact(&self, min_l0_layers: usize) -> Result<Option<CompactionOutcome>, GitLakeError>`\n\n# Errors\n\n`Result<Option<CompactionOutcome>, GitLakeError>`"]
    pub async fn compact(
        &self,
        min_l0_layers: usize,
    ) -> Result<Option<CompactionOutcome>, GitLakeError> {
        let coordination = self.coordination()?;
        let _writer = coordination.gate.write().await;
        let (manifest, cas_version, parent_sha256) = self.load_manifest_with_version().await?;
        self.recover_layers(&manifest).await?;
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

        if let Err(err) = self.recover_layers(&next_manifest).await {
            tracing::warn!(error=%err,"pack cleanup pending");
        }
        Ok(Some(outcome))
    }

    async fn handle_http(
        &self,
        actor: &str,
        method: &Method,
        path: &str,
        query: &str,
        headers: &HeaderMap,
        body: &[u8],
    ) -> Response {
        let suffix = git_subpath(path);
        match (method.as_str(), suffix) {
            ("GET", "info/refs") => self.handle_info_refs_http(query).await,
            ("POST", "git-receive-pack") => {
                self.handle_receive_pack_http(actor, headers, body).await
            }
            ("POST", "git-upload-pack") => self.handle_upload_pack_http(headers, body).await,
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

    async fn handle_receive_pack_http(
        &self,
        actor: &str,
        headers: &HeaderMap,
        body: &[u8],
    ) -> Response {
        if body == b"0000" {
            return git_wire_response(
                200,
                GitService::ReceivePack.result_content_type(),
                None,
                Vec::new(),
            );
        }
        match self.receive_pack(actor, body, headers).await {
            Ok(outcome) if outcome.applied => git_wire_response(
                200,
                GitService::ReceivePack.result_content_type(),
                None,
                outcome.response_bytes,
            ),
            Ok(outcome) => git_wire_response(
                200,
                GitService::ReceivePack.result_content_type(),
                outcome.decision.refusal_code.as_deref(),
                outcome.response_bytes,
            ),
            Err(err) => git_error_response(&err),
        }
    }

    async fn handle_upload_pack_http(&self, headers: &HeaderMap, body: &[u8]) -> Response {
        use std::io::Read as _;
        let mut decoded = Vec::new();
        let mut encodings = headers.get_all("content-encoding").iter();
        let payload = match (encodings.next(), encodings.next()) {
            (None, None) => body,
            (Some(value), None) if value.as_bytes().eq_ignore_ascii_case(b"identity") => body,
            (Some(value), None) if value.as_bytes().eq_ignore_ascii_case(b"gzip") => {
                let mut stream = flate2::read::MultiGzDecoder::new(body).take(
                    u64::try_from(GIT_MAX_BODY_BYTES)
                        .unwrap_or(u64::MAX)
                        .saturating_add(1),
                );
                if stream.read_to_end(&mut decoded).is_err() {
                    return json_refusal_rivet_response(
                        400,
                        "git.invalid_gzip",
                        "invalid gzip request",
                    );
                }
                if decoded.len() > GIT_MAX_BODY_BYTES {
                    return json_refusal_rivet_response(
                        413,
                        "git.request_too_large",
                        "upload-pack exceeds limit",
                    );
                }
                decoded.as_slice()
            }
            _ => {
                return json_refusal_rivet_response(
                    415,
                    "git.unsupported_encoding",
                    "unsupported content encoding",
                );
            }
        };
        match self.upload_pack(payload).await {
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
        let mut pending = vec![object_path.clone()];
        if level == 1 {
            pending.extend(
                self.load_manifest()
                    .await?
                    .layers
                    .into_iter()
                    .filter(|layer| layer.level == 0)
                    .map(|layer| layer.object_path),
            );
        }
        crate::blob_store::plan_cleanup(self.store.as_ref(), &self.manifest_key()?, &pending)
            .await
            .map_err(|err| GitLakeError::Storage(err.to_string()))?;
        self.publish_immutable_layer(&object_path, &built.pack_bytes, &built.pack_sha256)
            .await?;
        let total_bytes = u64::try_from(built.pack_bytes.len())
            .map_err(|_err| GitLakeError::Pack("pack layer length exceeds u64".to_owned()))?;
        let cache_key = BlockKey::range(&object_path, 0, total_bytes, &built.pack_sha256);
        self.cache
            .put_block_verified(cache_key, &built.pack_bytes)
            .map_err(|err| GitLakeError::Storage(err.to_string()))?;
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

    async fn fetch_verified_layer(&self, layer: &PackLayerMeta) -> Result<Arc<[u8]>, GitLakeError> {
        let key = self.resolve_layer_key(layer)?;
        let cache_key = BlockKey::range(&key, 0, layer.total_bytes, &layer.whole_sha256);
        if let Some(cached) = self.cache.shared_verified(&cache_key) {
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
        if u64::try_from(bytes.len()) != Ok(layer.total_bytes) {
            return Err(GitLakeError::Manifest(
                "pack layer length mismatch".to_owned(),
            ));
        }
        let bytes = Arc::<[u8]>::from(bytes);
        self.cache.insert(cache_key, Arc::clone(&bytes));
        Ok(bytes)
    }

    async fn rewrites_history(
        &self,
        manifest: &GitRepoManifest,
        incoming: &BTreeMap<GitOid, GitObject>,
        cmd: &ReceivePackCommand,
        verified: &mut VerifiedLayers,
    ) -> Result<bool, GitLakeError> {
        if cmd.old_oid.is_zero() {
            return Ok(false);
        }
        if cmd.new_oid.is_zero() || !cmd.ref_name.starts_with("refs/heads/") {
            return Ok(true);
        }
        let mut queue = VecDeque::from([cmd.new_oid.clone()]);
        let mut seen = BTreeSet::new();
        while let Some(oid) = queue.pop_front() {
            if oid == cmd.old_oid {
                return Ok(false);
            }
            if !seen.insert(oid.clone()) {
                continue;
            }
            if seen.len() > 100_000 {
                return Err(GitLakeError::Protocol(
                    "ancestry traversal limit exceeded".to_owned(),
                ));
            }
            let stored;
            let object = if let Some(obj) = incoming.get(&oid) {
                obj
            } else {
                stored = self.fetch_object(manifest, &oid, verified).await?;
                &stored
            };
            if object.kind != GitObjectKind::Commit {
                return Err(GitLakeError::InvalidObject(
                    "branch target must be a commit".to_owned(),
                ));
            }
            queue.extend(parse_commit_parents_and_tree(&object.body).1);
        }
        Ok(true)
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
        let cached = verified
            .entry(BlockKey::range(
                &key,
                0,
                layer.total_bytes,
                &layer.whole_sha256,
            ))
            .or_insert_with_key(|block| self.cache.shared_verified(block));
        let fetched;
        let entry_bytes = if let Some(cached_layer) = cached.as_ref()
            && let Ok(start) = usize::try_from(entry.offset)
            && let Ok(len) = usize::try_from(entry.encoded_len)
            && let Some(end) = start.checked_add(len)
            && let Some(slice) = cached_layer.get(start..end)
        {
            slice
        } else {
            let end = entry
                .offset
                .checked_add(entry.encoded_len)
                .ok_or_else(|| GitLakeError::Pack("pack object range end overflow".to_owned()))?;
            fetched = self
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
            fetched.as_slice()
        };

        decode_single_pack_entry(
            manifest.hash_format,
            entry_bytes,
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

#[derive(Debug)]
#[doc = "`pub struct GitRepoActor`"]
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
        let service = GitRepoService::new(blob_store()?, config, governance_bridge());
        Ok(Self { service })
    }

    async fn on_fetch_response(
        self: Arc<Self>,
        _ctx: Ctx<Self>,
        mut req: Request,
    ) -> Result<ActorHttpResponse> {
        let target = crate::router::RouteTarget::GitRepo {
            scope: self.service.config.scope(),
            repo_id: self.service.config.repo_id.clone(),
        };
        let actor = match crate::access::admit(&target, &mut req, GIT_MAX_BODY_BYTES).await {
            Ok(actor) => actor,
            Err(refused) => return Ok((*refused).into()),
        };
        let method = req.method().clone();
        let path = req.uri().path().to_owned();
        let query = req.uri().query().unwrap_or_default().to_owned();
        let headers = req.headers().clone();
        let response = self
            .service
            .handle_http(&actor.user_id, &method, &path, &query, &headers, req.body())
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

fn check_ref_namespace(
    manifest: &GitRepoManifest,
    commands: &[ReceivePackCommand],
) -> Result<(), GitLakeError> {
    let mut names: BTreeSet<_> = manifest.refs.keys().map(String::as_str).collect();
    for cmd in commands {
        if cmd.new_oid.is_zero() {
            names.remove(cmd.ref_name.as_str());
        } else {
            names.insert(cmd.ref_name.as_str());
        }
    }
    for name in &names {
        for (i, _) in name.match_indices('/') {
            if name.get(..i).is_some_and(|parent| names.contains(parent)) {
                return Err(GitLakeError::Protocol(format!(
                    "conflicting ref namespace: {name}"
                )));
            }
        }
    }
    Ok(())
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
    incoming: &mut BTreeMap<GitOid, GitObject>,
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
    incoming.retain(|oid, _object| visited.contains(oid));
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
