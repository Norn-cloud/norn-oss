use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use anyhow::{Result, anyhow};
use norn_api::scope::CellScope;
use norn_cell::search::manifest::{MANIFEST_FORMAT, SearchManifest, SegmentManifestEntry};
use norn_cell::search::scoring::{
    AuthorizedCorpus, Bm25Outcome, Bm25WandPlanner, PostingBlockRef, canonical_query_terms,
    extract_snippet, rrf_fuse, score_bm25_exhaustive, score_vectors_exact, term_bucket,
    trigram_candidates, validate_and_prepare_vector, verify_trigram_matches,
};
use norn_cell::search::segment::{
    BlockKind, DocMetaBlock, DocStoreBlock, EncodedSegment, FilterColBlock, PostingBlock,
    PostingBlockSummary, PostingDirBlock, SEGMENT_PREFIX_LEN, SegmentBuildConfig, SegmentBuilder,
    SegmentToc, StoredDocFields, TrigramBlock, VectorBlock, doc_meta_label, doc_store_label,
    filter_col_label, posting_dir_label, sha256_hex, trigram_label,
};
use norn_cell::search::types::{
    AnalyzerPin, EmbeddingPin, FilterPredicate, SearchDocument, SearchError, SearchHit, SearchMode,
    SearchQuery, SearchResponse, VisibilitySet,
};
use norn_cell::search::{LiveDocRef, extract_trigrams, selects_live_revision};
use rivetkit::action::Raw;
use rivetkit::{Actor, ActorHttpResponse, Ctx, Request, Response};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::blob_store::{
    BlobError, BlockKey, DisaggregatedBlobStore, DisposableByteCache, ObjectVersion, blob_store,
    json_refusal_rivet_response, json_rivet_response, parse_tenant_actor_key, validate_blob_key,
    validate_safe_segment,
};
use crate::search_follow::{Behind, Turns, whole};

const CATCHING_UP: &str =
    "the search index is catching up with the latest saves; send the request again";
#[doc = "`pub const SEARCH_ACTOR: &str`"]
pub const SEARCH_ACTOR: &str = "search";
#[doc = "`pub const SEARCH_DEFAULT_CACHE_BYTES: u64`"]
pub const SEARCH_DEFAULT_CACHE_BYTES: u64 = 67_108_864;
#[doc = "`pub const SEARCH_MAX_BODY_BYTES: usize`"]
pub const SEARCH_MAX_BODY_BYTES: usize = 33_554_432;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[doc = "`pub struct SearchTombstone`"]
pub struct SearchTombstone {
    #[doc = "`pub object_type: String`"]
    pub object_type: String,
    #[doc = "`pub object_id: String`"]
    pub object_id: String,
    #[doc = "`pub version: u64`"]
    pub version: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[doc = "`pub struct SearchIndexRequest`"]
pub struct SearchIndexRequest {
    #[doc = "`pub world: String`"]
    pub world: String,
    #[doc = "`pub frontier_commit_seq: u64`"]
    pub frontier_commit_seq: u64,
    #[doc = "`pub policy_hash: String`"]
    pub policy_hash: String,
    #[doc = "`pub segment_id: String`"]
    pub segment_id: String,
    #[serde(default)]
    #[doc = "`pub analyzer: Option<AnalyzerPin>`"]
    pub analyzer: Option<AnalyzerPin>,
    #[serde(default)]
    #[doc = "`pub embedding: Option<EmbeddingPin>`"]
    pub embedding: Option<EmbeddingPin>,
    #[serde(default)]
    #[doc = "`pub build_config: Option<SegmentBuildConfig>`"]
    pub build_config: Option<SegmentBuildConfig>,
    #[serde(default)]
    #[doc = "`pub documents: Vec<SearchDocument>`"]
    pub documents: Vec<SearchDocument>,
    #[serde(default)]
    #[doc = "`pub tombstones: Vec<SearchTombstone>`"]
    pub tombstones: Vec<SearchTombstone>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[doc = "`pub struct SearchIndexResponse`"]
pub struct SearchIndexResponse {
    #[doc = "`pub generation: u64`"]
    pub generation: u64,
    #[doc = "`pub manifest_sha256: String`"]
    pub manifest_sha256: String,
    #[doc = "`pub segment: SegmentManifestEntry`"]
    pub segment: SegmentManifestEntry,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[doc = "`pub struct FieldVisibilityMask`"]
pub struct FieldVisibilityMask {
    #[doc = "`pub object_type: String`"]
    pub object_type: String,
    #[doc = "`pub object_id: String`"]
    pub object_id: String,
    #[doc = "`pub fields: Vec<String>`"]
    pub fields: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[doc = "`pub struct SearchQueryRequest`"]
pub struct SearchQueryRequest {
    #[doc = "`pub query: SearchQuery`"]
    pub query: SearchQuery,
    #[serde(skip_deserializing)]
    #[doc = "`pub visibility: Vec<(String, String)>`"]
    pub visibility: Vec<(String, String)>,
    #[serde(skip_deserializing)]
    #[doc = "`pub field_masks: Vec<FieldVisibilityMask>`"]
    pub field_masks: Vec<FieldVisibilityMask>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[doc = "`pub struct SearchCompactRequest`"]
pub struct SearchCompactRequest {
    #[serde(default)]
    #[doc = "`pub compacted_segment_id: Option<String>`"]
    pub compacted_segment_id: Option<String>,
    #[serde(default)]
    #[doc = "`pub build_config: Option<SegmentBuildConfig>`"]
    pub build_config: Option<SegmentBuildConfig>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[doc = "`pub struct SearchCompactResponse`"]
pub struct SearchCompactResponse {
    #[doc = "`pub generation: u64`"]
    pub generation: u64,
    #[doc = "`pub manifest_sha256: String`"]
    pub manifest_sha256: String,
    #[doc = "`pub segment_count: usize`"]
    pub segment_count: usize,
    #[doc = "`pub live_doc_count: u64`"]
    pub live_doc_count: u64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[doc = "`pub struct SearchServiceStats`"]
pub struct SearchServiceStats {
    #[doc = "`pub remote_gets: u64`"]
    pub remote_gets: u64,
    #[doc = "`pub remote_bytes: u64`"]
    pub remote_bytes: u64,
    #[doc = "`pub cache_hits: u64`"]
    pub cache_hits: u64,
    #[doc = "`pub cache_misses: u64`"]
    pub cache_misses: u64,
    #[doc = "`pub blocks_fetched: u64`"]
    pub blocks_fetched: u64,
    #[doc = "`pub blocks_skipped_wand: u64`"]
    pub blocks_skipped_wand: u64,
    #[doc = "`pub corrupt_rejections: u64`"]
    pub corrupt_rejections: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[doc = "`pub struct LoadedSearchManifest`"]
pub struct LoadedSearchManifest {
    #[doc = "`pub manifest: SearchManifest`"]
    pub manifest: SearchManifest,
    #[doc = "`pub version: ObjectVersion`"]
    pub version: ObjectVersion,
    #[doc = "`pub sha256: String`"]
    pub sha256: String,
}

#[derive(Debug)]
#[doc = "`pub struct SearchActorService`"]
pub struct SearchActorService {
    store: Arc<dyn DisaggregatedBlobStore>,
    pub(crate) scope: CellScope,
    prefix: String,
    pub(crate) coordination: Arc<crate::blob_store::StorageScope>,
    cache: DisposableByteCache,
    stats: Mutex<SearchServiceStats>,
    pub(crate) recovered: AtomicBool,
    pub(crate) damaged: AtomicBool,
}

impl SearchActorService {
    #[doc = "`pub fn new(store: Arc<dyn DisaggregatedBlobStore>, scope: CellScope, cache_max_bytes: u64) -> Result<Self, SearchError>`\n\n# Errors\n\n`Result<Self, SearchError>`"]
    pub fn new(
        store: Arc<dyn DisaggregatedBlobStore>,
        scope: CellScope,
        cache_max_bytes: u64,
    ) -> Result<Self, SearchError> {
        validate_safe_segment("org_id", &scope.org_id)
            .map_err(|err| SearchError::InvalidManifest(err.to_string()))?;
        validate_safe_segment("environment_id", &scope.environment_id)
            .map_err(|err| SearchError::InvalidManifest(err.to_string()))?;
        let prefix = format!("search/{}/{}", scope.org_id, scope.environment_id);
        let coordination = store.storage_scope(&prefix);
        Ok(Self {
            cache: DisposableByteCache::scoped(
                SEARCH_ACTOR,
                &scope,
                norn_cell::MAIN_WORLD,
                Arc::clone(&coordination),
                cache_max_bytes,
            ),
            coordination,
            store,
            scope,
            prefix,
            stats: Mutex::new(SearchServiceStats::default()),
            recovered: AtomicBool::new(false),
            damaged: AtomicBool::new(false),
        })
    }

    #[must_use]
    #[doc = "`pub const fn cache(&self) -> &DisposableByteCache`"]
    pub const fn cache(&self) -> &DisposableByteCache {
        &self.cache
    }

    #[must_use]
    #[doc = "`pub fn stats(&self) -> SearchServiceStats`"]
    pub fn stats(&self) -> SearchServiceStats {
        *self.stats.lock().unwrap_or_else(PoisonError::into_inner)
    }

    #[doc = "`pub fn reset_stats(&self)`"]
    pub fn reset_stats(&self) {
        let mut guard = self.stats.lock().unwrap_or_else(PoisonError::into_inner);
        *guard = SearchServiceStats::default();
    }

    #[must_use]
    #[doc = "`pub fn manifest_key(&self) -> String`"]
    pub fn manifest_key(&self) -> String {
        format!("{}/manifest.json", self.prefix)
    }

    #[must_use]
    #[doc = "`pub fn segment_key(&self, segment_id: &str) -> String`"]
    pub fn segment_key(&self, segment_id: &str) -> String {
        format!("{}/segments/{segment_id}.nsg2", self.prefix)
    }

    async fn is_named(&self, object_path: &str) -> bool {
        let names = |loaded: LoadedSearchManifest| {
            let mut segments = loaded.manifest.segments.iter();
            segments.any(|entry| entry.object_path == object_path)
        };
        self.load_manifest()
            .await
            .is_ok_and(|now| now.is_some_and(names))
    }

    #[doc = "`pub async fn load_manifest(&self) -> Result<Option<LoadedSearchManifest>, SearchError>`\n\n# Errors\n\n`Result<Option<LoadedSearchManifest>, SearchError>`"]
    pub async fn load_manifest(&self) -> Result<Option<LoadedSearchManifest>, SearchError> {
        let key = self.manifest_key();
        let (raw, version) = match self.store.get(&key).await {
            Ok(pair) => pair,
            Err(BlobError::NotFound(_)) => return Ok(None),
            Err(
                err @ (BlobError::AlreadyExists(_)
                | BlobError::PreconditionFailed(_)
                | BlobError::InvalidPath { .. }
                | BlobError::Io(_)
                | BlobError::Internal(_)),
            ) => return Err(SearchError::Storage(err.to_string())),
        };
        self.record_remote_get(raw.len());
        let manifest = SearchManifest::from_bytes(&raw)?;
        if manifest.org_id != self.scope.org_id
            || manifest.environment_id != self.scope.environment_id
        {
            return Err(SearchError::InvalidManifest(
                "stored search manifest tenant scope mismatch".to_owned(),
            ));
        }
        for entry in &manifest.segments {
            self.validate_segment_path(&entry.object_path)?;
        }
        let sha256 = manifest.sha256()?;
        Ok(Some(LoadedSearchManifest {
            manifest,
            version,
            sha256,
        }))
    }

    pub(crate) async fn recover_segments(
        &self,
        current: Option<&LoadedSearchManifest>,
    ) -> Result<(), SearchError> {
        let live = current
            .into_iter()
            .flat_map(|m| &m.manifest.segments)
            .map(|d| d.object_path.clone())
            .collect();
        crate::blob_store::finish_cleanup(self.store.as_ref(), &self.manifest_key(), &live)
            .await
            .map_err(|err| SearchError::Storage(err.to_string()))
    }

    pub(crate) async fn stage_segments(&self, paths: &[String]) -> Result<(), SearchError> {
        crate::blob_store::plan_cleanup(self.store.as_ref(), &self.manifest_key(), paths)
            .await
            .map_err(|err| SearchError::Storage(err.to_string()))
    }

    #[doc = "`pub async fn index_segment(&self, req: &SearchIndexRequest) -> Result<SearchIndexResponse, SearchError>`\n\n# Errors\n\n`Result<SearchIndexResponse, SearchError>`"]
    pub async fn index_segment(
        &self,
        req: &SearchIndexRequest,
    ) -> Result<SearchIndexResponse, SearchError> {
        if req.world != norn_cell::MAIN_WORLD {
            return Err(SearchError::InvalidManifest(
                "unsupported search world".to_owned(),
            ));
        }
        let _writer = self.coordination.gate.write().await;
        validate_safe_segment("segment_id", &req.segment_id)
            .map_err(|err| SearchError::InvalidSegment(err.to_string()))?;
        let current = self.load_manifest().await?;
        if req
            .documents
            .iter()
            .any(|doc| doc.commit_seq > req.frontier_commit_seq)
        {
            return Err(SearchError::InvalidSegment(
                "document exceeds snapshot frontier".to_owned(),
            ));
        }
        let (analyzer, embedding) = resolve_pins(current.as_ref(), req)?;
        let config = req.build_config.unwrap_or_default();
        let encoded = SegmentBuilder::build_with_config(
            &req.segment_id,
            analyzer.clone(),
            embedding.clone(),
            &req.documents,
            config,
        )?;
        let entry = self.segment_entry(&encoded)?;

        let mut next = if let Some(prev) = &current {
            if prev.manifest.world != req.world {
                return Err(SearchError::InvalidManifest(format!(
                    "manifest world `{}` does not match request world `{}`",
                    prev.manifest.world, req.world
                )));
            }
            let mut advanced = prev.manifest.next_generation(req.frontier_commit_seq)?;
            advanced.policy_hash.clone_from(&req.policy_hash);
            advanced.segments.push(entry.clone());
            advanced
        } else {
            SearchManifest {
                format: MANIFEST_FORMAT.to_owned(),
                generation: 1,
                parent_manifest_sha256: None,
                org_id: self.scope.org_id.clone(),
                environment_id: self.scope.environment_id.clone(),
                world: req.world.clone(),
                frontier_commit_seq: req.frontier_commit_seq,
                policy_hash: req.policy_hash.clone(),
                analyzer,
                embedding,
                segments: vec![entry.clone()],
                tombstones: BTreeMap::new(),
                followed: None,
                rebuilds: 0,
            }
        };
        for tomb in &req.tombstones {
            next.record_tombstone(&tomb.object_type, &tomb.object_id, tomb.version);
        }

        if let Some(prev) = &current {
            prev.manifest.validate_advance(&next)?;
        } else {
            next.validate()?;
        }
        self.recover_segments(current.as_ref()).await?;
        self.stage_segments(std::slice::from_ref(&entry.object_path))
            .await?;
        self.publish_segment(&encoded).await?;
        let committed = self.advance_manifest(current.as_ref(), &next).await?;
        Ok(SearchIndexResponse {
            generation: committed.manifest.generation,
            manifest_sha256: committed.sha256,
            segment: entry,
        })
    }

    async fn query_against_manifest(
        &self,
        manifest: &SearchManifest,
        visibility: &VisibilitySet,
        query: &SearchQuery,
    ) -> Result<SearchResponse, SearchError> {
        manifest.validate()?;
        manifest.check_analyzer()?;
        if let Some(raw_vec) = query.vector.as_deref() {
            let pin = manifest
                .embedding
                .as_ref()
                .ok_or(SearchError::MissingEmbeddingPin)?;
            let _validated = validate_and_prepare_vector(raw_vec, pin)?;
        }
        if visibility.is_empty() || manifest.segments.is_empty() {
            return Ok(SearchResponse {
                hits: Vec::new(),
                total_hits: 0,
            });
        }

        let segments = self.load_segment_headers(manifest).await?;
        let filter_blocks = self
            .load_requested_filters(&segments, &query.filters)
            .await?;
        let corpus = build_corpus(
            &segments,
            &filter_blocks,
            &manifest.tombstones,
            visibility,
            query,
        );
        if corpus.is_empty() {
            return Ok(SearchResponse {
                hits: Vec::new(),
                total_hits: 0,
            });
        }

        let mut response = self
            .dispatch_query_mode(manifest, &segments, &corpus, visibility, query)
            .await?;

        if query.include_snippets && !response.hits.is_empty() {
            self.attach_snippets(&segments, &corpus, visibility, query, &mut response.hits)
                .await?;
        }
        Ok(response)
    }

    #[doc = "`pub async fn compact(&self, req: &SearchCompactRequest) -> Result<SearchCompactResponse, SearchError>`\n\n# Errors\n\n`Result<SearchCompactResponse, SearchError>`"]
    pub async fn compact(
        &self,
        req: &SearchCompactRequest,
    ) -> Result<SearchCompactResponse, SearchError> {
        let _writer = self.coordination.gate.write().await;
        let Some(current) = self.load_manifest().await? else {
            return Err(SearchError::InvalidManifest(
                "cannot compact search index before any manifest exists".to_owned(),
            ));
        };
        let next_gen = current
            .manifest
            .generation
            .checked_add(1)
            .ok_or_else(|| SearchError::InvalidManifest("generation overflow".to_owned()))?;
        let seg_id = req.compacted_segment_id.clone().unwrap_or_else(|| {
            let mut id = format!("compact-g{next_gen:08}");
            let mut suffix = 0usize;
            while current
                .manifest
                .segments
                .iter()
                .any(|entry| entry.segment_id == id)
            {
                suffix = suffix.saturating_add(1);
                id = format!("compact-g{next_gen:08}-{suffix}");
            }
            id
        });
        validate_safe_segment("compacted_segment_id", &seg_id)
            .map_err(|err| SearchError::InvalidSegment(err.to_string()))?;

        let live_docs = self.collect_live_documents(&current.manifest).await?;
        let live_doc_count = u64::try_from(live_docs.len()).unwrap_or(u64::MAX);
        let mut next = current
            .manifest
            .next_generation(current.manifest.frontier_commit_seq)?;
        next.segments.clear();
        next.analyzer = AnalyzerPin::default();

        self.recover_segments(Some(&current)).await?;
        let mut pending: Vec<_> = current
            .manifest
            .segments
            .iter()
            .map(|d| d.object_path.clone())
            .collect();
        if live_docs.is_empty() {
            self.stage_segments(&pending).await?;
        } else {
            let config = req.build_config.unwrap_or_default();
            let encoded = SegmentBuilder::rebuild_prepared(
                &seg_id,
                next.analyzer.clone(),
                current.manifest.embedding.clone(),
                &live_docs,
                config,
            )?;
            next.segments.push(self.segment_entry(&encoded)?);
            current.manifest.validate_advance(&next)?;
            pending.push(self.segment_key(&seg_id));
            self.stage_segments(&pending).await?;
            self.publish_segment(&encoded).await?;
        }

        let committed = self.advance_manifest(Some(&current), &next).await?;
        if let Err(err) = self.recover_segments(Some(&committed)).await {
            tracing::warn!(error=%err,"search cleanup pending");
        }
        Ok(SearchCompactResponse {
            generation: committed.manifest.generation,
            manifest_sha256: committed.sha256,
            segment_count: committed.manifest.segments.len(),
            live_doc_count,
        })
    }

    #[doc = "`pub async fn governed_query(&self, query: &SearchQuery, headers: &http::HeaderMap) -> Result<SearchResponse, SearchError>`\n\n# Errors\n\n`Result<SearchResponse, SearchError>`"]
    pub async fn governed_query(
        &self,
        query: &SearchQuery,
        headers: &http::HeaderMap,
    ) -> Result<SearchResponse, SearchError> {
        let _reader = self.coordination.gate.read().await;
        if matches!(query.mode, SearchMode::Vector | SearchMode::HybridRrf)
            && query.vector.is_some()
        {
            return Err(SearchError::PinMismatch(
                "no field provenance for governed embeddings".to_owned(),
            ));
        }
        let Some(loaded) = self.load_manifest().await? else {
            return Ok(SearchResponse {
                hits: Vec::new(),
                total_hits: 0,
            });
        };
        let manifest = &loaded.manifest;
        manifest.check_analyzer()?;
        whole(manifest)?;
        if manifest.world != norn_cell::MAIN_WORLD {
            return Err(SearchError::InvalidSegment(
                "unsupported search world".to_owned(),
            ));
        }
        let segments = self.load_segment_headers(manifest).await?;
        let latest = resolve_live_doc_refs(&segments, manifest);
        let readable =
            crate::access::search_disclosures(&self.scope, headers, latest, query).await?;
        let locations: Vec<_> = readable.keys().copied().collect();
        let docs = self
            .load_doc_store_for_locations(&segments, &locations)
            .await?;
        let mut visibility = VisibilitySet::empty();
        for disclosure in readable.into_values() {
            disclosure.bind(&docs, &mut visibility);
        }
        self.query_against_manifest(manifest, &visibility, query)
            .await
    }

    async fn handle_http(&self, request: Request) -> Response {
        let path = request.uri().path();
        let body = request.body();
        match (request.method().as_str(), path) {
            ("POST", "/v2/search/query") => {
                let req = match serde_json::from_slice::<SearchQueryRequest>(body) {
                    Ok(parsed) => parsed,
                    Err(err) => {
                        return json_refusal_rivet_response(
                            400,
                            "search.invalid_request",
                            &format!("invalid search query payload: {err}"),
                        );
                    }
                };
                match self.governed_query(&req.query, request.headers()).await {
                    Ok(response) => json_ok(&response),
                    Err(err) => search_error_response(&err),
                }
            }
            ("POST", "/v2/search/compact") => {
                let req = if body.is_empty() {
                    SearchCompactRequest::default()
                } else {
                    match serde_json::from_slice::<SearchCompactRequest>(body) {
                        Ok(parsed) => parsed,
                        Err(err) => {
                            return json_refusal_rivet_response(
                                400,
                                "search.invalid_request",
                                &format!("invalid search compact payload: {err}"),
                            );
                        }
                    }
                };
                match self.compact(&req).await {
                    Ok(resp) => json_ok(&resp),
                    Err(err) => search_error_response(&err),
                }
            }
            ("POST", "/v2/search/index") if !body.is_empty() => json_refusal_rivet_response(
                400,
                "search.invalid_request",
                "the search index reads its workspace itself; send this request without a body",
            ),
            ("GET", "/v2/search/manifest") | ("POST", "/v2/search/index") => {
                match self.load_manifest().await {
                    Ok(Some(loaded))
                        if path == "/v2/search/index" && whole(&loaded.manifest).is_err() =>
                    {
                        json_refusal_rivet_response(503, "search.catching_up", CATCHING_UP)
                    }
                    Ok(Some(loaded)) => json_rivet_response(
                        200,
                        json!({
                            "manifest": without_records(loaded.manifest),
                            "sha256": loaded.sha256,
                            "eTag": loaded.version.e_tag,
                        })
                        .to_string(),
                    ),
                    Ok(None) => json_refusal_rivet_response(
                        404,
                        "search.manifest_not_found",
                        "no search manifest exists for this tenant",
                    ),
                    Err(err) => search_error_response(&err),
                }
            }
            _ => json_refusal_rivet_response(
                404,
                "search.route_not_found",
                &format!("unknown search endpoint `{path}`"),
            ),
        }
    }

    fn validate_segment_path(&self, object_path: &str) -> Result<(), SearchError> {
        validate_blob_key(object_path)
            .map_err(|err| SearchError::InvalidManifest(err.to_string()))?;
        if object_path == "manifest.json" || object_path.ends_with("/manifest.json") {
            return Err(SearchError::InvalidManifest(format!(
                "segment object_path `{object_path}` collides with reserved manifest path"
            )));
        }
        let expected_prefix = format!("{}/", self.prefix);
        if !object_path.starts_with(&expected_prefix) {
            return Err(SearchError::InvalidManifest(format!(
                "segment object_path `{object_path}` escapes tenant prefix `{}`",
                self.prefix
            )));
        }
        Ok(())
    }

    pub(crate) fn segment_entry(
        &self,
        encoded: &EncodedSegment,
    ) -> Result<SegmentManifestEntry, SearchError> {
        validate_safe_segment("segment_id", &encoded.toc.segment_id)
            .map_err(|err| SearchError::InvalidSegment(err.to_string()))?;
        let object_path = self.segment_key(&encoded.toc.segment_id);
        self.validate_segment_path(&object_path)?;
        let total_bytes = u64::try_from(encoded.bytes.len())
            .map_err(|_err| SearchError::InvalidSegment("segment length overflow".to_owned()))?;
        Ok(SegmentManifestEntry {
            segment_id: encoded.toc.segment_id.clone(),
            object_path,
            whole_sha256: encoded.whole_sha256.clone(),
            toc_sha256: encoded.toc_sha256.clone(),
            header_len: encoded.header_len,
            total_bytes,
            doc_count: encoded.toc.doc_count,
        })
    }

    pub(crate) async fn publish_segment(
        &self,
        encoded: &EncodedSegment,
    ) -> Result<(), SearchError> {
        let object_path = self.segment_key(&encoded.toc.segment_id);
        match self
            .store
            .put_create(&object_path, encoded.bytes.clone())
            .await
        {
            Ok(_ver) => {}
            Err(BlobError::AlreadyExists(_)) => {
                let (existing, _) = self
                    .store
                    .get(&object_path)
                    .await
                    .map_err(|err| SearchError::Storage(err.to_string()))?;
                self.record_remote_get(existing.len());
                if sha256_hex(&existing) != encoded.whole_sha256 {
                    return Err(SearchError::SegmentAlreadyExists(object_path));
                }
            }
            Err(
                err @ (BlobError::NotFound(_)
                | BlobError::PreconditionFailed(_)
                | BlobError::InvalidPath { .. }
                | BlobError::Io(_)
                | BlobError::Internal(_)),
            ) => return Err(SearchError::Storage(err.to_string())),
        }

        Ok(())
    }

    pub(crate) async fn advance_manifest(
        &self,
        expected: Option<&LoadedSearchManifest>,
        next: &SearchManifest,
    ) -> Result<LoadedSearchManifest, SearchError> {
        let expected_version = if let Some(prev) = expected {
            prev.manifest.validate_advance(next)?;
            Some(&prev.version)
        } else {
            next.validate()?;
            if next.generation != 1 || next.parent_manifest_sha256.is_some() {
                return Err(SearchError::InvalidManifest(
                    "initial manifest must be generation 1 with no parent".to_owned(),
                ));
            }
            None
        };
        for entry in &next.segments {
            self.validate_segment_path(&entry.object_path)?;
        }
        let key = self.manifest_key();
        let bytes = next.to_canonical_bytes()?;
        let sha256 = sha256_hex(&bytes);
        let version = match self.store.put_cas(&key, expected_version, bytes).await {
            Ok(ver) => ver,
            Err(BlobError::AlreadyExists(detail) | BlobError::PreconditionFailed(detail)) => {
                return Err(SearchError::ManifestConflict {
                    generation: next.generation,
                    reason: detail,
                });
            }
            Err(
                err @ (BlobError::NotFound(_)
                | BlobError::InvalidPath { .. }
                | BlobError::Io(_)
                | BlobError::Internal(_)),
            ) => return Err(SearchError::Storage(err.to_string())),
        };
        Ok(LoadedSearchManifest {
            manifest: next.clone(),
            version,
            sha256,
        })
    }

    async fn fetch_verified_range(
        &self,
        object_path: &str,
        start: u64,
        end: u64,
        expected_sha256: &str,
        label: &str,
    ) -> Result<Arc<[u8]>, SearchError> {
        self.validate_segment_path(object_path)?;
        let cache_key = BlockKey::range(object_path, start, end, expected_sha256);
        if let Some(cached) = self.cache.shared_verified(&cache_key) {
            self.record_cache_hit();
            return Ok(cached);
        }
        self.record_cache_miss();
        let bytes = match self.store.get_range(object_path, start, end).await {
            Ok(bytes) => bytes,
            Err(err) => {
                let held = self.store.len(object_path).await;
                let lost = matches!(held, Err(BlobError::NotFound(_)))
                    || held.is_ok_and(|held| held < end);
                if lost && self.is_named(object_path).await {
                    self.damaged.store(true, Ordering::Release);
                }
                return Err(SearchError::Storage(err.to_string()));
            }
        };
        self.record_remote_get(bytes.len());
        let actual = sha256_hex(&bytes);
        if actual != expected_sha256 {
            self.record_corrupt_rejection();
            return Err(SearchError::DigestMismatch {
                label: label.to_owned(),
                expected: expected_sha256.to_owned(),
                actual,
            });
        }
        let bytes = Arc::<[u8]>::from(bytes);
        self.cache.insert(cache_key, Arc::clone(&bytes));
        Ok(bytes)
    }

    async fn fetch_toc(&self, entry: &SegmentManifestEntry) -> Result<SegmentToc, SearchError> {
        let header_end = SEGMENT_PREFIX_LEN
            .checked_add(u64::from(entry.header_len))
            .ok_or_else(|| SearchError::InvalidSegment("header end overflow".to_owned()))?;
        let raw = self
            .fetch_verified_range(
                &entry.object_path,
                0,
                header_end,
                &entry.toc_sha256,
                &format!("toc:{}", entry.segment_id),
            )
            .await?;
        let (toc, decoded_len) = SegmentToc::decode_header(&raw)?;
        if decoded_len != entry.header_len {
            return Err(SearchError::InvalidSegment(format!(
                "segment `{}` header_len mismatch",
                entry.segment_id
            )));
        }
        if toc.segment_id != entry.segment_id || toc.doc_count != entry.doc_count {
            return Err(SearchError::InvalidSegment(format!(
                "segment `{}` TOC metadata disagrees with manifest",
                entry.segment_id
            )));
        }
        Ok(toc)
    }

    async fn fetch_verified_block<T: DeserializeOwned>(
        &self,
        object_path: &str,
        toc: &SegmentToc,
        block_idx: usize,
    ) -> Result<T, SearchError> {
        let entry = toc
            .block_table
            .get(block_idx)
            .ok_or_else(|| SearchError::MissingBlock(format!("block index {block_idx}")))?;
        let end = entry
            .offset
            .checked_add(entry.len)
            .ok_or_else(|| SearchError::InvalidSegment("block end overflow".to_owned()))?;
        let raw = self
            .fetch_verified_range(object_path, entry.offset, end, &entry.sha256, &entry.label)
            .await?;
        if let Err(err) = toc.verify_block(block_idx, &raw) {
            if matches!(err, SearchError::DigestMismatch { .. }) {
                self.record_corrupt_rejection();
            }
            return Err(err);
        }
        self.record_block_fetched();
        serde_json::from_slice(&raw).map_err(|err| SearchError::Codec(err.to_string()))
    }

    pub(crate) async fn load_segment_headers(
        &self,
        manifest: &SearchManifest,
    ) -> Result<Vec<LoadedSegmentHeader>, SearchError> {
        let mut out = Vec::with_capacity(manifest.segments.len());
        for entry in &manifest.segments {
            let toc = self.fetch_toc(entry).await?;
            if toc.analyzer != manifest.analyzer || toc.embedding != manifest.embedding {
                return Err(SearchError::PinMismatch(format!(
                    "segment `{}` pin mismatch against manifest",
                    entry.segment_id
                )));
            }
            let Some((meta_idx, _)) = toc.find_block(BlockKind::DocMeta, doc_meta_label()) else {
                return Err(SearchError::MissingBlock(format!(
                    "doc_meta missing in segment `{}`",
                    entry.segment_id
                )));
            };
            let doc_meta: DocMetaBlock = self
                .fetch_verified_block(&entry.object_path, &toc, meta_idx)
                .await?;
            out.push(LoadedSegmentHeader {
                object_path: entry.object_path.clone(),
                toc,
                doc_meta,
            });
        }
        Ok(out)
    }

    async fn load_requested_filters(
        &self,
        segments: &[LoadedSegmentHeader],
        filters: &[FilterPredicate],
    ) -> Result<Vec<BTreeMap<String, FilterColBlock>>, SearchError> {
        let fields: BTreeSet<&str> = filters.iter().map(FilterPredicate::field).collect();
        let mut out = Vec::with_capacity(segments.len());
        for seg in segments {
            let mut seg_filters = BTreeMap::new();
            for field in &fields {
                let label = filter_col_label(field);
                if let Some((idx, _)) = seg.toc.find_block(BlockKind::FilterCol, &label) {
                    let block: FilterColBlock = self
                        .fetch_verified_block(&seg.object_path, &seg.toc, idx)
                        .await?;
                    seg_filters.insert((*field).to_owned(), block);
                }
            }
            out.push(seg_filters);
        }
        Ok(out)
    }

    async fn dispatch_query_mode(
        &self,
        manifest: &SearchManifest,
        segments: &[LoadedSegmentHeader],
        corpus: &AuthorizedCorpus,
        visibility: &VisibilitySet,
        query: &SearchQuery,
    ) -> Result<SearchResponse, SearchError> {
        match query.mode {
            SearchMode::Bm25Wand => {
                self.run_bm25_query(segments, corpus, query.text.as_deref(), query.top_k, true)
                    .await
            }
            SearchMode::Bm25Exhaustive => {
                self.run_bm25_query(segments, corpus, query.text.as_deref(), query.top_k, false)
                    .await
            }
            SearchMode::Vector => {
                self.run_vector_query(
                    manifest,
                    segments,
                    corpus,
                    query.vector.as_deref(),
                    query.top_k,
                )
                .await
            }
            SearchMode::Trigram => {
                self.run_trigram_query(
                    segments,
                    corpus,
                    query.substring.as_deref(),
                    visibility,
                    query.top_k,
                )
                .await
            }
            SearchMode::HybridRrf => {
                self.run_hybrid_rrf(manifest, segments, corpus, visibility, query)
                    .await
            }
        }
    }

    async fn run_bm25_query(
        &self,
        segments: &[LoadedSegmentHeader],
        corpus: &AuthorizedCorpus,
        text: Option<&str>,
        top_k: u32,
        use_wand: bool,
    ) -> Result<SearchResponse, SearchError> {
        let Some(query_text) = text else {
            return Ok(SearchResponse {
                hits: Vec::new(),
                total_hits: 0,
            });
        };
        let query_terms = canonical_query_terms(query_text);
        if query_terms.is_empty() {
            return Ok(SearchResponse {
                hits: Vec::new(),
                total_hits: 0,
            });
        }

        let dir_blocks = self
            .load_posting_dirs_for_terms(segments, corpus, &query_terms)
            .await?;
        let summary_storage = collect_term_summaries(&query_terms, &dir_blocks);
        let summary_refs: Vec<Vec<(usize, &PostingBlockSummary)>> = summary_storage
            .iter()
            .map(|list| list.iter().map(|(seg_idx, sum)| (*seg_idx, sum)).collect())
            .collect();

        let outcome = if use_wand {
            self.execute_wand_async(segments, corpus, &query_terms, &summary_refs, top_k)
                .await?
        } else {
            self.execute_exhaustive_async(segments, corpus, &query_terms, &summary_refs, top_k)
                .await?
        };
        self.record_wand_skips(outcome.blocks_skipped_wand);
        Ok(SearchResponse {
            hits: outcome.hits,
            total_hits: outcome.total_hits,
        })
    }

    async fn load_posting_dirs_for_terms(
        &self,
        segments: &[LoadedSegmentHeader],
        corpus: &AuthorizedCorpus,
        query_terms: &[(String, u32)],
    ) -> Result<Vec<BTreeMap<String, Vec<PostingBlockSummary>>>, SearchError> {
        let active_segs = active_segment_indices(corpus);
        let mut out = Vec::with_capacity(segments.len());
        for (seg_idx, seg) in segments.iter().enumerate() {
            let mut seg_terms: BTreeMap<String, Vec<PostingBlockSummary>> = BTreeMap::new();
            if !active_segs.contains(&seg_idx) {
                out.push(seg_terms);
                continue;
            }
            let buckets: BTreeSet<u32> = query_terms
                .iter()
                .map(|(term, _tf)| term_bucket(term, seg.toc.term_buckets))
                .collect();
            for bucket in buckets {
                let label = posting_dir_label(bucket);
                if let Some((idx, _)) = seg.toc.find_block(BlockKind::PostingDir, &label) {
                    let dir: PostingDirBlock = self
                        .fetch_verified_block(&seg.object_path, &seg.toc, idx)
                        .await?;
                    for (term, _tf) in query_terms {
                        if let Some(list) = dir.terms.get(term) {
                            seg_terms.insert(term.clone(), list.clone());
                        }
                    }
                }
            }
            out.push(seg_terms);
        }
        Ok(out)
    }

    async fn execute_wand_async(
        &self,
        segments: &[LoadedSegmentHeader],
        corpus: &AuthorizedCorpus,
        query_terms: &[(String, u32)],
        summary_refs: &[Vec<(usize, &PostingBlockSummary)>],
        top_k: u32,
    ) -> Result<Bm25Outcome, SearchError> {
        let mut planner = Bm25WandPlanner::new(corpus, query_terms, summary_refs, top_k);
        loop {
            let needed = planner.next_needed_blocks();
            if needed.is_empty() {
                break;
            }
            for block_ref in needed {
                let seg = segments.get(block_ref.segment_idx).ok_or_else(|| {
                    SearchError::MissingBlock(format!("segment {}", block_ref.segment_idx))
                })?;
                let block: PostingBlock = self
                    .fetch_verified_block(&seg.object_path, &seg.toc, block_ref.block_idx)
                    .await?;
                planner.provide_block(block_ref, &block);
            }
        }
        Ok(planner.finish())
    }

    async fn execute_exhaustive_async(
        &self,
        segments: &[LoadedSegmentHeader],
        corpus: &AuthorizedCorpus,
        query_terms: &[(String, u32)],
        summary_refs: &[Vec<(usize, &PostingBlockSummary)>],
        top_k: u32,
    ) -> Result<Bm25Outcome, SearchError> {
        let mut to_fetch = BTreeSet::new();
        for list in summary_refs {
            for (seg_idx, summary) in list {
                let has_auth = summary
                    .doc_ids
                    .iter()
                    .any(|doc_id| corpus.by_location.contains_key(&(*seg_idx, *doc_id)));
                if has_auth && let Ok(block_idx) = usize::try_from(summary.block_index) {
                    to_fetch.insert(PostingBlockRef {
                        segment_idx: *seg_idx,
                        block_idx,
                    });
                }
            }
        }
        let mut loaded: BTreeMap<PostingBlockRef, PostingBlock> = BTreeMap::new();
        for block_ref in to_fetch {
            let seg = segments.get(block_ref.segment_idx).ok_or_else(|| {
                SearchError::MissingBlock(format!("segment {}", block_ref.segment_idx))
            })?;
            let block: PostingBlock = self
                .fetch_verified_block(&seg.object_path, &seg.toc, block_ref.block_idx)
                .await?;
            loaded.insert(block_ref, block);
        }
        score_bm25_exhaustive(corpus, query_terms, summary_refs, top_k, |block_ref| {
            loaded
                .get(&block_ref)
                .cloned()
                .ok_or_else(|| SearchError::MissingBlock(format!("{block_ref:?}")))
        })
    }

    async fn run_vector_query(
        &self,
        manifest: &SearchManifest,
        segments: &[LoadedSegmentHeader],
        corpus: &AuthorizedCorpus,
        query_vector: Option<&[f32]>,
        top_k: u32,
    ) -> Result<SearchResponse, SearchError> {
        let Some(raw_vec) = query_vector else {
            return Ok(SearchResponse {
                hits: Vec::new(),
                total_hits: 0,
            });
        };
        let pin = manifest
            .embedding
            .as_ref()
            .ok_or(SearchError::MissingEmbeddingPin)?;
        let _validated = validate_and_prepare_vector(raw_vec, pin)?;

        let active_segs = active_segment_indices(corpus);
        let mut owned_blocks: Vec<(usize, VectorBlock)> = Vec::new();
        for (seg_idx, seg) in segments.iter().enumerate() {
            if !active_segs.contains(&seg_idx) {
                continue;
            }
            for (block_idx, _) in seg.toc.blocks_of_kind(BlockKind::Vector) {
                let block: VectorBlock = self
                    .fetch_verified_block(&seg.object_path, &seg.toc, block_idx)
                    .await?;
                owned_blocks.push((seg_idx, block));
            }
        }
        let refs: Vec<(usize, &VectorBlock)> = owned_blocks
            .iter()
            .map(|(seg_idx, block)| (*seg_idx, block))
            .collect();
        let outcome = score_vectors_exact(corpus, pin, raw_vec, &refs, top_k)?;
        Ok(SearchResponse {
            hits: outcome.hits,
            total_hits: outcome.total_hits,
        })
    }

    async fn run_trigram_query(
        &self,
        segments: &[LoadedSegmentHeader],
        corpus: &AuthorizedCorpus,
        substring: Option<&str>,
        visibility: &VisibilitySet,
        top_k: u32,
    ) -> Result<SearchResponse, SearchError> {
        let Some(sub) = substring else {
            return Ok(SearchResponse {
                hits: Vec::new(),
                total_hits: 0,
            });
        };
        if sub.is_empty() {
            return Ok(SearchResponse {
                hits: Vec::new(),
                total_hits: 0,
            });
        }
        let seg_trigrams = self.load_trigram_buckets(segments, corpus, sub).await?;
        let candidates = trigram_candidates(corpus, sub, &seg_trigrams);
        let stored_docs = self
            .load_doc_store_for_locations(segments, &candidates)
            .await?;
        let outcome =
            verify_trigram_matches(corpus, sub, &candidates, &stored_docs, visibility, top_k);
        Ok(SearchResponse {
            hits: outcome.hits,
            total_hits: outcome.total_hits,
        })
    }

    async fn load_trigram_buckets(
        &self,
        segments: &[LoadedSegmentHeader],
        corpus: &AuthorizedCorpus,
        substring: &str,
    ) -> Result<Vec<BTreeMap<String, Vec<u32>>>, SearchError> {
        let trigrams = extract_trigrams(substring);
        let active_segs = active_segment_indices(corpus);
        let mut out = Vec::with_capacity(segments.len());

        for (seg_idx, seg) in segments.iter().enumerate() {
            let mut seg_map = BTreeMap::new();
            if !active_segs.contains(&seg_idx) || trigrams.is_empty() {
                out.push(seg_map);
                continue;
            }
            let buckets: BTreeSet<u32> = trigrams
                .iter()
                .map(|tri| term_bucket(&encode_trigram_hex(*tri), seg.toc.trigram_buckets))
                .collect();
            for bucket in buckets {
                let label = trigram_label(bucket);
                if let Some((idx, _)) = seg.toc.find_block(BlockKind::Trigram, &label) {
                    let block: TrigramBlock = self
                        .fetch_verified_block(&seg.object_path, &seg.toc, idx)
                        .await?;
                    for (tri_hex, ids) in block.postings {
                        seg_map.insert(tri_hex, ids);
                    }
                }
            }
            out.push(seg_map);
        }
        Ok(out)
    }

    async fn run_hybrid_rrf(
        &self,
        manifest: &SearchManifest,
        segments: &[LoadedSegmentHeader],
        corpus: &AuthorizedCorpus,
        visibility: &VisibilitySet,
        query: &SearchQuery,
    ) -> Result<SearchResponse, SearchError> {
        let fusion_k = query.top_k.saturating_mul(4).max(64);
        let text = query.text.as_deref().filter(|s| !s.trim().is_empty());
        let vector = query.vector.as_deref();
        let substring = query.substring.as_deref().filter(|s| !s.is_empty());
        let multiple = [text.is_some(), vector.is_some(), substring.is_some()]
            .into_iter()
            .filter(|active| *active)
            .count()
            > 1;
        let limit = if multiple {
            u32::try_from(corpus.by_location.len()).unwrap_or(u32::MAX)
        } else {
            fusion_k
        };
        let mut lists = Vec::new();
        let mut matched = BTreeSet::new();
        let mut total_hits = 0;
        let mut add = |response: SearchResponse| {
            if multiple {
                matched.extend(
                    response
                        .hits
                        .iter()
                        .map(|hit| (hit.object_type.clone(), hit.object_id.clone())),
                );
                total_hits = u64::try_from(matched.len()).unwrap_or(u64::MAX);
            } else {
                total_hits = response.total_hits;
            }
            let mut prefix = response.hits;
            prefix.truncate(usize::try_from(fusion_k).unwrap_or(usize::MAX));
            prefix.shrink_to_fit();
            lists.push(prefix);
        };
        if text.is_some() {
            add(self
                .run_bm25_query(segments, corpus, text, limit, false)
                .await?);
        }
        if vector.is_some() {
            add(self
                .run_vector_query(manifest, segments, corpus, vector, limit)
                .await?);
        }
        if substring.is_some() {
            add(self
                .run_trigram_query(segments, corpus, substring, visibility, limit)
                .await?);
        }
        let refs: Vec<&[SearchHit]> = lists.iter().map(Vec::as_slice).collect();
        let fused = rrf_fuse(&refs, query.top_k);
        Ok(SearchResponse {
            hits: fused,
            total_hits,
        })
    }

    async fn attach_snippets(
        &self,
        segments: &[LoadedSegmentHeader],
        corpus: &AuthorizedCorpus,
        visibility: &VisibilitySet,
        query: &SearchQuery,
        hits: &mut [SearchHit],
    ) -> Result<(), SearchError> {
        let mut key_to_loc: BTreeMap<(String, String), (usize, u32)> = BTreeMap::new();
        for (&loc, doc) in &corpus.by_location {
            key_to_loc.insert((doc.object_type.clone(), doc.object_id.clone()), loc);
        }
        let locations: Vec<(usize, u32)> = hits
            .iter()
            .filter_map(|hit| {
                key_to_loc
                    .get(&(hit.object_type.clone(), hit.object_id.clone()))
                    .copied()
            })
            .collect();
        let stored_docs = self
            .load_doc_store_for_locations(segments, &locations)
            .await?;
        let query_terms: Vec<String> = query.text.as_deref().map_or_default(|text| {
            canonical_query_terms(text)
                .into_iter()
                .map(|(term, _tf)| term)
                .collect()
        });

        for hit in hits {
            let key = (hit.object_type.clone(), hit.object_id.clone());
            if let Some(loc) = key_to_loc.get(&key)
                && let Some(stored) = stored_docs.get(loc)
            {
                hit.snippet = extract_snippet(
                    stored,
                    &hit.object_type,
                    &hit.object_id,
                    visibility,
                    &query_terms,
                    query.substring.as_deref(),
                );
            }
        }
        Ok(())
    }

    async fn load_doc_store_for_locations(
        &self,
        segments: &[LoadedSegmentHeader],
        locations: &[(usize, u32)],
    ) -> Result<BTreeMap<(usize, u32), StoredDocFields>, SearchError> {
        let mut chunks_needed: BTreeSet<(usize, u32)> = BTreeSet::new();
        for &(seg_idx, doc_id) in locations {
            if let Some(seg) = segments.get(seg_idx) {
                let chunk = doc_id
                    .checked_div(seg.toc.doc_store_block_size.max(1))
                    .unwrap_or(0);
                chunks_needed.insert((seg_idx, chunk));
            }
        }
        let mut out = BTreeMap::new();
        let mut blocks = BTreeMap::new();
        for (seg_idx, seg) in segments.iter().enumerate() {
            for (idx, entry) in seg.toc.blocks_of_kind(BlockKind::DocStore) {
                blocks.entry((seg_idx, entry.label.as_str())).or_insert(idx);
            }
        }
        for (seg_idx, chunk_index) in chunks_needed {
            let Some(seg) = segments.get(seg_idx) else {
                continue;
            };
            let label = doc_store_label(chunk_index);
            if let Some(&idx) = blocks.get(&(seg_idx, label.as_str())) {
                let block: DocStoreBlock = self
                    .fetch_verified_block(&seg.object_path, &seg.toc, idx)
                    .await?;
                for doc in block.docs {
                    out.insert((seg_idx, doc.doc_id), doc);
                }
            }
        }
        Ok(out)
    }

    pub(crate) async fn collect_live_documents(
        &self,
        manifest: &SearchManifest,
    ) -> Result<Vec<SearchDocument>, SearchError> {
        let segments = self.load_segment_headers(manifest).await?;
        let latest = resolve_live_doc_refs(&segments, manifest);
        let locations: Vec<(usize, u32)> = latest
            .values()
            .map(|live| (live.segment_idx, live.doc_id))
            .collect();
        let stored_docs = self
            .load_doc_store_for_locations(&segments, &locations)
            .await?;
        let vectors = self.load_all_vectors(&segments).await?;

        let mut docs = Vec::with_capacity(latest.len());
        for (idx, ((object_type, object_id), live)) in latest.into_iter().enumerate() {
            let new_doc_id = u32::try_from(idx).map_err(|_err| {
                SearchError::InvalidSegment("compacted doc_id overflow".to_owned())
            })?;
            let stored = stored_docs
                .get(&(live.segment_idx, live.doc_id))
                .ok_or_else(|| {
                    SearchError::MissingBlock(format!(
                        "stored doc missing for segment {} doc {}",
                        live.segment_idx, live.doc_id
                    ))
                })?;
            let embedding = vectors.get(&(live.segment_idx, live.doc_id)).cloned();
            docs.push(SearchDocument {
                doc_id: new_doc_id,
                object_type,
                object_id,
                version: live.version,
                commit_seq: live.commit_seq,
                text_fields: stored.text_fields.clone(),
                filter_fields: stored.filter_fields.clone(),
                embedding,
            });
        }
        Ok(docs)
    }

    async fn load_all_vectors(
        &self,
        segments: &[LoadedSegmentHeader],
    ) -> Result<BTreeMap<(usize, u32), Vec<f32>>, SearchError> {
        let mut out = BTreeMap::new();
        for (seg_idx, seg) in segments.iter().enumerate() {
            for (block_idx, _) in seg.toc.blocks_of_kind(BlockKind::Vector) {
                let block: VectorBlock = self
                    .fetch_verified_block(&seg.object_path, &seg.toc, block_idx)
                    .await?;
                for entry in block.entries {
                    let vec: Vec<f32> = entry.vector_bits.into_iter().map(f32::from_bits).collect();
                    out.insert((seg_idx, entry.doc_id), vec);
                }
            }
        }
        Ok(out)
    }

    fn record_remote_get(&self, bytes_len: usize) {
        let mut stats = self.stats.lock().unwrap_or_else(PoisonError::into_inner);
        stats.remote_gets = stats.remote_gets.saturating_add(1);
        stats.remote_bytes = stats
            .remote_bytes
            .saturating_add(u64::try_from(bytes_len).unwrap_or(u64::MAX));
    }

    fn record_cache_hit(&self) {
        let mut stats = self.stats.lock().unwrap_or_else(PoisonError::into_inner);
        stats.cache_hits = stats.cache_hits.saturating_add(1);
    }

    fn record_cache_miss(&self) {
        let mut stats = self.stats.lock().unwrap_or_else(PoisonError::into_inner);
        stats.cache_misses = stats.cache_misses.saturating_add(1);
    }

    fn record_block_fetched(&self) {
        let mut stats = self.stats.lock().unwrap_or_else(PoisonError::into_inner);
        stats.blocks_fetched = stats.blocks_fetched.saturating_add(1);
    }

    fn record_wand_skips(&self, skipped: u64) {
        let mut stats = self.stats.lock().unwrap_or_else(PoisonError::into_inner);
        stats.blocks_skipped_wand = stats.blocks_skipped_wand.saturating_add(skipped);
    }

    fn record_corrupt_rejection(&self) {
        self.damaged.store(true, Ordering::Release);
        let mut stats = self.stats.lock().unwrap_or_else(PoisonError::into_inner);
        stats.corrupt_rejections = stats.corrupt_rejections.saturating_add(1);
    }
}

#[derive(Debug)]
#[doc = "`pub struct SearchActor`"]
pub struct SearchActor {
    service: Arc<SearchActorService>,
    turns: Turns,
}

#[async_trait::async_trait]
impl Actor for SearchActor {
    type Input = ();
    type Actions = ();
    type Events = ();
    type ConnParams = ();
    type Action = Raw;

    const CONCURRENT_HTTP_CALLBACKS: bool = true;

    async fn create(ctx: &Ctx<Self>) -> Result<Self> {
        let scope = parse_tenant_actor_key(ctx.key())
            .map_err(|err| anyhow!("invalid search actor key: {err}"))?;
        let service = SearchActorService::new(blob_store()?, scope, SEARCH_DEFAULT_CACHE_BYTES)
            .map_err(|err| anyhow!("init search actor service: {err}"))?;
        Ok(Self {
            service: Arc::new(service),
            turns: Turns::default(),
        })
    }

    async fn on_fetch_response(
        self: Arc<Self>,
        _ctx: Ctx<Self>,
        mut req: Request,
    ) -> Result<ActorHttpResponse> {
        let target = crate::router::RouteTarget::Search(self.service.scope.clone());
        let _actor = match crate::access::admit(&target, &mut req, SEARCH_MAX_BODY_BYTES).await {
            Ok(actor) => actor,
            Err(refused) => return Ok((*refused).into()),
        };
        let follows = match req.uri().path() {
            "/v2/search/query" => true,
            "/v2/search/index" => req.body().is_empty(),
            _ => false,
        };
        if !follows {
            let compacts = req.uri().path() == "/v2/search/compact";
            let _following = if compacts {
                Some(self.turns.follow.lock().await)
            } else {
                None
            };
            return Ok(self.service.handle_http(req).await.into());
        }
        if let Err(behind) = self.turns.caught_up(&self.service).await {
            let (code, message) = match behind {
                Behind::StillCatchingUp => ("search.catching_up", CATCHING_UP),
                Behind::Failed => (
                    "search.index_unavailable",
                    "the search index can't be brought up to date; an operator finds the reason in the log",
                ),
            };
            return Ok(json_refusal_rivet_response(503, code, message).into());
        }
        let answer = self.service.handle_http(req).await;
        self.turns.merge_later(&self.service);
        Ok(answer.into())
    }
}

pub(crate) struct LoadedSegmentHeader {
    object_path: String,
    toc: SegmentToc,
    pub(crate) doc_meta: DocMetaBlock,
}

fn resolve_pins(
    current: Option<&LoadedSearchManifest>,
    req: &SearchIndexRequest,
) -> Result<(AnalyzerPin, Option<EmbeddingPin>), SearchError> {
    if let Some(prev) = current {
        prev.manifest.check_analyzer()?;
        if let Some(req_analyzer) = &req.analyzer
            && *req_analyzer != prev.manifest.analyzer
        {
            return Err(SearchError::PinMismatch(
                "request analyzer pin disagrees with active search manifest".to_owned(),
            ));
        }
        if let Some(req_embedding) = &req.embedding
            && prev.manifest.embedding.as_ref() != Some(req_embedding)
        {
            return Err(SearchError::PinMismatch(
                "request embedding pin disagrees with active search manifest".to_owned(),
            ));
        }
        Ok((
            prev.manifest.analyzer.clone(),
            prev.manifest.embedding.clone(),
        ))
    } else {
        let analyzer = AnalyzerPin::default();
        if req.analyzer.as_ref().is_some_and(|pin| *pin != analyzer) {
            return Err(SearchError::PinMismatch(
                "request analyzer pin isn't the one this release reads words with".to_owned(),
            ));
        }
        Ok((analyzer, req.embedding.clone()))
    }
}

pub(crate) fn resolve_live_doc_refs(
    segments: &[LoadedSegmentHeader],
    manifest: &SearchManifest,
) -> BTreeMap<(String, String), LiveDocRef> {
    let mut latest: BTreeMap<(String, String), LiveDocRef> = BTreeMap::new();
    for (segment_idx, seg) in segments.iter().enumerate() {
        for entry in &seg.doc_meta.docs {
            let key = (entry.object_type.clone(), entry.object_id.clone());
            let cand = LiveDocRef {
                segment_idx,
                doc_id: entry.doc_id,
                version: entry.version,
                commit_seq: entry.commit_seq,
            };
            if selects_live_revision(
                cand,
                latest.get(&key).copied(),
                manifest.tombstones.get(&key).copied(),
            ) {
                latest.insert(key, cand);
            }
        }
    }
    latest
}

fn build_corpus(
    segments: &[LoadedSegmentHeader],
    filter_blocks: &[BTreeMap<String, FilterColBlock>],
    tombstones: &BTreeMap<(String, String), u64>,
    visibility: &VisibilitySet,
    query: &SearchQuery,
) -> AuthorizedCorpus {
    let metas: Vec<&DocMetaBlock> = segments.iter().map(|seg| &seg.doc_meta).collect();
    let filter_refs: Vec<BTreeMap<String, &FilterColBlock>> = filter_blocks
        .iter()
        .map(|map| map.iter().map(|(k, v)| (k.clone(), v)).collect())
        .collect();
    AuthorizedCorpus::resolve(&metas, &filter_refs, tombstones, visibility, query)
}

fn active_segment_indices(corpus: &AuthorizedCorpus) -> BTreeSet<usize> {
    corpus
        .by_location
        .keys()
        .map(|(seg_idx, _doc_id)| *seg_idx)
        .collect()
}

fn collect_term_summaries(
    query_terms: &[(String, u32)],
    dir_blocks: &[BTreeMap<String, Vec<PostingBlockSummary>>],
) -> Vec<Vec<(usize, PostingBlockSummary)>> {
    query_terms
        .iter()
        .map(|(term, _tf)| {
            let mut list = Vec::new();
            for (seg_idx, map) in dir_blocks.iter().enumerate() {
                if let Some(summaries) = map.get(term) {
                    for summary in summaries {
                        list.push((seg_idx, summary.clone()));
                    }
                }
            }
            list
        })
        .collect()
}

fn encode_trigram_hex(tri: [u8; 3]) -> String {
    let [b0, b1, b2] = tri;
    format!("{b0:02x}{b1:02x}{b2:02x}")
}

pub(crate) fn without_records(mut manifest: SearchManifest) -> SearchManifest {
    manifest.followed = None;
    manifest.tombstones.clear();
    manifest
}

fn json_ok<T: Serialize>(value: &T) -> Response {
    match serde_json::to_string(value) {
        Ok(encoded) => json_rivet_response(200, encoded),
        Err(err) => json_refusal_rivet_response(
            500,
            "search.encode_error",
            &format!("failed to encode search response: {err}"),
        ),
    }
}

fn search_error_response(err: &SearchError) -> Response {
    let (status, code) = match err {
        SearchError::ManifestConflict { .. } => (409, "search.manifest_conflict"),
        SearchError::SegmentAlreadyExists(_) => (409, "search.segment_already_exists"),
        SearchError::DimensionMismatch { .. }
        | SearchError::ZeroDimension
        | SearchError::NonFiniteVector
        | SearchError::MissingEmbeddingPin
        | SearchError::InvalidSegment(_)
        | SearchError::InvalidManifest(_)
        | SearchError::PinMismatch(_)
        | SearchError::Codec(_) => (400, "search.invalid_request"),
        SearchError::SnapshotMoved => (503, "search.snapshot_moved"),
        SearchError::Storage(reason) if reason == "cell disclosure unavailable" => {
            (503, "search.cell_unavailable")
        }
        SearchError::DigestMismatch { .. }
        | SearchError::MissingBlock(_)
        | SearchError::Storage(_) => (500, "search.storage_error"),
    };
    json_refusal_rivet_response(status, code, &err.to_string())
}
