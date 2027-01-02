use std::collections::BTreeMap;
use std::ops::Range;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use anyhow::{Result, anyhow};
use norn_api::scope::CellScope;
use norn_cell::search::manifest::{MANIFEST_FORMAT, SearchManifest, SegmentManifestEntry};
use norn_cell::search::segment::{SegmentBuildConfig, sha256_hex};
use norn_cell::search::types::{
    AnalyzerPin, EmbeddingPin, SearchDocument, SearchError, SearchHit, SearchMode, SearchQuery,
    SearchResponse, VisibilitySet,
};
use norn_cell::search::{ReadableRecords, Ready, SealedSegment, SearchSnapshot, SegmentHost};
use rivetkit::action::Raw;
use rivetkit::{Actor, ActorHttpResponse, Ctx, Request, Response};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::access::{Disclosed, Disclosures, SearchPass};
use crate::disclosure_cache::DisclosureCache;
use crate::disclosure_reuse::Stamp;

use crate::blob_store::{
    BlobError, BlockKey, DisaggregatedBlobStore, DisposableByteCache, ObjectVersion, blob_store,
    json_refusal_rivet_response, json_rivet_response, parse_tenant_actor_key, validate_blob_key,
    validate_safe_segment,
};
use crate::meaning::{Meaning, Meanings, ReadText};
use crate::meaning_endpoint::meaning_for;
use crate::search_follow::{Behind, Turns, whole};

const CATCHING_UP: &str =
    "the search index is catching up with the latest saves; send the request again";
#[doc = "`pub const SEARCH_ACTOR: &str`"]
pub const SEARCH_ACTOR: &str = "search";
#[doc = "`pub const SEARCH_DEFAULT_CACHE_BYTES: u64`"]
pub const SEARCH_DEFAULT_CACHE_BYTES: u64 = 67_108_864;
#[doc = "`pub const SEARCH_MAX_BODY_BYTES: usize`"]
pub const SEARCH_MAX_BODY_BYTES: usize = 33_554_432;
const DISCLOSURE_CACHE_BYTES: usize = 33_554_432;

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
    #[serde(default)]
    #[doc = "`pub by_meaning: bool`"]
    pub by_meaning: bool,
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

pub(crate) struct Readership {
    pub(crate) disclosures: Disclosures,
    records: ReadableRecords<Arc<VisibilitySet>>,
    pub(crate) texts: Vec<ReadText>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[doc = "`pub struct GovernedAnswer`"]
pub struct GovernedAnswer {
    #[serde(flatten)]
    #[doc = "`pub words: SearchResponse`"]
    pub words: SearchResponse,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[doc = "`pub related: Option<Vec<SearchHit>>`"]
    pub related: Option<Vec<SearchHit>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[doc = "`pub meaning: Option<Meaning>`"]
    pub meaning: Option<Meaning>,
}

#[derive(Debug)]
#[doc = "`pub struct SearchActorService`"]
pub struct SearchActorService {
    store: Arc<dyn DisaggregatedBlobStore>,
    pub(crate) scope: CellScope,
    pub(crate) prefix: String,
    pub(crate) coordination: Arc<crate::blob_store::StorageScope>,
    cache: DisposableByteCache,
    disclosures: DisclosureCache<Readership>,
    pub(crate) meanings: Meanings,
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
        let meanings = Meanings::new(meaning_for(&scope));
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
            disclosures: DisclosureCache::new(DISCLOSURE_CACHE_BYTES),
            meanings,
            stats: Mutex::new(SearchServiceStats::default()),
            recovered: AtomicBool::new(false),
            damaged: AtomicBool::new(false),
        })
    }

    pub(crate) fn store(&self) -> &dyn DisaggregatedBlobStore {
        self.store.as_ref()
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
        format!("{}/segments/{segment_id}.nsg3", self.prefix)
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
        req.build_config.unwrap_or_default().validate()?;
        let encoded = SealedSegment::build(
            &req.segment_id,
            &analyzer,
            embedding.as_ref(),
            &req.documents,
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

        req.build_config.unwrap_or_default().validate()?;
        let live_docs = SearchSnapshot::open(self, &current.manifest)
            .await?
            .live_documents(self)
            .await?;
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
            let encoded = SealedSegment::rebuild(
                &seg_id,
                &next.analyzer,
                current.manifest.embedding.as_ref(),
                &live_docs,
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

    #[doc = "`pub async fn governed_query(&self, query: &SearchQuery, meant: Option<&[i16]>, headers: &http::HeaderMap, pass: SearchPass) -> Result<GovernedAnswer, SearchError>`\n\n# Errors\n\n`Result<GovernedAnswer, SearchError>`"]
    pub async fn governed_query(
        &self,
        query: &SearchQuery,
        meant: Option<&[i16]>,
        headers: &http::HeaderMap,
        pass: SearchPass,
    ) -> Result<GovernedAnswer, SearchError> {
        let _reader = self.coordination.gate.read().await;
        if query.vector.is_some() {
            return Err(SearchError::PinMismatch(
                "the index makes its own vectors; send text with by_meaning".to_owned(),
            ));
        }
        let Some(loaded) = self.load_manifest().await? else {
            return Ok(GovernedAnswer {
                words: SearchResponse {
                    hits: Vec::new(),
                    total_hits: 0,
                    corrections: Vec::new(),
                },
                related: meant.map(|_| Vec::new()),
                meaning: None,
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
        let stamp = pass
            .stamp(&self.scope, &loaded.sha256)
            .ok_or_else(|| SearchError::InvalidManifest("unreadable manifest digest".to_owned()))?;
        let snapshot = SearchSnapshot::open(self, manifest).await?;
        let readership = match self.disclosures.get(stamp) {
            Some(held) => held,
            None => self.disclose(&snapshot, headers, stamp).await?,
        };
        let (words, skipped) = if query.mode == SearchMode::Trigram {
            let visibility = readership.disclosures.visible(query);
            snapshot.find_substring(self, &visibility, query).await?
        } else {
            snapshot.answer(self, &readership.records, query).await?
        };
        self.record_wand_skips(skipped);
        let related = match meant {
            Some(meant) => {
                self.related(&snapshot, &readership, query, meant, &words.hits)
                    .await?
            }
            None => None,
        };
        Ok(GovernedAnswer {
            words,
            related,
            meaning: None,
        })
    }

    async fn disclose(
        &self,
        snapshot: &SearchSnapshot<'_>,
        headers: &http::HeaderMap,
        asked: Stamp,
    ) -> Result<Arc<Readership>, SearchError> {
        let Disclosed {
            readable,
            authority,
        } = crate::access::search_disclosures(&self.scope, headers, snapshot.live_records())
            .await?;
        let locations: Vec<_> = readable.keys().copied().collect();
        let docs = snapshot.stored_fields(self, locations).await?;
        let disclosures = Disclosures::gather(readable, &docs);
        let records = snapshot.readable(disclosures.whole());
        let live = snapshot.live_records();
        let texts = self.meanings.texts(&live, &docs, &disclosures.whole());
        let weight = texts.iter().fold(
            disclosures.weight().saturating_add(records.size()),
            |sum, text| sum.saturating_add(text.size()),
        );
        let readership = Arc::new(Readership {
            disclosures,
            records,
            texts,
        });
        self.disclosures
            .insert(Stamp { authority, ..asked }, weight, &readership);
        Ok(readership)
    }

    async fn asked_meaning(&self, request: &Request) -> Option<Vec<i16>> {
        let asked: SearchQueryRequest = serde_json::from_slice(request.body()).ok()?;
        if asked.by_meaning {
            self.meant(&asked.query).await
        } else {
            None
        }
    }

    async fn handle_http(
        &self,
        request: Request,
        meant: Option<Vec<i16>>,
        pass: SearchPass,
    ) -> Response {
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
                let answer = self
                    .governed_query(&req.query, meant.as_deref(), request.headers(), pass)
                    .await;
                match answer {
                    Ok(mut answer) => {
                        answer.meaning = req.by_meaning.then_some(match &answer.related {
                            Some(_) => Meaning::Used,
                            None if meant.is_some() => Meaning::CatchingUp,
                            None => Meaning::Unavailable,
                        });
                        json_ok(&answer)
                    }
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
        encoded: &SealedSegment,
    ) -> Result<SegmentManifestEntry, SearchError> {
        validate_safe_segment("segment_id", encoded.segment_id())
            .map_err(|err| SearchError::InvalidSegment(err.to_string()))?;
        let object_path = self.segment_key(encoded.segment_id());
        self.validate_segment_path(&object_path)?;
        let total_bytes = u64::try_from(encoded.bytes().len())
            .map_err(|_err| SearchError::InvalidSegment("segment length overflow".to_owned()))?;
        Ok(SegmentManifestEntry {
            segment_id: encoded.segment_id().to_owned(),
            object_path,
            whole_sha256: encoded.whole_sha256().to_owned(),
            toc_sha256: encoded.toc_sha256().to_owned(),
            header_len: encoded.header_len(),
            total_bytes,
            doc_count: encoded.doc_count(),
        })
    }

    pub(crate) async fn publish_segment(&self, encoded: &SealedSegment) -> Result<(), SearchError> {
        let object_path = self.segment_key(encoded.segment_id());
        match self
            .store
            .put_create(&object_path, encoded.bytes().to_vec())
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
                if sha256_hex(&existing) != encoded.whole_sha256() {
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

    fn counters(&self) -> MutexGuard<'_, SearchServiceStats> {
        self.stats.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn record_remote_get(&self, bytes_len: usize) {
        let mut stats = self.counters();
        stats.remote_gets = stats.remote_gets.saturating_add(1);
        stats.remote_bytes = stats
            .remote_bytes
            .saturating_add(u64::try_from(bytes_len).unwrap_or(u64::MAX));
    }

    fn record_wand_skips(&self, skipped: u64) {
        let mut stats = self.counters();
        stats.blocks_skipped_wand = stats.blocks_skipped_wand.saturating_add(skipped);
    }
}

impl SegmentHost for SearchActorService {
    async fn read(
        &self,
        object_path: &str,
        _digest: &str,
        range: Range<u64>,
    ) -> Result<Vec<u8>, SearchError> {
        self.validate_segment_path(object_path)?;
        let read = self
            .store
            .get_range(object_path, range.start, range.end)
            .await;
        let bytes = match read {
            Ok(bytes) => bytes,
            Err(err) => {
                let held = self.store.len(object_path).await;
                let lost = matches!(held, Err(BlobError::NotFound(_)))
                    || held.is_ok_and(|held| held < range.end);
                if lost && self.is_named(object_path).await {
                    self.damaged.store(true, Ordering::Release);
                }
                return Err(SearchError::Storage(err.to_string()));
            }
        };
        self.record_remote_get(bytes.len());
        Ok(bytes)
    }

    fn held(&self, object_path: &str, digest: &str, part: &str) -> Option<Ready> {
        let held = self.cache.ready(&BlockKey::part(object_path, digest, part));
        let mut stats = self.counters();
        if held.is_some() {
            stats.cache_hits = stats.cache_hits.saturating_add(1);
        } else {
            stats.cache_misses = stats.cache_misses.saturating_add(1);
        }
        held
    }

    fn hold(&self, object_path: &str, digest: &str, part: &str, bytes: usize, value: Ready) {
        let key = BlockKey::part(object_path, digest, part);
        self.cache.insert_ready(key, bytes, value);
        let mut stats = self.counters();
        stats.blocks_fetched = stats.blocks_fetched.saturating_add(1);
    }

    fn refuse(&self, _object_path: &str, _digest: &str, _range: Range<u64>) {
        self.damaged.store(true, Ordering::Release);
        let mut stats = self.counters();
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
        let pass = match crate::access::admit_search(&target, &mut req, SEARCH_MAX_BODY_BYTES).await
        {
            Ok((_actor, pass)) => pass,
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
            return Ok(self.service.handle_http(req, None, pass).await.into());
        }
        let (followed, meant) = tokio::join!(
            self.turns.caught_up(&self.service),
            self.service.asked_meaning(&req)
        );
        if let Err(behind) = followed {
            let (code, message) = match behind {
                Behind::StillCatchingUp => ("search.catching_up", CATCHING_UP),
                Behind::Failed => (
                    "search.index_unavailable",
                    "the search index can't be brought up to date; an operator finds the reason in the log",
                ),
            };
            return Ok(json_refusal_rivet_response(503, code, message).into());
        }
        let pass = match crate::access::search_pass(&self.service.scope, req.headers()).await {
            Ok(pass) => pass,
            Err(refused) => return Ok((*refused).into()),
        };
        let answer = self.service.handle_http(req, meant, pass).await;
        self.turns.merge_later(&self.service);
        self.turns.fill_later(&self.service);
        Ok(answer.into())
    }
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
