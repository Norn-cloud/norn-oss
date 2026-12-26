#![doc = module_path!()]
#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::panic,
    reason = "integration test helpers and assertions"
)]

mod signed;

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use anyhow::Result;
use http::{HeaderMap, StatusCode};
use norn_api::scope::CellScope;
use norn_cell::git_lake::GitLakeError;
use norn_cell::git_lake::hash::{GitHashFormat, GitObjectKind, GitOid};
use norn_cell::git_lake::manifest::{PushJudgmentRequest, PushPolicyDecision};
use norn_cell::git_lake::pack::{GitObject, PackLimits, build_pack, parse_pack};
use norn_cell::git_lake::pktline::{GitService, PktLine, encode_pkt_line, read_pkt_line};
use norn_cell::lake_store::manifest::{MIN_BLOCK_SIZE, SegmentKind, SnapshotPin};
use norn_cell::search::segment::SegmentBuildConfig;
use norn_cell::search::types::{FilterPredicate, SearchDocument, SearchMode, SearchQuery};
use norn_cell_rivet::analytics_actor::{
    ANALYTICS_DEFAULT_CACHE_BYTES, AnalyticsActorService, PublishSegmentRequest,
};
use norn_cell_rivet::blob_store::{
    BlobError, DisaggregatedBlobStore, InMemoryBlobStore, LocalFsBlobStore,
};
use norn_cell_rivet::git_actor::{
    CellGovernanceBridge, GitRepoConfig, GitRepoService, parse_governance_action_response,
};
use norn_cell_rivet::router::{RouteTarget, parse_route_target};
use norn_cell_rivet::search_actor::{
    SEARCH_DEFAULT_CACHE_BYTES, SearchActorService, SearchCompactRequest, SearchIndexRequest,
    SearchQueryRequest, SearchTombstone,
};
use norn_cell_rivet::services::{GitHosting, StorageServices};

#[derive(Debug)]
struct ToggleGovernanceBridge {
    allow: AtomicBool,
    calls: AtomicU64,
    locked: AtomicBool,
    cell: Option<norn_cell_rivet::git_actor::RivetCellGovernanceBridge>,
}

impl ToggleGovernanceBridge {
    fn new(allow: bool) -> Self {
        Self {
            allow: AtomicBool::new(allow),
            calls: AtomicU64::new(0),
            locked: AtomicBool::new(false),
            cell: None,
        }
    }

    fn set_allowed(&self, allow: bool) {
        self.allow.store(allow, Ordering::SeqCst);
    }

    fn call_count(&self) -> u64 {
        self.calls.load(Ordering::SeqCst)
    }
}

#[async_trait::async_trait]
impl CellGovernanceBridge for ToggleGovernanceBridge {
    async fn publication_guard(
        &self,
        _scope: &CellScope,
        _req: &PushJudgmentRequest,
        _forced: &std::collections::BTreeSet<String>,
        _auth_headers: &HeaderMap,
    ) -> Result<Box<dyn Send>, String> {
        if self.locked.load(Ordering::SeqCst) {
            return Err("branch locked after judgment".to_owned());
        }
        Ok(Box::new(()))
    }

    async fn judge_git_push(
        &self,
        scope: &CellScope,
        req: &PushJudgmentRequest,
        forced: &std::collections::BTreeSet<String>,
        auth_headers: &HeaderMap,
    ) -> Result<PushPolicyDecision, String> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if let Some(cell) = &self.cell {
            return cell.judge_git_push(scope, req, forced, auth_headers).await;
        }
        if self.allow.load(Ordering::SeqCst) {
            Ok(PushPolicyDecision::allow(Some(
                "receipt-git-allow-001".to_owned(),
            )))
        } else {
            Ok(PushPolicyDecision::deny(
                "policy.branch_protected",
                "direct push to refs/heads/main is refused by cell policy",
            ))
        }
    }
}

fn demo_scope() -> CellScope {
    CellScope {
        org_id: "org_acme".to_owned(),
        environment_id: "prod".to_owned(),
    }
}

fn make_git_commit(
    filename: &str,
    content: &[u8],
    parent: Option<&GitOid>,
    message: &str,
) -> Result<(GitObject, GitObject, GitObject)> {
    let blob = GitObject::new(GitHashFormat::Sha1, GitObjectKind::Blob, content.to_vec());
    let mut tree_body = format!("100644 {filename}\0").into_bytes();
    tree_body.extend_from_slice(&blob.oid.to_raw_bytes()?);
    let tree = GitObject::new(GitHashFormat::Sha1, GitObjectKind::Tree, tree_body);
    let parent_line = parent.map_or_else(String::new, |p| format!("parent {p}\n"));
    let commit_body = format!(
        "tree {}\n{parent_line}author Norn <norn@example.com> 1700000000 +0000\ncommitter Norn <norn@example.com> 1700000000 +0000\n\n{message}\n",
        tree.oid
    )
    .into_bytes();
    let commit = GitObject::new(GitHashFormat::Sha1, GitObjectKind::Commit, commit_body);
    Ok((blob, tree, commit))
}

fn make_receive_pack_body(
    old_oid: &GitOid,
    new_oid: &GitOid,
    ref_name: &str,
    objects: &[GitObject],
) -> Result<Vec<u8>> {
    let built = build_pack(GitHashFormat::Sha1, objects)?;
    let cmd = format!("{old_oid} {new_oid} {ref_name}\0report-status\n");
    let mut body = encode_pkt_line(cmd.as_bytes())?;
    body.extend_from_slice(b"0000");
    body.extend_from_slice(&built.pack_bytes);
    Ok(body)
}

fn make_upload_pack_body(wants: &[&GitOid], haves: &[&GitOid]) -> Result<Vec<u8>> {
    let mut body = Vec::new();
    for (idx, want) in wants.iter().enumerate() {
        let line = if idx == 0 {
            format!("want {want} side-band-64k\n")
        } else {
            format!("want {want}\n")
        };
        body.extend_from_slice(&encode_pkt_line(line.as_bytes())?);
    }
    body.extend_from_slice(b"0000");
    for have in haves {
        body.extend_from_slice(&encode_pkt_line(format!("have {have}\n").as_bytes())?);
    }
    body.extend_from_slice(&encode_pkt_line(b"done\n")?);
    Ok(body)
}

fn extract_sideband_pack(response: &[u8]) -> Result<Vec<u8>> {
    let mut pos = 0_usize;
    let (nak, consumed) = read_pkt_line(response)?;
    assert_eq!(nak, PktLine::Data(b"NAK\n".to_vec()));
    pos = pos.saturating_add(consumed);

    let mut pack_bytes = Vec::new();
    while pos < response.len() {
        let (frame, step) = read_pkt_line(&response[pos..])?;
        pos = pos.saturating_add(step);
        match frame {
            PktLine::Flush => break,
            PktLine::Delim => {}
            PktLine::Data(chunk) => {
                if chunk.first() == Some(&1_u8) {
                    pack_bytes.extend_from_slice(&chunk[1..]);
                }
            }
        }
    }
    Ok(pack_bytes)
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
    let git_info = parse_route_target(
        "/git/org_acme/prod/core-repo/info/refs",
        "service=git-upload-pack",
    )
    .expect("valid git info/refs route");
    assert_eq!(
        git_info,
        RouteTarget::GitRepo {
            scope: demo_scope(),
            repo_id: "core-repo".to_owned(),
        }
    );

    let git_push = parse_route_target("/git/org_acme/prod/core-repo/git-receive-pack", "")
        .expect("valid git receive-pack route");
    assert_eq!(
        git_push,
        RouteTarget::GitRepo {
            scope: demo_scope(),
            repo_id: "core-repo".to_owned(),
        }
    );

    let search = parse_route_target("/v2/search/index", "orgId=org_acme&environmentId=prod")
        .expect("valid search index route");
    assert_eq!(search, RouteTarget::Search(demo_scope()));
    let live = parse_route_target("/v2/search/query", "orgId=org_acme&environmentId=prod")
        .expect("valid live search route");
    assert_eq!(live, RouteTarget::Cell(demo_scope()));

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
        "/git/org_acme/manifest.json/core/info/refs",
        "/git/org_acme/prod/../escape/info/refs",
        "/git/../escape/prod/repo/info/refs",
        "/git/org_acme/prod/repo/../escape",
        "/git/org_acme/prod/manifest.json/info/refs",
        "/git/org_acme/prod/%2e%2e/info/refs",
        "/v2/search/../escape",
        "/v2/analytics/../escape",
    ] {
        assert!(
            parse_route_target(bad_path, "orgId=org_acme&environmentId=prod").is_err(),
            "expected traversal path `{bad_path}` to be rejected"
        );
    }

    assert!(
        parse_route_target("/v2/search/index", "orgId=../escape&environmentId=prod").is_err(),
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
            git: GitHosting::Governed,
            agents: true,
        },
    ));
    for (method, path) in [
        ("POST", "/v2/search/index?orgId=org_acme&environmentId=prod"),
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
    for (method, tail) in [
        ("GET", "info/refs"),
        ("POST", "git-upload-pack"),
        ("POST", "git-receive-pack"),
        ("POST", "compact"),
    ] {
        for (host, status) in [
            (&router, StatusCode::NOT_FOUND),
            (&enabled, StatusCode::FORBIDDEN),
        ] {
            let req = http::Request::builder()
                .method(method)
                .uri(format!("/git/org_acme/prod/core-repo/{tail}"))
                .body(axum::body::Body::empty())?;
            assert_eq!(Arc::clone(host).serve(req).await.status(), status);
        }
    }
    Ok(())
}

#[test]
fn governance_response_parser_is_strictly_fail_closed() {
    let allowed = parse_governance_action_response(
        StatusCode::OK,
        br#"{"ok":true,"output":{"receipt":{"verdict":"allowed"}},"receiptHash":"rcpt-1"}"#,
    );
    assert!(allowed.allowed);
    assert_eq!(allowed.receipt_hash.as_deref(), Some("rcpt-1"));

    for forged in [
        r#"{"allowed":true}"#,
        r#"{"ok":true,"output":{"allowed":true},"receiptHash":"fake"}"#,
        r#"{"ok":true,"output":{"receipt":{"verdict":"allowed"}}}"#,
    ] {
        assert!(!parse_governance_action_response(StatusCode::OK, forged.as_bytes()).allowed);
    }
    let missing_explicit_allow =
        parse_governance_action_response(StatusCode::OK, br#"{"ok":true,"output":{}}"#);
    assert!(!missing_explicit_allow.allowed);

    let denied_output = parse_governance_action_response(
        StatusCode::OK,
        br#"{"ok":true,"output":{"allowed":false,"refusalCode":"policy.deny","reason":"blocked"}}"#,
    );
    assert!(!denied_output.allowed);
    assert_eq!(denied_output.refusal_code.as_deref(), Some("policy.deny"));

    let forbidden = parse_governance_action_response(
        StatusCode::FORBIDDEN,
        br#"{"ok":false,"refusal":{"code":"authz.denied","explanation":"forbidden"}}"#,
    );
    assert!(!forbidden.allowed);
    assert_eq!(forbidden.refusal_code.as_deref(), Some("authz.denied"));

    let non_json = parse_governance_action_response(StatusCode::OK, b"not-json");
    assert!(!non_json.allowed);
}

#[tokio::test]
async fn git_repo_service_end_to_end_governance_cas_fetch_and_compaction() -> Result<()> {
    let memory = Arc::new(InMemoryBlobStore::new());
    let store: Arc<dyn DisaggregatedBlobStore> = Arc::<InMemoryBlobStore>::clone(&memory);
    let bridge = Arc::new(ToggleGovernanceBridge::new(false));
    let bridge_dyn: Arc<dyn CellGovernanceBridge> = Arc::<ToggleGovernanceBridge>::clone(&bridge);
    let config = GitRepoConfig::new("org_acme", "prod", "app-repo");
    let service = GitRepoService::new(Arc::clone(&store), config, bridge_dyn);

    let empty_text = String::from_utf8(service.info_refs(GitService::ReceivePack).await?)?;
    assert!(empty_text.contains("# service=git-receive-pack"));
    assert!(empty_text.contains("capabilities^{}"));
    assert!(empty_text.contains("no-thin"));

    let zero = GitOid::zero(GitHashFormat::Sha1);
    let (blob1, tree1, commit1) = make_git_commit("README.md", b"v1\n", None, "first")?;
    let commit1_oid = commit1.oid.clone();
    let (_, _, orphan) = make_git_commit("unused", b"unreachable", None, "orphan")?;
    let orphan_oid = orphan.oid.clone();
    let push1_body = make_receive_pack_body(
        &zero,
        &commit1_oid,
        "refs/heads/main",
        &[blob1, tree1, commit1, orphan],
    )?;

    let denied = service
        .receive_pack("alice", &push1_body, &HeaderMap::new())
        .await?;
    assert!(!denied.applied);
    assert_eq!(memory.write_count(), 0);
    assert_eq!(denied.generation, 0);
    assert_eq!(bridge.call_count(), 1);
    let manifest_after_deny = service.load_manifest().await?;
    assert_eq!(manifest_after_deny.generation, 0);
    assert!(
        manifest_after_deny.refs.is_empty(),
        "denied push must not commit any refs"
    );
    assert!(
        manifest_after_deny.layers.is_empty(),
        "denied push must not stage any pack layers"
    );

    bridge.set_allowed(true);
    bridge.locked.store(true, Ordering::SeqCst);
    let stopped = service
        .receive_pack("alice", &push1_body, &HeaderMap::new())
        .await?;
    assert!(!stopped.applied);
    assert_eq!(
        stopped.decision.refusal_code.as_deref(),
        Some("governance.publication_refused")
    );
    assert_eq!(memory.write_count(), 0);
    bridge.locked.store(false, Ordering::SeqCst);
    let applied1 = service
        .receive_pack("alice", &push1_body, &HeaderMap::new())
        .await?;
    assert!(applied1.applied);
    assert_eq!(applied1.generation, 1);
    assert!(!service.load_manifest().await?.contains_object(&orphan_oid));
    assert!(applied1.layer_id.is_some());
    let nested = make_receive_pack_body(&zero, &commit1_oid, "refs/heads/main/topic", &[])?;
    assert!(matches!(
        service
            .receive_pack("alice", &nested, &HeaderMap::new())
            .await,
        Err(GitLakeError::Protocol(_))
    ));

    let stale_err = service
        .receive_pack("alice", &push1_body, &HeaderMap::new())
        .await
        .expect_err("stale old_oid must fail with RefConflict");
    assert!(matches!(stale_err, GitLakeError::RefConflict { .. }));

    let (blob2, tree2, commit2) =
        make_git_commit("README.md", b"v2\n", Some(&commit1_oid), "second")?;
    let commit2_oid = commit2.oid.clone();
    let push2_body = make_receive_pack_body(
        &commit1_oid,
        &commit2_oid,
        "refs/heads/main",
        &[blob2, tree2, commit2],
    )?;
    let applied2 = service
        .receive_pack("alice", &push2_body, &HeaderMap::new())
        .await?;
    assert!(applied2.applied);
    assert_eq!(applied2.generation, 2);

    assert_git_upload_compact_and_cold_restart(&service, &commit1_oid, &commit2_oid).await?;
    Ok(())
}

async fn assert_git_upload_compact_and_cold_restart(
    service: &GitRepoService,
    commit1_oid: &GitOid,
    commit2_oid: &GitOid,
) -> Result<()> {
    let clone_req = make_upload_pack_body(&[commit2_oid], &[])?;
    let clone_pack = extract_sideband_pack(&service.upload_pack(&clone_req).await?)?;
    assert_eq!(
        parse_pack(GitHashFormat::Sha1, &clone_pack, &PackLimits::default())?.len(),
        6
    );

    let incr_req = make_upload_pack_body(&[commit2_oid], &[commit1_oid])?;
    let mut negotiation = incr_req.clone();
    negotiation.truncate(
        negotiation
            .len()
            .saturating_sub(encode_pkt_line(b"done\n")?.len()),
    );
    negotiation.extend_from_slice(b"0000");
    assert_eq!(
        service.upload_pack(&negotiation).await?,
        encode_pkt_line(b"NAK\n")?
    );
    let incr_pack = extract_sideband_pack(&service.upload_pack(&incr_req).await?)?;
    assert_eq!(
        parse_pack(GitHashFormat::Sha1, &incr_pack, &PackLimits::default())?.len(),
        3
    );

    let compacted = service
        .compact(2)
        .await?
        .expect("compaction should run for 2 L0 layers");
    assert_eq!(compacted.compacted_layer_count, 2);
    assert_eq!(compacted.object_count, 6);
    assert_eq!(compacted.generation, 3);

    service.cache().wipe();
    assert_eq!(service.cache().stats().cached_bytes, 0);
    let cold_pack = extract_sideband_pack(&service.upload_pack(&clone_req).await?)?;
    assert_eq!(
        parse_pack(GitHashFormat::Sha1, &cold_pack, &PackLimits::default())?.len(),
        6
    );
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
        },
        visibility: vec![("doc.Note".to_owned(), "note-0".to_owned())],
        field_masks: Vec::new(),
    };
    let untrusted: SearchQueryRequest = serde_json::from_value(serde_json::to_value(&request)?)?;
    assert_eq!(untrusted.visibility, Vec::<(String, String)>::new());
    Ok(())
}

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
    };
    let mut authorized = headers.clone();
    authorized.insert("authorization", issue("viewer").parse()?);
    let response = svc.governed_query(&query, &authorized).await?;
    assert_eq!(response.hits.len(), 1);
    assert_eq!(response.total_hits, 65);
    let mut single = query;
    single.text = None;
    let single_response = svc.governed_query(&single, &authorized).await?;
    assert_eq!(single_response.total_hits, 65);
    let mut once = headers.clone();
    once.insert("authorization", issue("once").parse()?);
    assert_eq!(svc.governed_query(&single, &once).await?.total_hits, 64);
    assert_eq!(ONCE_REQUESTS.load(Ordering::Relaxed), 4);
    for role in ["changed", "replaced", "redefined"] {
        let mut moved = headers.clone();
        moved.insert("authorization", issue(role).parse()?);
        assert!(matches!(
            svc.governed_query(&single, &moved).await,
            Err(norn_cell::search::SearchError::SnapshotMoved)
        ));
    }
    assert_eq!(CHANGING_REQUESTS.load(Ordering::Relaxed), 6);
    let mut truncated = headers.clone();
    truncated.insert("authorization", issue("truncated").parse()?);
    assert!(matches!(
        svc.governed_query(&single, &truncated).await,
        Err(norn_cell::search::SearchError::Storage(_))
    ));
    assert_eq!(single_response.hits.len(), 1);
    let mut misbound = headers.clone();
    misbound.insert("authorization", issue("misbound").parse()?);
    assert_eq!(svc.governed_query(&single, &misbound).await?.total_hits, 60);
    let mut denied = headers.clone();
    denied.insert("authorization", issue("member").parse()?);
    assert_eq!(svc.governed_query(&single, &denied).await?.total_hits, 0);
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
    };
    let mut viewer = headers.clone();
    viewer.insert("authorization", issue("viewer").parse()?);
    let mut limited_headers = headers.clone();
    limited_headers.insert("authorization", issue("limited").parse()?);

    let resp_a = svc_a.governed_query(&query, &viewer).await?;
    let resp_b = svc_b.governed_query(&query, &viewer).await?;

    assert_eq!(resp_a.total_hits, 2);
    assert_eq!(resp_b.total_hits, resp_a.total_hits);
    assert_eq!(
        serde_json::to_value(&resp_a)?,
        serde_json::to_value(&resp_b)?
    );
    let mut limited = query.clone();
    assert_eq!(
        svc_b
            .governed_query(&limited, &limited_headers)
            .await?
            .total_hits,
        0
    );
    limited.mode = SearchMode::Trigram;
    limited.text = None;
    limited.substring = Some("quantum".into());
    assert_eq!(
        svc_b
            .governed_query(&limited, &limited_headers)
            .await?
            .total_hits,
        1
    );
    limited.substring = Some("alpha".into());
    assert_eq!(
        svc_b
            .governed_query(&limited, &limited_headers)
            .await?
            .total_hits,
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
    let revoked_resp = svc.governed_query(query, &revoked_headers).await?;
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
    let private = svc
        .governed_query(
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
    let after_compact = svc.governed_query(query, &viewer_headers).await?;
    assert_eq!(after_compact.total_hits, 3);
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
        supersede_segment_ids: Vec::new(),
        tombstone_segment_ids: Vec::new(),
    };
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
    request.segment_id = "seg-reuse".to_owned();
    request.snapshot = make_snapshot_pin(&scope, 40);
    assert!(svc.publish_segment(&request).await.is_err());
    request.object_path.make_ascii_uppercase();
    assert!(svc.publish_segment(&request).await.is_err());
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

    drop(store);
    drop(LocalFsBlobStore::open(dir.clone())?);
    let _cleanup_post = std::fs::remove_dir_all(&dir);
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
        _ => (
            id == "secret" || role == "member",
            false,
            json!({"title": "alpha", "body": "ledger", "status": "active"}),
        ),
    };
    json!({
        "objectType": "doc.Note",
        "id": id,
        "scope": "org_acme/prod",
        "version": if id == "stale" { 2 } else { 1 },
        "withheld": withheld,
        "withheldProperties": if restricted_partial { vec!["body", "status"] } else { vec![] },
        "masked": if restricted_partial {
            json!({"body": {"mode": "refuse", "markings": ["doc.private"], "revealable": false}, "status": {"mode": "refuse", "markings": ["doc.private"], "revealable": false}})
        } else {
            json!({})
        },
        "values": values
    })
}

async fn projection_fixture(request: axum::extract::Request) -> axum::Json<serde_json::Value> {
    use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD as B64};
    use serde_json::json;
    let token = request.headers()["authorization"]
        .to_str()
        .unwrap()
        .strip_prefix("Bearer ")
        .unwrap();
    let claims: serde_json::Value =
        serde_json::from_slice(&B64.decode(token.split('.').nth(1).unwrap()).unwrap()).unwrap();
    let role = claims["norn"]["role"].as_str().unwrap();
    let keys: Vec<(String, String)> = serde_json::from_slice(
        &axum::body::to_bytes(request.into_body(), 65536)
            .await
            .unwrap(),
    )
    .unwrap();
    assert!((1..=64).contains(&keys.len()));
    let reader = match role {
        "once" | "changed" | "replaced" | "redefined" | "truncated" | "misbound" => "viewer",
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
    if role == "misbound" {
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
    axum::Json(json!([revision, rows]))
}

async fn cell_fixture(request: axum::extract::Request) -> axum::Json<serde_json::Value> {
    use serde_json::json;
    let path = request.uri().path().to_owned();
    if path == "/metadata" {
        return axum::Json(json!({}));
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
    let bytes = axum::body::to_bytes(request.into_body(), 65536)
        .await
        .unwrap();
    let msg: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    let ids = &msg["ids"];
    let input = &msg["input"];
    assert_eq!(ids["repo"], "core");
    assert_eq!(ids["rule"], "main-rule");
    assert_eq!(ids["receipt"], input["receipt_id"]);
    assert_eq!(ids["receipt"], msg["idempotencyKey"]);
    let protected = ids.get("pr").is_some();
    let action = if protected {
        "code.judge_git_push"
    } else {
        "code.judge_direct_git_push"
    };
    assert!(path.contains(&format!("/v2/actions/{action}")));
    assert_eq!(msg["actionId"], action);
    assert_eq!(input["is_force_push"], protected);
    if path.ends_with("/preflight") {
        return axum::Json(json!({"ok":true}));
    }
    axum::Json(json!({"ok":true,"receiptHash":"hash","output":{"receipt":{
        "verdict":"allowed","id":ids["receipt"],"actor_id":"user:alice","pull_request_id":ids["pr"],
        "ref_name":input["ref_name"],"old_oid":input["old_oid"],"new_oid":input["new_oid"]
    }}}))
}

#[tokio::test]
async fn scoped_storage_authority_and_cell_judgments() -> Result<()> {
    use norn_cell_rivet::access;
    let services = StorageServices {
        analytics: false,
        search: true,
        git: GitHosting::Governed,
        agents: true,
    };
    let (client, server, issue) =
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
        ("viewer", "query", "prod", false),
        ("viewer", "index", "prod", false),
        ("admin", "index", "prod", true),
        ("admin", "query", "dev", false),
        ("admin", "unknown", "prod", false),
        ("admin", "projections", "prod", false),
        ("member", "query", "prod", false),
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
    assert_member_storage_reads(&headers).await?;
    assert_governed_search(&headers, &issue).await?;
    assert_hybrid_count_beyond_fusion_window(&headers, &issue).await?;
    assert_search_non_interference_warm_revocation_and_compaction(&headers, &issue).await?;
    let outcome = assert_cell_push_fencing(client, headers).await;
    server.abort();
    outcome
}

async fn assert_member_storage_reads(headers: &HeaderMap) -> Result<()> {
    use norn_cell_rivet::access;
    let git_target = RouteTarget::GitRepo {
        scope: demo_scope(),
        repo_id: "core-repo".to_owned(),
    };
    for (query, expected) in [
        ("service=git-upload-pack", true),
        ("orgId=other", false),
        ("environmentId=dev", false),
    ] {
        let uri = format!("/git/org_acme/prod/core-repo/info/refs?{query}").parse()?;
        assert_eq!(
            access::authorize(&git_target, &http::Method::GET, &uri, headers)
                .await
                .is_some(),
            expected
        );
    }
    Ok(())
}

async fn assert_governed_search(
    headers: &HeaderMap,
    issue: &impl Fn(&str) -> String,
) -> Result<()> {
    let docs = ["inv:01", "stale", "secret", "mismatch", "partial"]
        .into_iter()
        .enumerate()
        .map(|(i, id)| {
            make_search_doc(
                u32::try_from(i).unwrap_or_default(),
                id,
                1,
                1,
                if id == "partial" {
                    "Visible Public Title"
                } else {
                    "alpha"
                },
                match id {
                    "mismatch" => "other",
                    "partial" => "classified hidden body",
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
    };
    let mut authorized = headers.clone();
    authorized.insert("authorization", issue("viewer").parse()?);
    let result = search.governed_query(&query, &authorized).await?;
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
    let revoked = search.governed_query(&query, &role_changed).await?;
    assert_eq!(revoked.total_hits, 0);
    assert_eq!(revoked.hits.len(), 0);
    let restored = search.governed_query(&query, &authorized).await?;
    assert_eq!(restored, result);

    assert_partial_field_search(&search, &authorized).await?;

    assert!(matches!(
        search
            .governed_query(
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
    };
    let visible = search.governed_query(&partial, authorized).await?;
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
    let hidden_body = search
        .governed_query(
            &SearchQuery {
                substring: Some("classified".to_owned()),
                ..partial.clone()
            },
            authorized,
        )
        .await?;
    assert_eq!(hidden_body.total_hits, 0);
    let hidden_filter = search
        .governed_query(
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
    let whole_document = search
        .governed_query(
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

async fn assert_cell_push_fencing(
    client: rivetkit::client::Client,
    mut headers: HeaderMap,
) -> Result<()> {
    use norn_cell_rivet::git_actor::RivetCellGovernanceBridge;
    let store = Arc::new(InMemoryBlobStore::new());
    let without_slot = GitRepoService::new(
        Arc::<InMemoryBlobStore>::clone(&store),
        GitRepoConfig::new("org_acme", "prod", "core"),
        Arc::new(RivetCellGovernanceBridge::new(client.clone())),
    );
    let git = GitRepoService::new(
        Arc::<InMemoryBlobStore>::clone(&store),
        GitRepoConfig::new("org_acme", "prod", "core"),
        Arc::new(ToggleGovernanceBridge {
            cell: Some(RivetCellGovernanceBridge::new(client)),
            ..ToggleGovernanceBridge::new(true)
        }),
    );
    let mut old = GitOid::zero(GitHashFormat::Sha1);
    for (msg, binding) in [
        (
            "initial",
            r#"[{"ref_name":"refs/heads/main","rule":"main-rule"}]"#,
        ),
        (
            "rewrite",
            r#"[{"ref_name":"refs/heads/main","rule":"main-rule","pr":"merged"}]"#,
        ),
    ] {
        let (blob, tree, commit) = make_git_commit("README", b"data", None, msg)?;
        let new = commit.oid.clone();
        let body = make_receive_pack_body(&old, &new, "refs/heads/main", &[blob, tree, commit])?;
        let before = store.write_count();
        headers.remove("x-norn-git-bindings");
        assert!(
            !git.receive_pack("user:alice", &body, &headers)
                .await?
                .applied
        );
        headers.insert("x-norn-git-bindings", binding.parse()?);
        assert!(!git.receive_pack("mallory", &body, &headers).await?.applied);
        let blocked = without_slot
            .receive_pack("user:alice", &body, &headers)
            .await?;
        assert_eq!(
            blocked.decision.refusal_code.as_deref(),
            Some("governance.publication_refused")
        );
        assert!(!blocked.applied);
        assert_eq!(store.write_count(), before);
        assert!(
            git.receive_pack("user:alice", &body, &headers)
                .await?
                .applied
        );
        old = new;
    }
    Ok(())
}
