#![doc = module_path!()]
#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::panic,
    reason = "integration test helpers and assertions"
)]

use crate::signed;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use anyhow::Result;
use http::{HeaderMap, StatusCode};
use norn_api::scope::CellScope;
use norn_cell::lake_store::manifest::{
    BLOCK_SIDECAR_HEADER_BYTES, BlockDigestIndex, BlockDigestSidecar, BlockDigestSource,
    BoundScalar, ColumnBounds, ColumnRange, LAKE_MANIFEST_FORMAT_V1, LAKE_MANIFEST_FORMAT_V2,
    LakeStoreError, MANIFEST_FILENAME, MIN_BLOCK_SIZE, SegmentDescriptor, SegmentKind,
    SegmentLayout, SegmentManifest, SegmentProvenance, SegmentTier, SnapshotPin, sha256_hex,
};
use norn_cell::search::segment::SegmentBuildConfig;
use norn_cell::search::types::{FilterPredicate, SearchDocument, SearchMode, SearchQuery};
use norn_cell_rivet::access::{Admission, SearchPass};
use norn_cell_rivet::analytics_actor::{
    ANALYTICS_DEFAULT_CACHE_BYTES, ANALYTICS_MAX_INLINE_PAYLOAD_BYTES, AnalyticsActorService,
    PublishSegmentRequest, PublishStagedSegmentRequest,
};
use norn_cell_rivet::blob_store::{
    BlobError, BlobUpload, DisaggregatedBlobStore, InMemoryBlobStore, LocalFsBlobStore,
    ObjectVersion, StorageScope,
};
use norn_cell_rivet::router::{RouteTarget, parse_route_target};
use norn_cell_rivet::search_actor::{
    SEARCH_DEFAULT_CACHE_BYTES, SearchActorService, SearchCompactRequest, SearchIndexRequest,
    SearchQueryRequest, SearchTombstone,
};
use norn_cell_rivet::services::StorageServices;

fn demo_scope() -> CellScope {
    CellScope {
        org_id: "org_acme".to_owned(),
        environment_id: "prod".to_owned(),
    }
}

fn make_search_doc(
    doc_id: u32,
    object_id: &str,
    version: u64,
    commit_seq: u64,
    title: &str,
    body: &str,
) -> SearchDocument {
    SearchDocument {
        doc_id,
        object_type: "doc.Note".to_owned(),
        object_id: object_id.to_owned(),
        version,
        commit_seq,
        text_fields: BTreeMap::from([
            ("title".to_owned(), title.to_owned()),
            ("body".to_owned(), body.to_owned()),
        ]),
        filter_fields: BTreeMap::from([("status".to_owned(), "active".to_owned())]),
        embedding: None,
    }
}

fn make_snapshot_pin(scope: &CellScope, commit_seq: u64) -> SnapshotPin {
    SnapshotPin {
        org_id: scope.org_id.clone(),
        environment_id: scope.environment_id.clone(),
        world: "main".to_owned(),
        frontier_commit_seq: commit_seq,
        definitions_version: 1,
        model_hash: "a".repeat(64),
        policy_hash: "b".repeat(64),
    }
}

#[test]
fn router_parses_specialized_actor_targets_and_rejects_traversal() {
    let search = parse_route_target("/v2/search/query", "orgId=org_acme&environmentId=prod")
        .expect("valid search query route");
    assert_eq!(search, RouteTarget::Search(demo_scope()));

    let analytics = parse_route_target("/v2/analytics/range", "orgId=org_acme&environmentId=prod")
        .expect("valid analytics range route");
    assert_eq!(analytics, RouteTarget::Analytics(demo_scope()));

    let cell = parse_route_target(
        "/v2/actions/code.judge_git_push",
        "orgId=org_acme&environmentId=prod",
    )
    .expect("valid cell action route");
    assert_eq!(cell, RouteTarget::Cell(demo_scope()));
    assert_eq!(
        parse_route_target(
            "/v2/actions/code.judge_git_push",
            "orgId=org..acme&environmentId=prod"
        )
        .unwrap(),
        RouteTarget::Cell(CellScope {
            org_id: "org..acme".to_owned(),
            environment_id: "prod".to_owned()
        })
    );

    for path in ["/v2/search/query", "/v2/analytics/manifest", "/v1/labels"] {
        for query in [
            "",
            "orgId=org_acme",
            "orgId=org_acme&%6FrgId=other&environmentId=prod",
            "orgId=org_acme&environmentId=prod&environmentId=test",
        ] {
            assert!(parse_route_target(path, query).is_err(), "{path}?{query}");
        }
    }
    for path in ["/v2/search/index", "/v2/analytics/range"] {
        assert!(parse_route_target(path, "orgId=manifest.json&environmentId=prod").is_err());
    }
    for bad_path in [
        "/v2/search/../escape",
        "/v2/analytics/../escape",
        "/v2/search/%2e%2e/escape",
        "/v2/analytics/%2E%2e/escape",
    ] {
        assert!(
            parse_route_target(bad_path, "orgId=org_acme&environmentId=prod").is_err(),
            "expected traversal path `{bad_path}` to be rejected"
        );
    }

    assert!(
        parse_route_target("/v2/search/query", "orgId=../escape&environmentId=prod").is_err(),
        "expected invalid orgId query param to be rejected"
    );
}

#[tokio::test]
async fn specialized_routes_require_cell_policy_before_forwarding() -> Result<()> {
    use rivetkit::client::{Client, ClientConfig};
    let client = Client::new(ClientConfig::new("http://default:t@127.0.0.1:1".to_owned()));
    let router = Arc::new(norn_cell_rivet::router::Router::new(
        client.clone(),
        Vec::new(),
    ));
    let enabled = Arc::new(norn_cell_rivet::router::Router::new_with_storage(
        client,
        Vec::new(),
        StorageServices {
            analytics: true,
            search: true,
            agents: true,
        },
    ));
    for (method, path) in [
        ("POST", "/v2/search/query?orgId=org_acme&environmentId=prod"),
        ("GET", "/v2/agents/status?orgId=org_acme&environmentId=prod"),
        (
            "GET",
            "/v2/analytics/manifest?orgId=org_acme&environmentId=prod",
        ),
    ] {
        for (host, status) in [
            (&router, StatusCode::NOT_FOUND),
            (&enabled, StatusCode::FORBIDDEN),
        ] {
            let request = http::Request::builder()
                .method(method)
                .uri(path)
                .header("x-norn-roles", "admin")
                .body(axum::body::Body::empty())?;
            assert_eq!(Arc::clone(host).serve(request).await.status(), status);
        }
    }
    Ok(())
}

fn search_test_build_config() -> SegmentBuildConfig {
    SegmentBuildConfig {
        posting_block_size: 1,
        doc_store_block_size: 2,
        vector_block_size: 4,
        term_buckets: 4,
        trigram_buckets: 4,
    }
}

async fn build_search_service_with_docs(
    scope: CellScope,
    docs: Vec<SearchDocument>,
) -> Result<SearchActorService> {
    let store: Arc<dyn DisaggregatedBlobStore> = Arc::new(InMemoryBlobStore::new());
    let svc = SearchActorService::new(store, scope, SEARCH_DEFAULT_CACHE_BYTES)?;
    svc.index_segment(&SearchIndexRequest {
        world: "main".to_owned(),
        frontier_commit_seq: 1,
        policy_hash: "p".repeat(64),
        segment_id: "seg-1".to_owned(),
        analyzer: None,
        embedding: None,
        build_config: Some(search_test_build_config()),
        documents: docs,
        tombstones: Vec::new(),
    })
    .await?;
    Ok(svc)
}

#[tokio::test]
async fn search_rejects_unqueryable_world_and_reclaims_replaced_segments() -> Result<()> {
    let store: Arc<dyn DisaggregatedBlobStore> = Arc::new(InMemoryBlobStore::new());
    let service =
        SearchActorService::new(Arc::clone(&store), demo_scope(), SEARCH_DEFAULT_CACHE_BYTES)?;
    let mut request = SearchIndexRequest {
        world: "draft".to_owned(),
        frontier_commit_seq: 1,
        policy_hash: "p".repeat(64),
        segment_id: "initial".to_owned(),
        analyzer: None,
        embedding: None,
        build_config: Some(search_test_build_config()),
        documents: vec![make_search_doc(0, "item", 1, 1, "title", "body")],
        tombstones: Vec::new(),
    };
    assert!(service.index_segment(&request).await.is_err());
    assert!(matches!(
        store.get(&service.segment_key("initial")).await,
        Err(BlobError::NotFound(_))
    ));
    assert!(service.load_manifest().await?.is_none());
    request.world = "main".to_owned();
    let orphan = service.segment_key("initial");
    store.put_create(&orphan, b"abandoned".to_vec()).await?;
    store
        .put_create(
            &format!("pending/{}", service.manifest_key()),
            norn_canonical::canonical_json_of(&[orphan])?,
        )
        .await?;
    service.index_segment(&request).await?;
    let other =
        SearchActorService::new(Arc::clone(&store), demo_scope(), SEARCH_DEFAULT_CACHE_BYTES)?;
    for (old, new) in [
        ("initial", "compact-g00000003"),
        ("compact-g00000003", "compact-g00000003-1"),
    ] {
        other
            .compact(&SearchCompactRequest {
                compacted_segment_id: (old == "initial").then(|| new.to_owned()),
                build_config: Some(search_test_build_config()),
            })
            .await?;
        assert!(matches!(
            store.get(&service.segment_key(old)).await,
            Err(BlobError::NotFound(_))
        ));
        assert!(store.get(&service.segment_key(new)).await.is_ok());
    }
    Ok(())
}

#[test]
fn wire_search_query_request_drops_untrusted_visibility() -> Result<()> {
    let request = SearchQueryRequest {
        query: SearchQuery {
            mode: SearchMode::HybridRrf,
            text: Some("ledger".to_owned()),
            vector: None,
            substring: Some("ledger".to_owned()),
            filters: Vec::new(),
            top_k: 1,
            include_snippets: false,
            fix_typos: false,
        },
        by_meaning: false,
        visibility: vec![("doc.Note".to_owned(), "note-0".to_owned())],
        field_masks: Vec::new(),
    };
    let untrusted: SearchQueryRequest = serde_json::from_value(serde_json::to_value(&request)?)?;
    assert_eq!(untrusted.visibility, Vec::<(String, String)>::new());
    Ok(())
}

const AUTHORITY: &str = norn_api::runtime::DISCLOSURE_AUTHORITY_HEADER;

async fn admitted(headers: &HeaderMap) -> SearchPass {
    match norn_cell_rivet::access::admission(&demo_scope(), headers).await {
        Admission::Open(pass) => pass,
        Admission::Ended(_) | Admission::Denied | Admission::SignedOut | Admission::Unanswered => {
            panic!("the caller was not admitted")
        }
    }
}

async fn asked(
    service: &SearchActorService,
    query: &SearchQuery,
    headers: &HeaderMap,
) -> std::result::Result<norn_cell::search::SearchResponse, norn_cell::search::SearchError> {
    let pass = admitted(headers).await;
    Ok(service
        .governed_query(query, None, headers, pass)
        .await?
        .words)
}

static ADMISSIONS: AtomicU64 = AtomicU64::new(0);
static PROJECTIONS: AtomicU64 = AtomicU64::new(0);
static LEFT: AtomicBool = AtomicBool::new(false);
static REBOUND: AtomicBool = AtomicBool::new(false);
static ONCE_REQUESTS: AtomicU64 = AtomicU64::new(0);
static CHANGING_REQUESTS: AtomicU64 = AtomicU64::new(0);

async fn assert_hybrid_count_beyond_fusion_window(
    headers: &HeaderMap,
    issue: &impl Fn(&str) -> String,
) -> Result<()> {
    let docs: Vec<_> = (0..65)
        .map(|i| make_search_doc(i, &format!("note-{i}"), 1, 1, "ledger", "ledger"))
        .collect();
    let svc = build_search_service_with_docs(demo_scope(), docs).await?;
    let query = SearchQuery {
        mode: SearchMode::HybridRrf,
        text: Some("ledger".to_owned()),
        vector: None,
        substring: Some("ledger".to_owned()),
        filters: Vec::new(),
        top_k: 1,
        include_snippets: false,
        fix_typos: false,
    };
    let mut authorized = headers.clone();
    authorized.insert("authorization", issue("viewer").parse()?);
    let response = asked(&svc, &query, &authorized).await?;
    assert_eq!(response.hits.len(), 1);
    assert_eq!(response.total_hits, 65);
    let mut single = query;
    single.text = None;
    let single_response = asked(&svc, &single, &authorized).await?;
    assert_eq!(single_response.total_hits, 65);
    let mut once = headers.clone();
    once.insert("authorization", issue("once").parse()?);
    assert_eq!(asked(&svc, &single, &once).await?.total_hits, 64);
    assert_eq!(ONCE_REQUESTS.load(Ordering::Relaxed), 4);
    for role in ["changed", "replaced", "redefined"] {
        let mut moved = headers.clone();
        moved.insert("authorization", issue(role).parse()?);
        assert!(matches!(
            asked(&svc, &single, &moved).await,
            Err(norn_cell::search::SearchError::SnapshotMoved)
        ));
    }
    assert_eq!(CHANGING_REQUESTS.load(Ordering::Relaxed), 6);
    let mut truncated = headers.clone();
    truncated.insert("authorization", issue("truncated").parse()?);
    assert!(matches!(
        asked(&svc, &single, &truncated).await,
        Err(norn_cell::search::SearchError::Storage(_))
    ));
    assert_eq!(single_response.hits.len(), 1);
    let mut misbound = headers.clone();
    misbound.insert("authorization", issue("misbound").parse()?);
    assert_eq!(asked(&svc, &single, &misbound).await?.total_hits, 60);
    REBOUND.store(true, Ordering::Relaxed);
    assert_eq!(asked(&svc, &single, &misbound).await?.total_hits, 65);
    let mut denied = headers.clone();
    denied.insert("authorization", issue("member").parse()?);
    assert_eq!(asked(&svc, &single, &denied).await?.total_hits, 0);
    Ok(())
}

async fn assert_search_non_interference_warm_revocation_and_compaction(
    headers: &HeaderMap,
    issue: &impl Fn(&str) -> String,
) -> Result<()> {
    let scope = demo_scope();
    let public_docs = vec![
        make_search_doc(0, "pub-1", 1, 1, "Quantum Ledger", "alpha beta ledger"),
        make_search_doc(1, "pub-2", 1, 1, "Ordinary Note", "alpha ordinary note"),
    ];
    let mut mixed_docs = public_docs.clone();
    mixed_docs.push(make_search_doc(
        2,
        "secret-1",
        1,
        1,
        "Secret Ledger",
        "alpha alpha alpha ledger secret",
    ));
    mixed_docs.push(make_search_doc(
        3,
        "secret-2",
        1,
        1,
        "Hidden Ledger",
        "beta ledger classified",
    ));

    let svc_a = build_search_service_with_docs(scope.clone(), public_docs).await?;
    let svc_b = build_search_service_with_docs(scope, mixed_docs).await?;

    let query = SearchQuery {
        mode: SearchMode::Bm25Wand,
        text: Some("alpha ledger".to_owned()),
        vector: None,
        substring: None,
        filters: Vec::new(),
        top_k: 5,
        include_snippets: true,
        fix_typos: false,
    };
    let mut viewer = headers.clone();
    viewer.insert("authorization", issue("viewer").parse()?);
    let mut limited_headers = headers.clone();
    limited_headers.insert("authorization", issue("limited").parse()?);

    let resp_a = asked(&svc_a, &query, &viewer).await?;
    let resp_b = asked(&svc_b, &query, &viewer).await?;

    assert_eq!(resp_a.total_hits, 2);
    assert_eq!(resp_b.total_hits, resp_a.total_hits);
    assert_eq!(
        serde_json::to_value(&resp_a)?,
        serde_json::to_value(&resp_b)?
    );
    let mut limited = query.clone();
    assert_eq!(
        asked(&svc_b, &limited, &limited_headers).await?.total_hits,
        0
    );
    limited.mode = SearchMode::Trigram;
    limited.text = None;
    limited.substring = Some("quantum".into());
    assert_eq!(
        asked(&svc_b, &limited, &limited_headers).await?.total_hits,
        1
    );
    limited.substring = Some("alpha".into());
    assert_eq!(
        asked(&svc_b, &limited, &limited_headers).await?.total_hits,
        0
    );
    assert_eq!(resp_a.hits.len(), 2);
    assert_eq!(resp_b.hits.len(), 2);
    for (hit_a, hit_b) in resp_a.hits.iter().zip(&resp_b.hits) {
        assert_eq!(hit_a.object_id, hit_b.object_id);
        assert!((hit_a.score - hit_b.score).abs() < 1e-12);
    }

    assert_search_revocation_and_compaction(&svc_b, &query, headers, issue).await?;
    Ok(())
}

async fn assert_search_revocation_and_compaction(
    svc: &SearchActorService,
    query: &SearchQuery,
    headers: &HeaderMap,
    issue: &impl Fn(&str) -> String,
) -> Result<()> {
    assert!(svc.cache().stats().cached_bytes > 0);
    let mut revoked_headers = headers.clone();
    revoked_headers.insert("authorization", issue("revoked").parse()?);
    let revoked_resp = asked(svc, query, &revoked_headers).await?;
    assert_eq!(revoked_resp.total_hits, 1);
    assert_eq!(revoked_resp.hits.len(), 1);
    assert_eq!(revoked_resp.hits[0].object_id, "pub-2");
    assert!(svc.stats().cache_hits > 0);

    let mut update = SearchIndexRequest {
        world: "main".to_owned(),
        frontier_commit_seq: 2,
        policy_hash: "p".repeat(64),
        segment_id: "seg-2".to_owned(),
        analyzer: None,
        embedding: None,
        build_config: Some(search_test_build_config()),
        documents: vec![make_search_doc(
            0,
            "pub-3",
            1,
            2,
            "Third Ledger",
            "alpha ledger third",
        )],
        tombstones: vec![SearchTombstone {
            object_type: "doc.Note".to_owned(),
            object_id: "secret-1".to_owned(),
            version: 1,
        }],
    };
    update.frontier_commit_seq = 1;
    assert!(svc.index_segment(&update).await.is_err());
    update.frontier_commit_seq = 2;
    update.world = "wrong".to_owned();
    assert!(svc.index_segment(&update).await.is_err());
    update.world = "main".to_owned();
    update.documents[0]
        .text_fields
        .insert("title".to_owned(), "Corrected Ledger".to_owned());
    svc.index_segment(&update).await?;
    update.frontier_commit_seq = 1;
    update.documents[0].commit_seq = 1;
    update.segment_id = "regressed".to_owned();
    assert!(svc.index_segment(&update).await.is_err());

    let compacted = svc
        .compact(&SearchCompactRequest {
            compacted_segment_id: Some("seg-compact-1".to_owned()),
            build_config: Some(search_test_build_config()),
        })
        .await?;
    assert_eq!(compacted.generation, 3);
    assert_eq!(compacted.segment_count, 1);
    assert_eq!(compacted.live_doc_count, 4);
    let mut secret_headers = headers.clone();
    secret_headers.insert("authorization", issue("secret_reader").parse()?);
    let private = asked(
        svc,
        &SearchQuery {
            text: Some("ledger".to_owned()),
            ..query.clone()
        },
        &secret_headers,
    )
    .await?;
    assert_eq!(private.total_hits, 1);
    assert_eq!(private.hits[0].object_id, "secret-2");
    assert!(
        svc.load_manifest()
            .await?
            .unwrap()
            .manifest
            .is_tombstoned("doc.Note", "secret-1", 1)
    );

    let mut viewer_headers = headers.clone();
    viewer_headers.insert("authorization", issue("viewer").parse()?);
    let after_compact = asked(svc, query, &viewer_headers).await?;
    assert_eq!(after_compact.total_hits, 3);

    assert_late_writes_keep_the_deletion(svc, update).await
}

async fn assert_late_writes_keep_the_deletion(
    svc: &SearchActorService,
    mut update: SearchIndexRequest,
) -> Result<()> {
    update.frontier_commit_seq = 2;
    update.tombstones.clear();
    for (segment, version, live) in [("seg-late", 1, 4), ("seg-newer", 2, 5)] {
        update.segment_id = segment.to_owned();
        update.documents = vec![make_search_doc(
            0,
            "secret-1",
            version,
            2,
            "Late Ledger",
            "alpha ledger late",
        )];
        svc.index_segment(&update).await?;
        let compacted = svc
            .compact(&SearchCompactRequest {
                compacted_segment_id: None,
                build_config: Some(search_test_build_config()),
            })
            .await?;
        assert_eq!(compacted.live_doc_count, live);
        let kept = svc.load_manifest().await?.unwrap().manifest.tombstones;
        assert_eq!(
            kept,
            BTreeMap::from([(("doc.Note".to_owned(), "secret-1".to_owned()), 1)])
        );
    }
    Ok(())
}

#[tokio::test]
async fn analytics_actor_service_verified_range_reads_and_pin_safe_gc() -> Result<()> {
    let store: Arc<dyn DisaggregatedBlobStore> = Arc::new(InMemoryBlobStore::new());
    let scope = demo_scope();
    let svc = AnalyticsActorService::new(
        Arc::clone(&store),
        scope.clone(),
        ANALYTICS_DEFAULT_CACHE_BYTES,
    )?;

    let payload_len = usize::try_from(MIN_BLOCK_SIZE)
        .unwrap()
        .saturating_mul(2)
        .saturating_add(512);
    let payload: Vec<u8> = (0..payload_len)
        .map(|i| u8::try_from(i.checked_rem(251).unwrap_or(0)).unwrap_or(0))
        .collect();

    let mut request = PublishSegmentRequest {
        segment_id: "seg-001".to_owned(),
        kind: SegmentKind::Parquet,
        object_path: "segments/seg-001.parquet".to_owned(),
        block_size: MIN_BLOCK_SIZE,
        payload: payload.clone(),
        row_count: 100,
        snapshot: make_snapshot_pin(&scope, 10),
        layout: None,
        supersede_segment_ids: Vec::new(),
        tombstone_segment_ids: Vec::new(),
    };
    let mut oversized = request.clone();
    oversized.payload = vec![1_u8; ANALYTICS_MAX_INLINE_PAYLOAD_BYTES.saturating_add(1)];
    assert!(matches!(
        svc.publish_segment(&oversized).await,
        Err(LakeStoreError::InvalidManifest(_))
    ));
    let original = request.object_path.clone();
    request.object_path = "manifest.json/sub".to_owned();
    assert!(svc.publish_segment(&request).await.is_err());
    request.object_path = original;
    request.segment_id.clear();
    assert!(svc.publish_segment(&request).await.is_err());
    assert!(matches!(
        store.get(&svc.scoped_key(&request.object_path)?).await,
        Err(BlobError::NotFound(_))
    ));
    request.segment_id = "seg-001".to_owned();
    store
        .put_create(
            &svc.scoped_key(&request.object_path)?,
            b"abandoned".to_vec(),
        )
        .await?;
    let gen1 = svc.publish_segment(&request).await?;
    assert_eq!(gen1.manifest.format, LAKE_MANIFEST_FORMAT_V2);
    let first = svc.load_and_pin_manifest().await?.unwrap().0;
    let second = svc.load_and_pin_manifest().await?.unwrap().0;
    assert!(Arc::ptr_eq(&first, &second));
    assert_eq!(gen1.manifest.generation, 1);
    let loaded = svc
        .load_manifest()
        .await?
        .expect("manifest must exist after publication");
    assert_eq!(loaded.sha256, gen1.sha256);

    let cold = svc.read_verified_range("seg-001", 4_000, 4_300).await?;
    assert_eq!(cold.generation, 1);
    assert_eq!(cold.data, payload[4_000..4_300]);
    assert_eq!(svc.stats().remote_gets, 1);
    assert_eq!(svc.stats().cache.hits, 0);

    let warm = svc.read_verified_range("seg-001", 4_000, 4_300).await?;
    assert_eq!(warm.data, payload[4_000..4_300]);
    assert_eq!(svc.stats().remote_gets, 1);
    assert_eq!(svc.stats().cache.hits, 2);

    assert_analytics_pin_safe_gc(&svc, &store, &scope).await?;
    assert_analytics_staged_sidecar_lifecycle(&svc, &store, &scope).await?;
    assert_analytics_v1_manifest_upgrade(&scope).await?;
    request.segment_id = "seg-reuse".to_owned();
    request.snapshot = make_snapshot_pin(&scope, 80);
    assert!(svc.publish_segment(&request).await.is_err());
    request.object_path.make_ascii_uppercase();
    assert!(svc.publish_segment(&request).await.is_err());
    Ok(())
}

#[derive(Debug)]
struct ConflictOnceBlobStore {
    inner: Arc<dyn DisaggregatedBlobStore>,
    fail_manifest_cas: std::sync::atomic::AtomicBool,
}

#[async_trait::async_trait]
impl DisaggregatedBlobStore for ConflictOnceBlobStore {
    fn storage_scope(&self, prefix: &str) -> Arc<StorageScope> {
        self.inner.storage_scope(prefix)
    }

    async fn put_create(&self, key: &str, bytes: Vec<u8>) -> Result<ObjectVersion, BlobError> {
        self.inner.put_create(key, bytes).await
    }

    async fn put_cas(
        &self,
        key: &str,
        expected: Option<&ObjectVersion>,
        bytes: Vec<u8>,
    ) -> Result<ObjectVersion, BlobError> {
        if key.ends_with(MANIFEST_FILENAME) && self.fail_manifest_cas.swap(false, Ordering::AcqRel)
        {
            return Err(BlobError::PreconditionFailed(
                "injected CAS conflict".to_owned(),
            ));
        }
        self.inner.put_cas(key, expected, bytes).await
    }

    async fn get(&self, key: &str) -> Result<(Vec<u8>, ObjectVersion), BlobError> {
        self.inner.get(key).await
    }

    async fn get_range(&self, key: &str, start: u64, end: u64) -> Result<Vec<u8>, BlobError> {
        self.inner.get_range(key, start, end).await
    }

    async fn delete(&self, key: &str) -> Result<bool, BlobError> {
        self.inner.delete(key).await
    }

    async fn len(&self, key: &str) -> Result<u64, BlobError> {
        self.inner.len(key).await
    }

    async fn begin_upload(&self, key: &str) -> Result<Box<dyn BlobUpload>, BlobError> {
        self.inner.begin_upload(key).await
    }
}

fn sample_staged_layout() -> SegmentLayout {
    SegmentLayout {
        object_type: "ledger.Entry".to_owned(),
        compartment: "restricted".to_owned(),
        tier: SegmentTier::ColdFinalized,
        layout_version: 1,
        sort_keys: vec!["account_id".to_owned(), "posted_at".to_owned()],
        time_bucket: Some("2025-03".to_owned()),
        provenance: SegmentProvenance::ObservedWithFindings { open_findings: 2 },
        bounds: BTreeMap::from([(
            "amount".to_owned(),
            ColumnBounds {
                range: Some(ColumnRange {
                    min: BoundScalar::Decimal {
                        unscaled: "100".to_owned(),
                        scale: 2,
                    },
                    max: BoundScalar::Decimal {
                        unscaled: "9900".to_owned(),
                        scale: 2,
                    },
                }),
                null_count: 1,
            },
        )]),
    }
}

async fn assert_staged_publish_rejects_corrupt_bytes_and_whole_digest(
    svc: &AnalyticsActorService,
    store: &Arc<dyn DisaggregatedBlobStore>,
    scope: &CellScope,
    staged_payload: &[u8],
    sidecar: BlockDigestSidecar,
) -> Result<()> {
    let seg_key = svc.scoped_key("segments/seg-004.parquet")?;
    let mut bad_sidecar = sidecar.clone();
    bad_sidecar.index_sha256 = "0".repeat(64);
    let mut staged_req = PublishStagedSegmentRequest {
        segment_id: "seg-004".to_owned(),
        kind: SegmentKind::Parquet,
        object_path: "segments/seg-004.parquet".to_owned(),
        index: BlockDigestSource::Sidecar(bad_sidecar),
        row_count: 500,
        snapshot: make_snapshot_pin(scope, 40),
        layout: Some(sample_staged_layout()),
        supersede_segment_ids: Vec::new(),
        tombstone_segment_ids: Vec::new(),
    };
    assert!(matches!(
        svc.publish_staged_segment(&staged_req).await,
        Err(LakeStoreError::DigestMismatch { .. })
    ));

    let mut wrong_whole = sidecar.clone();
    wrong_whole.whole_sha256 = "f".repeat(64);
    staged_req.index = BlockDigestSource::Sidecar(wrong_whole);
    assert!(matches!(
        svc.publish_staged_segment(&staged_req).await,
        Err(LakeStoreError::DigestMismatch { .. })
    ));

    staged_req.index = BlockDigestSource::Sidecar(BlockDigestSidecar {
        total_bytes: sidecar.total_bytes.saturating_add(1),
        ..sidecar.clone()
    });
    assert!(matches!(
        svc.publish_staged_segment(&staged_req).await,
        Err(LakeStoreError::InvalidManifest(_) | LakeStoreError::InvalidBlockIndex(_))
    ));

    let (orig_seg, seg_ver) = store.get(&seg_key).await?;
    let mut corrupt_seg = orig_seg.clone();
    corrupt_seg[5_000] ^= 0xFF;
    store.put_cas(&seg_key, Some(&seg_ver), corrupt_seg).await?;
    staged_req.index = BlockDigestSource::Sidecar(sidecar.clone());
    assert!(matches!(
        svc.publish_staged_segment(&staged_req).await,
        Err(LakeStoreError::DigestMismatch { .. })
    ));
    let (_, corrupt_ver) = store.get(&seg_key).await?;
    store
        .put_cas(&seg_key, Some(&corrupt_ver), orig_seg)
        .await?;

    let sidecar_key = svc.scoped_key("segments/seg-004.blocks")?;
    let (orig_sidecar, sidecar_ver) = store.get(&sidecar_key).await?;
    let mut forged_block_sidecar = orig_sidecar.clone();
    forged_block_sidecar[BLOCK_SIDECAR_HEADER_BYTES] ^= 0xFF;
    let forged_meta = BlockDigestSidecar {
        index_sha256: sha256_hex(&forged_block_sidecar),
        ..sidecar.clone()
    };
    store
        .put_cas(&sidecar_key, Some(&sidecar_ver), forged_block_sidecar)
        .await?;
    staged_req.index = BlockDigestSource::Sidecar(forged_meta);
    assert!(matches!(
        svc.publish_staged_segment(&staged_req).await,
        Err(LakeStoreError::DigestMismatch { .. })
    ));
    let (_, forged_ver) = store.get(&sidecar_key).await?;
    store
        .put_cas(&sidecar_key, Some(&forged_ver), orig_sidecar)
        .await?;
    staged_req.index = BlockDigestSource::Sidecar(sidecar);

    let both_resp = svc
        .handle_http(
            &http::Method::POST,
            "/v2/analytics/segments",
            br#"{"payload":[],"index":{}}"#,
        )
        .await;
    assert_eq!(both_resp.status(), 400);
    let neither_resp = svc
        .handle_http(&http::Method::POST, "/v2/analytics/segments", b"{}")
        .await;
    assert_eq!(neither_resp.status(), 400);

    let wire_body = serde_json::to_vec(&staged_req)?;
    assert!(wire_body.len() < 2_048);
    let http_resp = svc
        .handle_http(&http::Method::POST, "/v2/analytics/segments", &wire_body)
        .await;
    assert_eq!(http_resp.status(), 200);
    let committed: norn_cell_rivet::analytics_actor::LoadedAnalyticsManifest =
        serde_json::from_slice(http_resp.body())?;
    assert_eq!(committed.manifest.generation, 4);

    let cold_gets_before = svc.stats().remote_gets;
    let range = svc.read_verified_range("seg-004", 3_900, 9_100).await?;
    assert_eq!(range.data, staged_payload[3_900..9_100]);
    assert_eq!(svc.stats().remote_gets, cold_gets_before.saturating_add(2));

    let warm = svc.read_verified_range("seg-004", 3_900, 9_100).await?;
    assert_eq!(warm.data, staged_payload[3_900..9_100]);
    assert_eq!(svc.stats().remote_gets, cold_gets_before.saturating_add(2));
    Ok(())
}

async fn assert_staged_pin_gc_tamper_and_cas_cleanup(
    svc: &AnalyticsActorService,
    store: &Arc<dyn DisaggregatedBlobStore>,
    scope: &CellScope,
    staged_payload: &[u8],
) -> Result<()> {
    let (_snap, pin_gen4) = svc.load_and_pin_manifest().await?.expect("gen4");

    let mut writer5 = svc
        .begin_staged_upload(
            "segments/seg-005.parquet",
            "segments/seg-005.blocks",
            MIN_BLOCK_SIZE,
        )
        .await?;
    writer5.write_chunk(&staged_payload[..4_096]).await?;
    let sidecar5 = writer5.finish().await?;
    svc.publish_staged_segment(&PublishStagedSegmentRequest {
        segment_id: "seg-005".to_owned(),
        kind: SegmentKind::Parquet,
        object_path: "segments/seg-005.parquet".to_owned(),
        index: BlockDigestSource::Sidecar(sidecar5),
        row_count: 10,
        snapshot: make_snapshot_pin(scope, 50),
        layout: None,
        supersede_segment_ids: vec!["seg-004".to_owned()],
        tombstone_segment_ids: Vec::new(),
    })
    .await?;

    svc.publish_segment(&PublishSegmentRequest {
        segment_id: "seg-006".to_owned(),
        kind: SegmentKind::Parquet,
        object_path: "segments/seg-006.parquet".to_owned(),
        block_size: MIN_BLOCK_SIZE,
        payload: vec![9_u8; usize::try_from(MIN_BLOCK_SIZE).unwrap()],
        row_count: 1,
        snapshot: make_snapshot_pin(scope, 60),
        layout: None,
        supersede_segment_ids: Vec::new(),
        tombstone_segment_ids: Vec::new(),
    })
    .await?;

    let seg4_key = svc.scoped_key("segments/seg-004.parquet")?;
    let sidecar4_key = svc.scoped_key("segments/seg-004.blocks")?;
    assert_eq!(svc.gc().await?.deleted_segment_ids, Vec::<String>::new());
    assert!(store.get(&seg4_key).await.is_ok());
    assert!(store.get(&sidecar4_key).await.is_ok());

    drop(pin_gen4);
    assert_eq!(svc.gc().await?.deleted_segment_ids, vec!["seg-004"]);
    assert!(matches!(
        store.get(&seg4_key).await,
        Err(BlobError::NotFound(_))
    ));
    assert!(matches!(
        store.get(&sidecar4_key).await,
        Err(BlobError::NotFound(_))
    ));

    assert_corrupt_sidecar_and_data_read_refused(svc, store, staged_payload).await?;
    assert_staged_cas_conflict_and_sidecar_failure_cleanup(svc, store, scope, staged_payload).await
}

async fn assert_corrupt_sidecar_and_data_read_refused(
    svc: &AnalyticsActorService,
    store: &Arc<dyn DisaggregatedBlobStore>,
    staged_payload: &[u8],
) -> Result<()> {
    let seg5_key = svc.scoped_key("segments/seg-005.parquet")?;
    let seg5_sidecar_key = svc.scoped_key("segments/seg-005.blocks")?;

    let (orig_sidecar, ver) = store.get(&seg5_sidecar_key).await?;
    let mut corrupt_sidecar = orig_sidecar.clone();
    corrupt_sidecar[0] ^= 0xFF;
    store
        .put_cas(&seg5_sidecar_key, Some(&ver), corrupt_sidecar)
        .await?;
    svc.cache().wipe();
    assert!(matches!(
        svc.read_verified_range("seg-005", 0, 128).await,
        Err(LakeStoreError::DigestMismatch { .. })
    ));
    let (_, corrupt_ver) = store.get(&seg5_sidecar_key).await?;
    store
        .put_cas(&seg5_sidecar_key, Some(&corrupt_ver), orig_sidecar)
        .await?;

    let (orig_data, data_ver) = store.get(&seg5_key).await?;
    let mut corrupt_data = orig_data.clone();
    corrupt_data[0] ^= 0xFF;
    store
        .put_cas(&seg5_key, Some(&data_ver), corrupt_data)
        .await?;
    svc.cache().wipe();
    assert!(matches!(
        svc.read_verified_range("seg-005", 0, 128).await,
        Err(LakeStoreError::DigestMismatch { .. })
    ));
    let (_, corrupt_data_ver) = store.get(&seg5_key).await?;
    store
        .put_cas(&seg5_key, Some(&corrupt_data_ver), orig_data)
        .await?;
    assert_eq!(
        svc.read_verified_range("seg-005", 0, 128).await?.data,
        staged_payload[..128]
    );
    Ok(())
}

async fn assert_staged_cas_conflict_and_sidecar_failure_cleanup(
    svc: &AnalyticsActorService,
    store: &Arc<dyn DisaggregatedBlobStore>,
    scope: &CellScope,
    staged_payload: &[u8],
) -> Result<()> {
    let colliding_sidecar = svc.scoped_key("segments/seg-fail-sidecar.blocks")?;
    store
        .put_create(&colliding_sidecar, b"occupied".to_vec())
        .await?;
    let mut failing_writer = svc
        .begin_staged_upload(
            "segments/seg-fail-sidecar.parquet",
            "segments/seg-fail-sidecar.blocks",
            MIN_BLOCK_SIZE,
        )
        .await?;
    failing_writer.write_chunk(&staged_payload[..4_096]).await?;
    assert!(failing_writer.finish().await.is_err());
    assert!(matches!(
        store
            .get(&svc.scoped_key("segments/seg-fail-sidecar.parquet")?)
            .await,
        Err(BlobError::NotFound(_))
    ));
    store.delete(&colliding_sidecar).await?;

    let conflict_store: Arc<dyn DisaggregatedBlobStore> = Arc::new(ConflictOnceBlobStore {
        inner: Arc::clone(store),
        fail_manifest_cas: std::sync::atomic::AtomicBool::new(true),
    });
    let conflict_svc = AnalyticsActorService::new(
        Arc::clone(&conflict_store),
        scope.clone(),
        ANALYTICS_DEFAULT_CACHE_BYTES,
    )?;
    let mut conflict_writer = conflict_svc
        .begin_staged_upload(
            "segments/seg-cas-conflict.parquet",
            "segments/seg-cas-conflict.blocks",
            MIN_BLOCK_SIZE,
        )
        .await?;
    conflict_writer
        .write_chunk(&staged_payload[..4_096])
        .await?;
    let conflict_sidecar = conflict_writer.finish().await?;
    assert!(matches!(
        conflict_svc
            .publish_staged_segment(&PublishStagedSegmentRequest {
                segment_id: "seg-cas-conflict".to_owned(),
                kind: SegmentKind::Parquet,
                object_path: "segments/seg-cas-conflict.parquet".to_owned(),
                index: BlockDigestSource::Sidecar(conflict_sidecar),
                row_count: 1,
                snapshot: make_snapshot_pin(scope, 70),
                layout: None,
                supersede_segment_ids: Vec::new(),
                tombstone_segment_ids: Vec::new(),
            })
            .await,
        Err(LakeStoreError::ManifestConflict(_))
    ));
    assert!(matches!(
        store
            .get(&svc.scoped_key("segments/seg-cas-conflict.parquet")?)
            .await,
        Err(BlobError::NotFound(_))
    ));
    assert!(matches!(
        store
            .get(&svc.scoped_key("segments/seg-cas-conflict.blocks")?)
            .await,
        Err(BlobError::NotFound(_))
    ));
    assert!(
        store
            .get(&svc.scoped_key("segments/seg-005.parquet")?)
            .await
            .is_ok()
    );
    assert_staged_inline_publish_verification(svc, store, scope, staged_payload).await
}

async fn assert_staged_inline_publish_verification(
    svc: &AnalyticsActorService,
    store: &Arc<dyn DisaggregatedBlobStore>,
    scope: &CellScope,
    staged_payload: &[u8],
) -> Result<()> {
    let inline_key = svc.scoped_key("segments/seg-staged-inline.parquet")?;
    let inline_bytes = staged_payload[..8_500].to_vec();
    store.put_create(&inline_key, inline_bytes.clone()).await?;
    let valid_inline = BlockDigestIndex::from_bytes(&inline_bytes, MIN_BLOCK_SIZE)?;

    let mut forged_block = valid_inline.clone();
    forged_block.block_sha256s[0] = "0".repeat(64);
    let mut inline_req = PublishStagedSegmentRequest {
        segment_id: "seg-staged-inline".to_owned(),
        kind: SegmentKind::Parquet,
        object_path: "segments/seg-staged-inline.parquet".to_owned(),
        index: BlockDigestSource::Inline(forged_block),
        row_count: 10,
        snapshot: make_snapshot_pin(scope, 75),
        layout: None,
        supersede_segment_ids: Vec::new(),
        tombstone_segment_ids: Vec::new(),
    };
    assert!(matches!(
        svc.publish_staged_segment(&inline_req).await,
        Err(LakeStoreError::DigestMismatch { .. })
    ));

    let (orig, ver) = store.get(&inline_key).await?;
    let mut corrupt = orig.clone();
    corrupt[100] ^= 0xAA;
    store.put_cas(&inline_key, Some(&ver), corrupt).await?;
    inline_req.index = BlockDigestSource::Inline(valid_inline);
    assert!(matches!(
        svc.publish_staged_segment(&inline_req).await,
        Err(LakeStoreError::DigestMismatch { .. })
    ));
    let (_, bad_ver) = store.get(&inline_key).await?;
    store.put_cas(&inline_key, Some(&bad_ver), orig).await?;

    let committed = svc.publish_staged_segment(&inline_req).await?;
    assert_eq!(
        svc.read_verified_range("seg-staged-inline", 10, 120)
            .await?
            .data,
        inline_bytes[10..120]
    );
    assert!(committed.manifest.generation >= 7);
    Ok(())
}

async fn assert_analytics_staged_sidecar_lifecycle(
    svc: &AnalyticsActorService,
    store: &Arc<dyn DisaggregatedBlobStore>,
    scope: &CellScope,
) -> Result<()> {
    let staged_len = usize::try_from(MIN_BLOCK_SIZE)
        .unwrap()
        .saturating_mul(3)
        .saturating_add(777);
    let staged_payload: Vec<u8> = (0..staged_len)
        .map(|i| u8::try_from(i.checked_rem(239).unwrap_or(0)).unwrap_or(0))
        .collect();
    let mut writer = svc
        .begin_staged_upload(
            "segments/seg-004.parquet",
            "segments/seg-004.blocks",
            MIN_BLOCK_SIZE,
        )
        .await?;
    for chunk in staged_payload.chunks(1_000) {
        writer.write_chunk(chunk).await?;
    }
    let sidecar = writer.finish().await?;
    assert_staged_publish_rejects_corrupt_bytes_and_whole_digest(
        svc,
        store,
        scope,
        &staged_payload,
        sidecar,
    )
    .await?;
    assert_staged_pin_gc_tamper_and_cas_cleanup(svc, store, scope, &staged_payload).await
}

async fn assert_analytics_v1_manifest_upgrade(scope: &CellScope) -> Result<()> {
    let store: Arc<dyn DisaggregatedBlobStore> = Arc::new(InMemoryBlobStore::new());
    let svc = AnalyticsActorService::new(
        Arc::clone(&store),
        scope.clone(),
        ANALYTICS_DEFAULT_CACHE_BYTES,
    )?;
    let payload = vec![5_u8; usize::try_from(MIN_BLOCK_SIZE).unwrap()];
    let seg_key = svc.scoped_key("segments/legacy-v1.parquet")?;
    store.put_create(&seg_key, payload.clone()).await?;
    let v1 = SegmentManifest {
        format: LAKE_MANIFEST_FORMAT_V1.to_owned(),
        generation: 1,
        parent_manifest_sha256: None,
        snapshot: make_snapshot_pin(scope, 1),
        segments: vec![SegmentDescriptor {
            segment_id: "legacy-v1".to_owned(),
            kind: SegmentKind::Parquet,
            object_path: "segments/legacy-v1.parquet".to_owned(),
            index: BlockDigestSource::Inline(BlockDigestIndex::from_bytes(
                &payload,
                MIN_BLOCK_SIZE,
            )?),
            row_count: 10,
            created_at_commit_seq: 1,
            layout: None,
            superseded_by: None,
        }],
        tombstoned_segments: Vec::new(),
    };
    let manifest_key = svc.scoped_key(MANIFEST_FILENAME)?;
    store
        .put_create(&manifest_key, v1.canonical_bytes()?)
        .await?;

    let loaded_v1 = svc.load_manifest().await?.expect("v1 loaded");
    assert_eq!(loaded_v1.manifest.format, LAKE_MANIFEST_FORMAT_V1);
    assert_eq!(
        svc.read_verified_range("legacy-v1", 0, 64).await?.data,
        payload[..64]
    );

    let upgraded = svc
        .publish_segment(&PublishSegmentRequest {
            segment_id: "seg-v2".to_owned(),
            kind: SegmentKind::Parquet,
            object_path: "segments/seg-v2.parquet".to_owned(),
            block_size: MIN_BLOCK_SIZE,
            payload,
            row_count: 20,
            snapshot: make_snapshot_pin(scope, 2),
            layout: None,
            supersede_segment_ids: Vec::new(),
            tombstone_segment_ids: Vec::new(),
        })
        .await?;
    assert_eq!(upgraded.manifest.format, LAKE_MANIFEST_FORMAT_V2);
    assert_eq!(upgraded.manifest.generation, 2);
    Ok(())
}

async fn assert_analytics_pin_safe_gc(
    svc: &AnalyticsActorService,
    store: &Arc<dyn DisaggregatedBlobStore>,
    scope: &CellScope,
) -> Result<()> {
    let (snapshot, pin_gen1) = svc
        .load_and_pin_manifest()
        .await?
        .expect("initial snapshot");
    assert_eq!(snapshot.manifest.generation, 1);
    let payload2 = vec![42_u8; usize::try_from(MIN_BLOCK_SIZE).unwrap()];

    let gen2 = svc
        .publish_segment(&PublishSegmentRequest {
            segment_id: "seg-002".to_owned(),
            kind: SegmentKind::Parquet,
            object_path: "segments/seg-002.parquet".to_owned(),
            block_size: MIN_BLOCK_SIZE,
            payload: payload2.clone(),
            row_count: 200,
            snapshot: make_snapshot_pin(scope, 20),
            layout: None,
            supersede_segment_ids: vec!["seg-001".to_owned()],
            tombstone_segment_ids: Vec::new(),
        })
        .await?;
    assert_eq!(gen2.manifest.generation, 2);
    assert_eq!(
        svc.load_and_pin_manifest()
            .await?
            .expect("new snapshot")
            .0
            .manifest
            .generation,
        2
    );

    let gen3 = svc
        .publish_segment(&PublishSegmentRequest {
            segment_id: "seg-003".to_owned(),
            kind: SegmentKind::Vortex,
            object_path: "segments/seg-003.vortex".to_owned(),
            block_size: MIN_BLOCK_SIZE,
            payload: payload2,
            row_count: 50,
            snapshot: make_snapshot_pin(scope, 30),
            layout: None,
            supersede_segment_ids: Vec::new(),
            tombstone_segment_ids: Vec::new(),
        })
        .await?;
    assert_eq!(gen3.manifest.generation, 3);

    assert!(
        serde_json::from_str::<norn_cell_rivet::analytics_actor::GcRequest>(r#"{"candidates":[]}"#)
            .is_err()
    );
    let restarted = AnalyticsActorService::new(
        Arc::clone(store),
        scope.clone(),
        ANALYTICS_DEFAULT_CACHE_BYTES,
    )?;
    let gc_while_pinned = restarted.gc().await?;
    assert_eq!(gc_while_pinned.gc_floor, 1);
    assert!(
        gc_while_pinned.deleted_segment_ids.is_empty(),
        "pinned generation must prevent GC deletion"
    );
    let seg1_key = svc.scoped_key("segments/seg-001.parquet")?;
    assert!(store.get(&seg1_key).await.is_ok());

    drop(pin_gen1);
    let gc_after_release = restarted.gc().await?;
    assert_eq!(gc_after_release.gc_floor, 3);
    assert_eq!(gc_after_release.deleted_segment_ids, vec!["seg-001"]);
    assert_eq!(
        restarted.gc().await?.deleted_segment_ids,
        Vec::<String>::new()
    );
    assert!(matches!(
        store.get(&seg1_key).await,
        Err(BlobError::NotFound(_))
    ));
    Ok(())
}

#[tokio::test]
async fn local_fs_blob_store_cas_and_range_reads() -> Result<()> {
    if signed::ran_in_child()? {
        return Ok(());
    }
    let dir = std::env::temp_dir().join(format!("norn-rivet-blob-test-{}", std::process::id()));
    let _cleanup_pre = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir)?;
    std::fs::write(dir.join(".NORN-OWNER"), b"")?;
    assert!(LocalFsBlobStore::open(dir.clone()).is_err());
    std::fs::remove_file(dir.join(".NORN-OWNER"))?;
    let store = LocalFsBlobStore::open(dir.clone())?;
    assert!(LocalFsBlobStore::open(dir.join(".")).is_err());
    assert!(store.delete(".norn-owner").await.is_err());

    let v1 = store
        .put_create("lake/org/dev/seg.bin", b"abcdef012345".to_vec())
        .await?;
    assert!(matches!(
        store
            .put_create("lake/org/dev/seg.bin", b"other".to_vec())
            .await,
        Err(BlobError::AlreadyExists(_))
    ));
    let slice = store.get_range("lake/org/dev/seg.bin", 3, 9).await?;
    assert_eq!(slice, b"def012");
    assert!(store.get_range("lake/org/dev", 0, 0).await.is_err());
    assert_eq!(store.get_range("lake/org/dev/seg.bin", 12, 12).await?, b"");
    assert!(store.get_range("lake/org/dev/seg.bin", 8, 7).await.is_err());
    assert!(
        store
            .get_range("lake/org/dev/seg.bin", 0, 13)
            .await
            .is_err()
    );

    let v2 = store
        .put_cas(
            "lake/org/dev/seg.bin",
            Some(&v1),
            b"updated-payload".to_vec(),
        )
        .await?;
    assert_ne!(v1, v2);
    assert!(matches!(
        store
            .put_cas("lake/org/dev/seg.bin", Some(&v1), b"stale".to_vec())
            .await,
        Err(BlobError::PreconditionFailed(_))
    ));
    assert!(matches!(
        store.get("../escape").await,
        Err(BlobError::InvalidPath { .. })
    ));

    assert!(store.delete("lake/org/dev/seg.bin").await?);
    assert!(matches!(
        store.get("lake/org/dev/seg.bin").await,
        Err(BlobError::NotFound(_))
    ));

    assert_local_fs_streaming_uploads(&store, &dir).await?;

    store.put_create("search", b"root-blob".to_vec()).await?;
    drop(store);
    std::fs::write(dir.join("lake/org/dev/.norn-upload-9999-1.tmp"), b"stale")?;
    let reopened = LocalFsBlobStore::open(dir.clone())?;
    let (preserved, _) = reopened.get("search").await?;
    assert_eq!(preserved, b"root-blob");
    drop(reopened);
    assert_no_tmp_files(&dir)?;
    let _cleanup_post = std::fs::remove_dir_all(&dir);
    Ok(())
}

async fn assert_local_fs_streaming_uploads(
    store: &LocalFsBlobStore,
    dir: &std::path::Path,
) -> Result<()> {
    let mut aborted = store.begin_upload("lake/org/dev/aborted.bin").await?;
    aborted.write_chunk(b"partial").await?;
    aborted.abort().await?;
    assert!(matches!(
        store.len("lake/org/dev/aborted.bin").await,
        Err(BlobError::NotFound(_))
    ));

    {
        let mut dropped = store.begin_upload("lake/org/dev/dropped.bin").await?;
        dropped.write_chunk(b"dropped").await?;
    }
    assert!(matches!(
        store.len("lake/org/dev/dropped.bin").await,
        Err(BlobError::NotFound(_))
    ));

    assert!(matches!(
        store
            .put_create("lake/org/dev/.norn-upload-1-1.tmp", b"bad".to_vec())
            .await,
        Err(BlobError::InvalidPath { .. })
    ));
    assert!(matches!(
        store
            .put_create("lake/org/dev/.norn-blob-1-1.tmp", b"bad".to_vec())
            .await,
        Err(BlobError::InvalidPath { .. })
    ));

    let mut race_a = store.begin_upload("lake/org/dev/race.bin").await?;
    let mut race_b = store.begin_upload("lake/org/dev/race.bin").await?;
    race_a.write_chunk(b"winner").await?;
    race_b.write_chunk(b"loser").await?;
    let (res_a, res_b) = tokio::join!(race_a.finish(), race_b.finish());
    assert!(
        (res_a.is_ok() && matches!(res_b, Err(BlobError::AlreadyExists(_))))
            || (res_b.is_ok() && matches!(res_a, Err(BlobError::AlreadyExists(_))))
    );
    assert_no_tmp_files(dir)?;
    assert_local_fs_large_streaming_segment(store, dir).await
}

async fn assert_local_fs_large_streaming_segment(
    store: &LocalFsBlobStore,
    dir: &std::path::Path,
) -> Result<()> {
    let store_arc: Arc<dyn DisaggregatedBlobStore> = Arc::new(store.clone());
    let stream_scope = demo_scope();
    let stream_svc = AnalyticsActorService::new(
        Arc::clone(&store_arc),
        stream_scope.clone(),
        ANALYTICS_DEFAULT_CACHE_BYTES,
    )?;
    let block_size = 1_048_576_u32;
    let total_chunks = 20_usize;
    let chunk_size = 1_048_576_usize;
    let mut writer = stream_svc
        .begin_staged_upload(
            "segments/large-20m.parquet",
            "segments/large-20m.blocks",
            block_size,
        )
        .await?;
    for chunk_idx in 0..total_chunks {
        let fill = u8::try_from(chunk_idx.checked_rem(251).unwrap_or(0)).unwrap_or(0);
        let chunk = vec![fill; chunk_size];
        writer.write_chunk(&chunk).await?;
    }
    let sidecar = writer.finish().await?;
    assert_eq!(sidecar.total_bytes, 20_u64.saturating_mul(1_048_576));
    assert_eq!(sidecar.block_count, 20);
    assert_eq!(
        store_arc
            .len(&stream_svc.scoped_key("segments/large-20m.parquet")?)
            .await?,
        20_u64.saturating_mul(1_048_576)
    );
    let committed = stream_svc
        .publish_staged_segment(&PublishStagedSegmentRequest {
            segment_id: "large-20m".to_owned(),
            kind: SegmentKind::Parquet,
            object_path: "segments/large-20m.parquet".to_owned(),
            index: BlockDigestSource::Sidecar(sidecar),
            row_count: 1_000_000,
            snapshot: make_snapshot_pin(&stream_scope, 1),
            layout: Some(SegmentLayout {
                object_type: "ledger.Entry".to_owned(),
                compartment: "public".to_owned(),
                tier: SegmentTier::ColdFinalized,
                layout_version: 1,
                sort_keys: vec!["account_id".to_owned()],
                time_bucket: Some("2025-01".to_owned()),
                provenance: SegmentProvenance::CommandCertified {},
                bounds: BTreeMap::new(),
            }),
            supersede_segment_ids: Vec::new(),
            tombstone_segment_ids: Vec::new(),
        })
        .await?;
    let manifest_bytes = committed.manifest.canonical_bytes()?;
    assert!(manifest_bytes.len() < 1_024);
    let read_start = 10_u64.saturating_mul(1_048_576).saturating_sub(16);
    let read_end = 10_u64.saturating_mul(1_048_576).saturating_add(16);
    let span = stream_svc
        .read_verified_range("large-20m", read_start, read_end)
        .await?;
    assert_eq!(span.data.len(), 32);
    assert!(span.data[..16].iter().all(|&b| b == 9));
    assert!(span.data[16..].iter().all(|&b| b == 10));
    assert_no_tmp_files(dir)
}

fn assert_no_tmp_files(root: &std::path::Path) -> Result<()> {
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir)? {
            let entry = entry?;
            let path = entry.path();
            if entry.file_type()?.is_dir() {
                stack.push(path);
            } else if path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("tmp"))
            {
                anyhow::bail!("unexpected leftover tmp file: {}", path.display());
            }
        }
    }
    Ok(())
}

fn note_fixture(id: &str, role: &str) -> serde_json::Value {
    use serde_json::json;
    let (withheld, restricted_partial, values) = match id {
        "pub-1" => (
            role != "viewer" && role != "limited",
            role == "limited",
            if role == "limited" {
                json!({"title": "Quantum Ledger"})
            } else {
                json!({"title": "Quantum Ledger", "body": "alpha beta ledger", "status": "active"})
            },
        ),
        "pub-2" => (
            role != "viewer" && role != "revoked",
            false,
            json!({"title": "Ordinary Note", "body": "alpha ordinary note", "status": "active"}),
        ),
        "pub-3" => (
            role != "viewer" && role != "revoked",
            false,
            json!({"title": "Corrected Ledger", "body": "alpha ledger third", "status": "active"}),
        ),
        "secret-1" => (
            role != "secret_reader",
            false,
            json!({"title": "Secret Ledger", "body": "alpha alpha alpha ledger secret", "status": "active"}),
        ),
        "secret-2" => (
            role != "secret_reader",
            false,
            json!({"title": "Hidden Ledger", "body": "beta ledger classified", "status": "active"}),
        ),
        other if other.starts_with("note-") => (
            role != "viewer",
            false,
            json!({"title": "ledger", "body": "ledger", "status": "active"}),
        ),
        "partial" => (
            role == "member",
            true,
            json!({"title": "Visible Public Title"}),
        ),
        "shown" => (
            role == "member",
            true,
            json!({"title": "Region Note", "status": "active"}),
        ),
        _ => (
            id == "secret" || role == "member",
            false,
            json!({"title": "alpha", "body": "ledger", "status": "active"}),
        ),
    };
    let hidden = match (restricted_partial, id) {
        (false, _) => vec![],
        (true, "shown") => vec!["body"],
        (true, _) => vec!["body", "status"],
    };
    let masked: BTreeMap<_, _> = hidden
        .iter()
        .map(|field| {
            (
                *field,
                json!({"mode": "refuse", "markings": ["doc.private"], "revealable": false}),
            )
        })
        .collect();
    json!({
        "objectType": "doc.Note",
        "id": id,
        "scope": "org_acme/prod",
        "version": if id == "stale" { 2 } else { 1 },
        "withheld": withheld,
        "withheldProperties": hidden,
        "masked": masked,
        "values": values
    })
}

fn role_of(headers: &HeaderMap) -> String {
    use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD as B64};
    let token = headers["authorization"]
        .to_str()
        .unwrap()
        .strip_prefix("Bearer ")
        .unwrap();
    let claims: serde_json::Value =
        serde_json::from_slice(&B64.decode(token.split('.').nth(1).unwrap()).unwrap()).unwrap();
    claims["norn"]["role"].as_str().unwrap().to_owned()
}

fn answer(role: &str, batch: Option<usize>, body: serde_json::Value) -> axum::response::Response {
    use axum::response::IntoResponse as _;
    let named = match (role, batch) {
        ("unnamed", Some(1)) => return axum::Json(body).into_response(),
        ("torn", Some(1)) | ("late", None) => format!("{role} before"),
        ("leaver", _) => format!("{role} {}", LEFT.load(Ordering::Relaxed)),
        _ => role.to_owned(),
    };
    let mut response = axum::Json(body).into_response();
    response
        .headers_mut()
        .insert(AUTHORITY, sha256_hex(named.as_bytes()).parse().unwrap());
    response
}

async fn projection_fixture(request: axum::extract::Request) -> axum::response::Response {
    use serde_json::json;
    PROJECTIONS.fetch_add(1, Ordering::Relaxed);
    let role = role_of(request.headers());
    let role = role.as_str();
    let keys: Vec<(String, String)> = serde_json::from_slice(
        &axum::body::to_bytes(request.into_body(), 65536)
            .await
            .unwrap(),
    )
    .unwrap();
    assert!((1..=64).contains(&keys.len()));
    let reader = match role {
        "leaver" if LEFT.load(Ordering::Relaxed) => "member",
        "once" | "changed" | "replaced" | "redefined" | "truncated" | "misbound" | "unnamed"
        | "torn" | "late" | "leaver" => "viewer",
        _ => role,
    };
    let mut rows = keys
        .iter()
        .map(|(ty, id)| {
            assert_eq!(ty, "doc.Note");
            note_fixture(id, reader)
        })
        .collect::<Vec<_>>();
    let mut revision = json!([42, 3, [3, "policy"]]);
    if role == "once" || role == "changed" {
        let calls = if role == "once" {
            &ONCE_REQUESTS
        } else {
            &CHANGING_REQUESTS
        };
        let index = calls.fetch_add(1, Ordering::Relaxed);
        assert_eq!(keys.len(), if index.is_multiple_of(2) { 64 } else { 1 });
        if role == "changed" {
            revision[0] = json!(42_u64.saturating_add(index));
        } else if index > 0 {
            revision[0] = json!(43);
            for (row, (_, id)) in rows.iter_mut().zip(&keys) {
                if id == "note-0" {
                    *row = serde_json::Value::Null;
                }
            }
        }
    }
    if role == "misbound" && !REBOUND.load(Ordering::Relaxed) {
        for (row, key) in rows.iter_mut().zip(&keys) {
            match key.1.as_str() {
                "note-0" => row["scope"] = json!("elsewhere/prod"),
                "note-1" => row["id"] = json!("other"),
                "note-2" => row["objectType"] = json!("other.Note"),
                "note-3" => row["version"] = json!(2),
                "note-4" => *row = serde_json::Value::Null,
                _ => {}
            }
        }
    }
    if keys.len() == 1 {
        match role {
            "redefined" => revision[1] = json!(4),
            "replaced" => revision[2] = json!([4, "next"]),
            "truncated" => rows.clear(),
            _ => {}
        }
    }
    answer(role, Some(keys.len()), json!([revision, rows]))
}

async fn cell_fixture(request: axum::extract::Request) -> axum::response::Response {
    use axum::response::IntoResponse as _;
    use serde_json::json;
    let path = request.uri().path().to_owned();
    if path == "/metadata" {
        return axum::Json(json!({})).into_response();
    }
    assert!(
        request
            .uri()
            .query()
            .unwrap_or_default()
            .contains("orgId=org_acme&environmentId=prod")
    );
    assert!(
        request.headers()["authorization"]
            .to_str()
            .unwrap()
            .starts_with("Bearer ")
    );
    if path.ends_with("/v2/search/projections") {
        return projection_fixture(request).await;
    }
    assert!(path.ends_with("/v2/cell/admission"));
    ADMISSIONS.fetch_add(1, Ordering::Relaxed);
    answer(&role_of(request.headers()), None, json!({}))
}

#[tokio::test]
async fn scoped_storage_authority_and_cell_judgments() -> Result<()> {
    use norn_cell_rivet::access;

    if signed::ran_in_child()? {
        return Ok(());
    }
    let services = StorageServices {
        analytics: false,
        search: true,
        agents: true,
    };
    let (_, server, issue) =
        signed::install(axum::Router::new().fallback(cell_fixture), services).await?;
    let mut headers = HeaderMap::new();
    headers.insert("x-opaque", http::HeaderValue::from_bytes(&[0x80])?);
    headers.insert("authorization", issue("admin").parse()?);
    let analytics = "/v2/analytics/manifest?orgId=org_acme&environmentId=prod".parse()?;
    assert!(
        access::authorize(
            &RouteTarget::Analytics(demo_scope()),
            &http::Method::GET,
            &analytics,
            &headers
        )
        .await
        .is_none()
    );
    let target = RouteTarget::Search(demo_scope());
    for (role, route, env, expected) in [
        ("viewer", "query", "prod", true),
        ("viewer", "compact", "prod", false),
        ("admin", "compact", "prod", true),
        ("viewer", "index", "prod", false),
        ("admin", "index", "prod", true),
        ("admin", "query", "dev", false),
        ("admin", "unknown", "prod", false),
        ("admin", "projections", "prod", false),
        ("member", "query", "prod", true),
    ] {
        headers.insert("authorization", issue(role).parse()?);
        let uri = format!("/v2/search/{route}?orgId=org_acme&environmentId={env}").parse()?;
        assert_eq!(
            access::authorize(&target, &http::Method::POST, &uri, &headers)
                .await
                .is_some(),
            expected
        );
    }
    headers.insert("authorization", issue("member").parse()?);
    assert_governed_search(&headers, &issue).await?;
    assert_hybrid_count_beyond_fusion_window(&headers, &issue).await?;
    assert_search_non_interference_warm_revocation_and_compaction(&headers, &issue).await?;
    assert_disclosures_are_kept_for_one_authority(&headers, &issue).await?;
    assert_related_is_the_callers_own(&headers, &issue).await?;
    server.abort();
    Ok(())
}

async fn assert_disclosures_are_kept_for_one_authority(
    headers: &HeaderMap,
    issue: &impl Fn(&str) -> String,
) -> Result<()> {
    let sent = || {
        (
            ADMISSIONS.load(Ordering::Relaxed),
            PROJECTIONS.load(Ordering::Relaxed),
        )
    };
    let query = SearchQuery {
        mode: SearchMode::Bm25Wand,
        text: Some("ledger".to_owned()),
        vector: None,
        substring: None,
        filters: Vec::new(),
        top_k: 65,
        include_snippets: true,
        fix_typos: false,
    };
    let notes = || {
        (0..65)
            .map(|i| make_search_doc(i, &format!("note-{i}"), 1, 1, "ledger", "ledger"))
            .collect()
    };
    for (role, repeats, batches) in [
        ("viewer", 0, 2),
        ("unnamed", 2, 2),
        ("late", 2, 2),
        ("torn", 6, 6),
    ] {
        let service = build_search_service_with_docs(demo_scope(), notes()).await?;
        let mut caller = headers.clone();
        caller.insert("authorization", issue(role).parse()?);
        caller.insert(AUTHORITY, sha256_hex(role.as_bytes()).parse()?);
        let before = sent();
        let first = asked(&service, &query, &caller).await;
        let between = sent();
        let again = asked(&service, &query, &caller).await;
        let after = sent();
        assert_eq!(
            [
                between.0.saturating_sub(before.0),
                between.1.saturating_sub(before.1),
                after.0.saturating_sub(between.0),
                after.1.saturating_sub(between.1),
            ],
            [1, batches, 1, repeats],
            "{role}"
        );
        if role == "torn" {
            for refused in [first, again] {
                assert!(matches!(
                    refused,
                    Err(norn_cell::search::SearchError::SnapshotMoved)
                ));
            }
        } else {
            let first = first?;
            assert_eq!(first.total_hits, 65, "{role}");
            assert_eq!(again?, first, "{role}");
            assert_eq!(
                service.compact(&compact_as("kept")).await?.live_doc_count,
                65
            );
            let compacted = sent();
            assert_eq!(asked(&service, &query, &caller).await?.total_hits, 65);
            assert_eq!(sent().1, compacted.1.saturating_add(batches), "{role}");
        }
    }

    let warm = build_search_service_with_docs(demo_scope(), notes()).await?;
    let cold = build_search_service_with_docs(demo_scope(), notes()).await?;
    let mut leaver = headers.clone();
    leaver.insert("authorization", issue("leaver").parse()?);
    assert_eq!(asked(&warm, &query, &leaver).await?.total_hits, 65);
    let passes = [admitted(&leaver).await, admitted(&leaver).await];
    LEFT.store(true, Ordering::Relaxed);
    for ((service, pass), hits) in [&warm, &cold].into_iter().zip(passes).zip([65, 0]) {
        let answer = service
            .governed_query(&query, None, &leaver, pass)
            .await?
            .words;
        assert_eq!(answer.total_hits, hits);
        assert_eq!(asked(service, &query, &leaver).await?.total_hits, 0);
    }
    Ok(())
}

static EMBEDDED: AtomicU64 = AtomicU64::new(0);
static EMBEDDING: AtomicU64 = AtomicU64::new(WORKS);
const WORKS: u64 = 0;
const REFUSES_ALL: u64 = 1;
const LIMITS_ONE: u64 = 2;

async fn embeddings_fixture(
    axum::Json(asked): axum::Json<serde_json::Value>,
) -> axum::response::Response {
    use axum::response::IntoResponse as _;
    EMBEDDED.fetch_add(1, Ordering::Relaxed);
    let text = asked["input"][0].as_str().unwrap().to_lowercase();
    let embedding = EMBEDDING.load(Ordering::Relaxed);
    if text.contains("secret") || embedding == REFUSES_ALL {
        return StatusCode::BAD_REQUEST.into_response();
    }
    if text.contains("quantum") && embedding == LIMITS_ONE {
        return StatusCode::TOO_MANY_REQUESTS.into_response();
    }
    let vector = if text.contains("ordinary") {
        [4.0, 3.0]
    } else {
        [1.0, 0.0]
    };
    axum::Json(serde_json::json!({"data": [{"index": 0, "embedding": vector}]})).into_response()
}

async fn install_embeddings() -> Result<tokio::task::JoinHandle<std::io::Result<()>>> {
    use norn_cell_rivet::meaning_endpoint::{MeaningEndpoint, install_meaning};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}/v1/embeddings", listener.local_addr()?);
    let app = axum::Router::new().fallback(axum::routing::post(embeddings_fixture));
    let server = tokio::spawn(async move { axum::serve(listener, app).await });
    let settings = std::env::temp_dir().join(format!("meaning-{}.json", std::process::id()));
    std::fs::write(
        &settings,
        serde_json::json!({
            "url": url, "model": "fixture", "dims": 2, "floor_percent": 50,
            "workspaces": {"org_acme": ["prod"]},
        })
        .to_string(),
    )?;
    let endpoint = MeaningEndpoint::read(&settings).map_err(anyhow::Error::msg)?;
    std::fs::remove_file(&settings)?;
    assert!(install_meaning(endpoint));
    Ok(server)
}

async fn index_readable_and_hidden_notes(service: &SearchActorService) -> Result<u64> {
    let docs = [
        ("partial", "Visible Public Title", "classified"),
        ("pub-1", "Quantum Ledger", "alpha beta ledger"),
        ("pub-2", "Ordinary Note", "alpha ordinary note"),
        ("pub-3", "Corrected Ledger", "alpha ledger third"),
        (
            "secret-1",
            "Secret Ledger",
            "alpha alpha alpha ledger secret",
        ),
        ("secret-2", "Hidden Ledger", "beta ledger classified"),
    ];
    let documents: Vec<SearchDocument> = (0..)
        .zip(docs)
        .map(|(at, (id, title, body))| make_search_doc(at, id, 1, 1, title, body))
        .collect();
    let held = u64::try_from(documents.len())?;
    service
        .index_segment(&SearchIndexRequest {
            world: "main".to_owned(),
            frontier_commit_seq: 1,
            policy_hash: "p".repeat(64),
            segment_id: "seg-1".to_owned(),
            analyzer: None,
            embedding: None,
            build_config: None,
            documents,
            tombstones: Vec::new(),
        })
        .await?;
    Ok(held)
}

async fn assert_related_is_the_callers_own(
    headers: &HeaderMap,
    issue: &impl Fn(&str) -> String,
) -> Result<()> {
    let server = install_embeddings().await?;
    let store: Arc<dyn DisaggregatedBlobStore> = Arc::new(InMemoryBlobStore::new());
    let open = || SearchActorService::new(Arc::clone(&store), demo_scope(), 1_048_576);
    let service = open()?;
    let held = index_readable_and_hidden_notes(&service).await?;
    let mut viewer = headers.clone();
    viewer.insert("authorization", issue("viewer").parse()?);
    let about = |text: &str| SearchQuery {
        mode: SearchMode::HybridRrf,
        text: Some(text.to_owned()),
        vector: None,
        substring: None,
        filters: Vec::new(),
        top_k: 10,
        include_snippets: false,
        fix_typos: false,
    };
    let answer = async |service: &SearchActorService, query: &SearchQuery| {
        let meant = service.meant(query).await;
        assert!(meant.is_some(), "the query has no vector");
        let pass = admitted(&viewer).await;
        let answer = service
            .governed_query(query, meant.as_deref(), &viewer, pass)
            .await?;
        assert_eq!(answer.words, asked(service, query, &viewer).await?);
        let ids = |hits: Vec<norn_cell::search::SearchHit>| -> Vec<String> {
            hits.into_iter().map(|hit| hit.object_id).collect()
        };
        anyhow::Ok((ids(answer.words.hits), answer.related.map(ids)))
    };
    let far = about("late deliveries");
    assert_eq!(answer(&service, &far).await?, (vec![], None));
    EMBEDDED.store(0, Ordering::Relaxed);
    service.fill_meanings().await?;
    assert_eq!(EMBEDDED.load(Ordering::Relaxed), held.saturating_add(2));
    let owned = |ids: &[&str]| -> Vec<String> { ids.iter().map(|id| (*id).to_owned()).collect() };
    for service in [service, open()?] {
        EMBEDDED.store(0, Ordering::Relaxed);
        service.fill_meanings().await?;
        assert_eq!(
            EMBEDDED.load(Ordering::Relaxed),
            0,
            "a vector was made twice"
        );
        assert_eq!(
            answer(&service, &far).await?,
            (vec![], Some(owned(&["pub-1", "pub-3", "pub-2"]))),
            "a related record isn't the caller's own"
        );
        assert_eq!(
            answer(&service, &about("quantum")).await?,
            (owned(&["pub-1"]), Some(owned(&["pub-3", "pub-2"])))
        );
        let elsewhere = SearchQuery {
            filters: vec![FilterPredicate::Eq {
                field: "status".to_owned(),
                value: "closed".to_owned(),
            }],
            ..far.clone()
        };
        assert_eq!(answer(&service, &elsewhere).await?, (vec![], Some(vec![])));
        for mode in [
            SearchMode::Bm25Wand,
            SearchMode::Bm25Exhaustive,
            SearchMode::Vector,
            SearchMode::Trigram,
            SearchMode::HybridRrf,
        ] {
            let supplied = SearchQuery {
                mode,
                vector: Some(vec![1.0, 0.0]),
                ..far.clone()
            };
            assert!(matches!(
                asked(&service, &supplied, &viewer).await,
                Err(norn_cell::search::SearchError::PinMismatch(_))
            ));
        }
    }
    assert_only_a_repeated_refusal_is_kept(&viewer, &far).await?;
    server.abort();
    Ok(())
}

async fn assert_only_a_repeated_refusal_is_kept(
    viewer: &HeaderMap,
    far: &SearchQuery,
) -> Result<()> {
    let store: Arc<dyn DisaggregatedBlobStore> = Arc::new(InMemoryBlobStore::new());
    let open = || SearchActorService::new(Arc::clone(&store), demo_scope(), 1_048_576);
    let related = async |service: &SearchActorService| {
        let pass = admitted(viewer).await;
        let answer = service
            .governed_query(far, Some(&[32_767, 0]), viewer, pass)
            .await?;
        anyhow::Ok(answer.related.map(|hits| hits.len()))
    };
    let refused = open()?;
    index_readable_and_hidden_notes(&refused).await?;
    EMBEDDING.store(REFUSES_ALL, Ordering::Relaxed);
    assert!(refused.fill_meanings().await.is_err());
    assert_eq!(related(&refused).await?, None);

    let limited = open()?;
    EMBEDDING.store(LIMITS_ONE, Ordering::Relaxed);
    assert!(limited.fill_meanings().await.is_err());
    tokio::time::sleep(std::time::Duration::from_millis(5_100)).await;
    assert!(limited.fill_meanings().await.is_err());
    assert_eq!(related(&limited).await?, None);

    let healthy = open()?;
    EMBEDDING.store(WORKS, Ordering::Relaxed);
    EMBEDDED.store(0, Ordering::Relaxed);
    healthy.fill_meanings().await?;
    assert_eq!(
        EMBEDDED.load(Ordering::Relaxed),
        1,
        "one failing text held back the others"
    );
    assert_eq!(related(&healthy).await?, Some(3));
    Ok(())
}

fn compact_as(segment: &str) -> SearchCompactRequest {
    SearchCompactRequest {
        compacted_segment_id: Some(segment.to_owned()),
        build_config: Some(search_test_build_config()),
    }
}

async fn assert_governed_search(
    headers: &HeaderMap,
    issue: &impl Fn(&str) -> String,
) -> Result<()> {
    let docs = ["inv:01", "stale", "secret", "mismatch", "partial", "shown"]
        .into_iter()
        .enumerate()
        .map(|(i, id)| {
            make_search_doc(
                u32::try_from(i).unwrap_or_default(),
                id,
                1,
                1,
                match id {
                    "partial" => "Visible Public Title",
                    "shown" => "Region Note",
                    _ => "alpha",
                },
                match id {
                    "mismatch" => "other",
                    "partial" | "shown" => "classified hidden body",
                    _ => "ledger",
                },
            )
        })
        .collect();
    let search = build_search_service_with_docs(demo_scope(), docs).await?;
    let query = SearchQuery {
        mode: SearchMode::Bm25Wand,
        text: Some("alpha".to_owned()),
        vector: None,
        substring: None,
        filters: Vec::new(),
        top_k: 5,
        include_snippets: true,
        fix_typos: false,
    };
    let mut authorized = headers.clone();
    authorized.insert("authorization", issue("viewer").parse()?);
    let result = asked(&search, &query, &authorized).await?;
    assert_eq!(result.total_hits, 1);
    assert_eq!(result.hits.len(), 1);
    assert_eq!(result.hits[0].object_id, "inv:01");
    assert!(
        result.hits[0]
            .snippet
            .as_ref()
            .is_some_and(|snippet| !snippet.is_empty())
    );

    let mut role_changed = authorized.clone();
    role_changed.insert("authorization", issue("member").parse()?);
    let revoked = asked(&search, &query, &role_changed).await?;
    assert_eq!(revoked.total_hits, 0);
    assert_eq!(revoked.hits.len(), 0);
    let restored = asked(&search, &query, &authorized).await?;
    assert_eq!(restored, result);

    assert_partial_field_search(&search, &authorized).await?;

    assert!(matches!(
        asked(
            &search,
            &SearchQuery {
                mode: SearchMode::Vector,
                vector: Some(vec![1.0]),
                ..query
            },
            &authorized
        )
        .await,
        Err(norn_cell::search::SearchError::PinMismatch(_))
    ));
    Ok(())
}

async fn assert_partial_field_search(
    search: &SearchActorService,
    authorized: &HeaderMap,
) -> Result<()> {
    let partial = SearchQuery {
        mode: SearchMode::Trigram,
        text: None,
        vector: None,
        substring: Some("Public Title".to_owned()),
        filters: Vec::new(),
        top_k: 5,
        include_snippets: true,
        fix_typos: false,
    };
    let visible = asked(search, &partial, authorized).await?;
    assert_eq!(visible.total_hits, 1);
    assert_eq!(visible.hits[0].object_id, "partial");
    assert!(
        visible.hits[0]
            .snippet
            .as_deref()
            .is_some_and(|s| s.contains("Visible Public Title"))
    );
    assert!(
        !visible.hits[0]
            .snippet
            .as_deref()
            .unwrap_or_default()
            .contains("classified")
    );
    let hidden_body = asked(
        search,
        &SearchQuery {
            substring: Some("classified".to_owned()),
            ..partial.clone()
        },
        authorized,
    )
    .await?;
    assert_eq!(hidden_body.total_hits, 0);
    let hidden_filter = asked(
        search,
        &SearchQuery {
            filters: vec![FilterPredicate::Eq {
                field: "status".to_owned(),
                value: "active".to_owned(),
            }],
            ..partial.clone()
        },
        authorized,
    )
    .await?;
    assert_eq!(hidden_filter.total_hits, 0);
    let shown_filter = asked(
        search,
        &SearchQuery {
            substring: Some("Region Note".to_owned()),
            filters: vec![FilterPredicate::Eq {
                field: "status".to_owned(),
                value: "active".to_owned(),
            }],
            ..partial.clone()
        },
        authorized,
    )
    .await?;
    assert_eq!(shown_filter.total_hits, 1);
    assert_eq!(shown_filter.hits[0].object_id, "shown");
    let whole_document = asked(
        search,
        &SearchQuery {
            mode: SearchMode::Bm25Wand,
            text: Some("Visible".to_owned()),
            substring: None,
            ..partial
        },
        authorized,
    )
    .await?;
    assert_eq!(whole_document.total_hits, 0);

    Ok(())
}
