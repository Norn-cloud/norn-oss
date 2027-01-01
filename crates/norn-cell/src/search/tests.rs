#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "test module helpers and assertions"
)]

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::sync::Arc;

use object_store::memory::InMemory;
use object_store::path::Path as ObjectPath;
use object_store::{ObjectStore, ObjectStoreExt as _};
use tempfile::TempDir;

use crate::hegel_support::{TestCase, cases, draw};

use super::manifest::{MANIFEST_FORMAT, SearchManifest, SegmentManifestEntry};
use super::scoring::{
    AuthorizedCorpus, PostingBlockRef, canonical_query_terms, rrf_fuse, score_bm25_block_max_wand,
    score_bm25_exhaustive, term_bucket,
};
use super::segment::{
    BlockKind, DocMetaBlock, DocMetaEntry, EncodedSegment, PostingBlock, PostingBlockSummary,
    PostingDirBlock, SegmentBuildConfig, SegmentBuilder, StoredDocFields, doc_meta_label,
    posting_dir_label, posting_label,
};
use super::store::{DisaggregatedSearchStore, DisposableSearchCache, LoadedManifest};
use super::types::{
    AnalyzerPin, EmbeddingPin, FilterPredicate, SearchDocument, SearchError, SearchHit, SearchMode,
    SearchQuery, SearchResponse, VectorMetric, VisibilitySet,
};

const ONE_MIB: u64 = 1_048_576;

fn run_async<F: Future>(future: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("build current-thread tokio runtime")
        .block_on(future)
}

fn default_embedding_pin() -> EmbeddingPin {
    EmbeddingPin {
        model_id: "test-embed-v1".to_owned(),
        dims: 4,
        metric: VectorMetric::Cosine,
    }
}

struct DocSpec<'a> {
    doc_id: u32,
    object_type: &'a str,
    object_id: &'a str,
    version: u64,
    commit_seq: u64,
    title: &'a str,
    secret_note: &'a str,
    status: &'a str,
    embedding: Vec<f32>,
}

fn make_doc(spec: DocSpec<'_>) -> SearchDocument {
    let mut text_fields = BTreeMap::new();
    text_fields.insert("title".to_owned(), spec.title.to_owned());
    text_fields.insert("secret_note".to_owned(), spec.secret_note.to_owned());
    let mut filter_fields = BTreeMap::new();
    filter_fields.insert("status".to_owned(), spec.status.to_owned());
    SearchDocument {
        doc_id: spec.doc_id,
        object_type: spec.object_type.to_owned(),
        object_id: spec.object_id.to_owned(),
        version: spec.version,
        commit_seq: spec.commit_seq,
        text_fields,
        filter_fields,
        embedding: Some(spec.embedding),
    }
}

fn base_manifest(
    embedding: Option<EmbeddingPin>,
    segments: Vec<SegmentManifestEntry>,
    frontier_commit_seq: u64,
) -> SearchManifest {
    SearchManifest {
        followed: None,
        rebuilds: 0,
        format: MANIFEST_FORMAT.to_owned(),
        generation: 1,
        parent_manifest_sha256: None,
        org_id: "org-test".to_owned(),
        environment_id: "env-prod".to_owned(),
        world: "main".to_owned(),
        frontier_commit_seq,
        policy_hash: "policy-v1".to_owned(),
        analyzer: AnalyzerPin::default(),
        embedding,
        segments,
        tombstones: BTreeMap::new(),
    }
}

fn new_store(
    mem: &Arc<InMemory>,
    prefix: &str,
    cache_dir: Option<std::path::PathBuf>,
) -> DisaggregatedSearchStore {
    let obj_store: Arc<dyn ObjectStore> = Arc::<InMemory>::clone(mem);
    DisaggregatedSearchStore::new(
        obj_store,
        prefix,
        DisposableSearchCache::new(ONE_MIB, cache_dir),
    )
}

fn assert_responses_bit_identical(lhs: &SearchResponse, rhs: &SearchResponse, label: &str) {
    assert_eq!(
        serde_json::to_value(lhs).expect("left"),
        serde_json::to_value(rhs).expect("right"),
        "{label}"
    );
    assert_eq!(
        lhs.total_hits, rhs.total_hits,
        "{label}: total_hits mismatch"
    );
    assert_eq!(
        lhs.hits.len(),
        rhs.hits.len(),
        "{label}: hit count mismatch"
    );
    for (rank, (a, b)) in lhs.hits.iter().zip(rhs.hits.iter()).enumerate() {
        assert_eq!(a.object_type, b.object_type, "{label}: rank {rank} type");
        assert_eq!(a.object_id, b.object_id, "{label}: rank {rank} id");
        assert_eq!(a.version, b.version, "{label}: rank {rank} version");
        assert_eq!(
            a.score.to_bits(),
            b.score.to_bits(),
            "{label}: rank {rank} score bits differ ({} vs {})",
            a.score,
            b.score
        );
        assert_eq!(a.snippet, b.snippet, "{label}: rank {rank} snippet");
    }
}

fn bind_doc(
    visibility: &mut VisibilitySet,
    segment_idx: usize,
    doc: &SearchDocument,
    restricted: &BTreeSet<String>,
) {
    let stored = StoredDocFields {
        doc_id: doc.doc_id,
        text_fields: doc.text_fields.clone(),
        filter_fields: doc.filter_fields.clone(),
    };
    let values: BTreeMap<String, norn_ir::RuntimeValue> = doc
        .text_fields
        .iter()
        .chain(doc.filter_fields.iter())
        .map(|(name, value)| (name.clone(), norn_ir::RuntimeValue::String(value.clone())))
        .collect();
    visibility.bind_projection(
        (doc.object_type.clone(), doc.object_id.clone()),
        (segment_idx, doc.doc_id),
        doc.version,
        &stored,
        &values,
        restricted,
    );
}

fn bind_segment_docs(segment_idx: usize, docs: &[SearchDocument]) -> VisibilitySet {
    let mut visibility = VisibilitySet::empty();
    let empty = BTreeSet::new();
    for doc in docs {
        bind_doc(&mut visibility, segment_idx, doc, &empty);
    }
    visibility
}

fn authorized_fixture_docs() -> Vec<SearchDocument> {
    vec![
        make_doc(DocSpec {
            doc_id: 0,
            object_type: "Invoice",
            object_id: "inv-01",
            version: 1,
            commit_seq: 10,
            title: "quantum ledger settlement alpha alpha",
            secret_note: "restricted audit key 999",
            status: "open",
            embedding: vec![0.9, 0.1, 0.0, 0.0],
        }),
        make_doc(DocSpec {
            doc_id: 1,
            object_type: "Invoice",
            object_id: "inv-02",
            version: 1,
            commit_seq: 11,
            title: "quantum billing reconciliation beta",
            secret_note: "internal margin 42",
            status: "open",
            embedding: vec![0.8, 0.2, 0.0, 0.0],
        }),
        make_doc(DocSpec {
            doc_id: 2,
            object_type: "Invoice",
            object_id: "inv-03",
            version: 1,
            commit_seq: 12,
            title: "settlement treasury ledger gamma",
            secret_note: "confidential routing",
            status: "closed",
            embedding: vec![0.1, 0.9, 0.0, 0.0],
        }),
        make_doc(DocSpec {
            doc_id: 3,
            object_type: "Ticket",
            object_id: "tkt-01",
            version: 1,
            commit_seq: 13,
            title: "alpha quantum dispatch queue",
            secret_note: "private escalation",
            status: "open",
            embedding: vec![0.7, 0.3, 0.1, 0.0],
        }),
        make_doc(DocSpec {
            doc_id: 4,
            object_type: "Ticket",
            object_id: "tkt-02",
            version: 1,
            commit_seq: 14,
            title: "ledger compliance check delta",
            secret_note: "sealed note",
            status: "open",
            embedding: vec![0.0, 0.1, 0.9, 0.0],
        }),
    ]
}

fn hidden_adversarial_docs(start_doc_id: u32, count: u32) -> Vec<SearchDocument> {
    let mut out = Vec::new();
    for offset in 0..count {
        let doc_id = start_doc_id.saturating_add(offset);
        let repeat_count = usize::try_from(offset.checked_rem(7).unwrap_or(0)).unwrap_or(0);
        let padding = "quantum ledger settlement alpha ".repeat(repeat_count.saturating_add(8));
        let id = format!("hidden-{offset:03}");
        let title = format!("quantum alpha settlement {padding}");
        out.push(make_doc(DocSpec {
            doc_id,
            object_type: "Invoice",
            object_id: &id,
            version: 1,
            commit_seq: 100_u64.saturating_add(u64::from(offset)),
            title: &title,
            secret_note: "top secret hidden payload",
            status: "open",
            embedding: vec![0.9, 0.1, 0.0, 0.0],
        }));
    }
    out
}

fn non_interference_queries() -> Vec<(&'static str, SearchQuery)> {
    vec![
        (
            "bm25_exhaustive",
            SearchQuery {
                mode: SearchMode::Bm25Exhaustive,
                text: Some("quantum ledger alpha".to_owned()),
                vector: None,
                substring: None,
                filters: vec![],
                top_k: 5,
                include_snippets: true,
            },
        ),
        (
            "bm25_wand",
            SearchQuery {
                mode: SearchMode::Bm25Wand,
                text: Some("quantum ledger alpha".to_owned()),
                vector: None,
                substring: None,
                filters: vec![FilterPredicate::Eq {
                    field: "status".to_owned(),
                    value: "open".to_owned(),
                }],
                top_k: 3,
                include_snippets: true,
            },
        ),
        (
            "vector",
            SearchQuery {
                mode: SearchMode::Vector,
                text: None,
                vector: Some(vec![0.9, 0.1, 0.0, 0.0]),
                substring: None,
                filters: vec![],
                top_k: 4,
                include_snippets: true,
            },
        ),
        (
            "trigram",
            SearchQuery {
                mode: SearchMode::Trigram,
                text: None,
                vector: None,
                substring: Some("quantum".to_owned()),
                filters: vec![],
                top_k: 5,
                include_snippets: true,
            },
        ),
        (
            "hybrid_rrf",
            SearchQuery {
                mode: SearchMode::HybridRrf,
                text: Some("quantum alpha".to_owned()),
                vector: Some(vec![0.85, 0.15, 0.0, 0.0]),
                substring: Some("ledger".to_owned()),
                filters: vec![],
                top_k: 4,
                include_snippets: true,
            },
        ),
    ]
}

async fn publish_single_segment_store(
    docs: &[SearchDocument],
    config: SegmentBuildConfig,
) -> (Arc<InMemory>, DisaggregatedSearchStore, LoadedManifest) {
    let mem = Arc::new(InMemory::new());
    let search_store = new_store(&mem, "org-test/search", None);
    let encoded = SegmentBuilder::build_with_config(
        "seg-01",
        AnalyzerPin::default(),
        Some(default_embedding_pin()),
        docs,
        config,
    )
    .expect("build segment");
    let seg_entry = search_store
        .publish_segment(&encoded)
        .await
        .expect("publish segment");
    let manifest = base_manifest(Some(default_embedding_pin()), vec![seg_entry], 50);
    let loaded = search_store
        .advance_manifest(None, &manifest)
        .await
        .expect("publish initial manifest");
    (mem, search_store, loaded)
}

fn partial_search_queries() -> [SearchQuery; 6] {
    let full_text = SearchQuery {
        mode: SearchMode::Bm25Exhaustive,
        text: Some("publicable".to_owned()),
        vector: None,
        substring: None,
        filters: Vec::new(),
        top_k: 5,
        include_snippets: true,
    };
    let hidden = || {
        vec![FilterPredicate::Eq {
            field: "status".to_owned(),
            value: "closed".to_owned(),
        }]
    };
    let exact = SearchQuery {
        mode: SearchMode::Trigram,
        text: None,
        substring: Some("publicable".to_owned()),
        ..full_text.clone()
    };
    let vector = SearchQuery {
        mode: SearchMode::Vector,
        text: None,
        vector: Some(vec![0.9, 0.1, 0.0, 0.0]),
        ..full_text.clone()
    };
    [
        SearchQuery {
            mode: SearchMode::Bm25Wand,
            filters: hidden(),
            ..full_text.clone()
        },
        SearchQuery {
            mode: SearchMode::HybridRrf,
            vector: vector.vector.clone(),
            ..full_text.clone()
        },
        SearchQuery {
            filters: hidden(),
            ..exact.clone()
        },
        exact,
        vector,
        full_text,
    ]
}

#[test]
fn partial_field_visibility_is_noninterfering_across_search_modes() {
    run_async(async {
        let mut sparse_docs = vec![
            make_doc(DocSpec {
                doc_id: 0,
                object_type: "Report",
                object_id: "partial",
                version: 1,
                commit_seq: 10,
                title: "publicable instrumentation notes",
                secret_note: "",
                status: "open",
                embedding: vec![0.9, 0.1, 0.0, 0.0],
            }),
            make_doc(DocSpec {
                doc_id: 1,
                object_type: "Report",
                object_id: "complete",
                version: 1,
                commit_seq: 11,
                title: "publicable system summary",
                secret_note: "routine maintenance",
                status: "open",
                embedding: vec![0.8, 0.2, 0.0, 0.0],
            }),
        ];
        if let Some(partial) = sparse_docs.first_mut() {
            partial.text_fields.remove("secret_note");
            partial.filter_fields.remove("status");
        }

        let mut changed_docs = sparse_docs.clone();
        if let Some(partial) = changed_docs.first_mut() {
            partial.text_fields.insert(
                "secret_note".to_owned(),
                "topsecret queryword concealed-index-term".to_owned(),
            );
            partial
                .filter_fields
                .insert("status".to_owned(), "closed".to_owned());
            partial.embedding = Some(vec![0.0, 0.0, 0.1, 0.9]);
        }

        let config = SegmentBuildConfig {
            posting_block_size: 2,
            ..SegmentBuildConfig::default()
        };
        let (_mem_a, store_a, loaded_a) = publish_single_segment_store(&sparse_docs, config).await;
        let (_mem_b, store_b, loaded_b) = publish_single_segment_store(&changed_docs, config).await;

        let mut visibility = VisibilitySet::empty();
        let partial_restricted = BTreeSet::from(["secret_note".to_owned(), "status".to_owned()]);
        bind_doc(&mut visibility, 0, &sparse_docs[0], &partial_restricted);
        bind_doc(&mut visibility, 0, &sparse_docs[1], &BTreeSet::new());

        let queries = partial_search_queries();
        for (index, query) in queries.iter().enumerate() {
            let left = store_a
                .query_hybrid(loaded_a.manifest(), &visibility, query)
                .await
                .expect("query sparse document");
            let right = store_b
                .query_hybrid(loaded_b.manifest(), &visibility, query)
                .await
                .expect("query changed hidden fields");
            assert_responses_bit_identical(&left, &right, &format!("partial field mode {index}"));
            assert!(left.hits.iter().all(|hit| {
                hit.object_id != "partial"
                    || (query.mode == SearchMode::Trigram && query.filters.is_empty())
            }));
            assert!(!left.hits.iter().any(|hit| {
                hit.snippet
                    .as_deref()
                    .is_some_and(|s| s.contains("queryword"))
            }));
        }

        let public_text = SearchQuery {
            mode: SearchMode::Trigram,
            text: None,
            vector: None,
            substring: Some("publicable".to_owned()),
            filters: vec![],
            top_k: 5,
            include_snippets: true,
        };
        let positive = store_b
            .query_hybrid(loaded_b.manifest(), &visibility, &public_text)
            .await
            .expect("visible partial field search");
        assert!(positive.hits.iter().any(|hit| hit.object_id == "partial"));
        assert!(!positive.hits.iter().any(|hit| {
            hit.snippet
                .as_deref()
                .is_some_and(|s| s.contains("queryword"))
        }));
    });
}

#[test]
fn governed_projection_rebinds_fields_and_rejects_stale_visible_values() {
    let key = ("Report".to_owned(), "partial".to_owned());
    let indexed = StoredDocFields {
        doc_id: 7,
        text_fields: BTreeMap::from([
            ("title".to_owned(), "public summary".to_owned()),
            ("secret".to_owned(), "masked matches index".to_owned()),
        ]),
        filter_fields: BTreeMap::from([("status".to_owned(), "open".to_owned())]),
    };
    let mut values = indexed
        .text_fields
        .iter()
        .chain(&indexed.filter_fields)
        .map(|(name, value)| (name.clone(), norn_ir::RuntimeValue::String(value.clone())))
        .collect::<BTreeMap<_, _>>();
    let mut visibility = VisibilitySet::empty();
    let restricted = BTreeSet::from(["secret".into()]);
    visibility.bind_projection(key.clone(), (0, 7), 1, &indexed, &values, &BTreeSet::new());
    assert!(visibility.permits_field("Report", "partial", "secret"));
    visibility.bind_projection(key.clone(), (0, 7), 1, &indexed, &values, &restricted);
    assert!(visibility.permits_field("Report", "partial", "title"));
    assert!(!visibility.permits_field("Report", "partial", "secret"));
    assert!(visibility.permits_field("Report", "partial", "status"));

    values.insert(
        "status".into(),
        norn_ir::RuntimeValue::String("closed".into()),
    );
    visibility.bind_projection(key.clone(), (0, 7), 1, &indexed, &values, &restricted);
    assert!(!visibility.permits_doc("Report", "partial"));
    assert!(!visibility.allowed_fields.contains_key(&key));
    values.insert(
        "status".into(),
        norn_ir::RuntimeValue::String("open".into()),
    );
    visibility.bind_projection(key.clone(), (0, 7), 1, &indexed, &values, &restricted);
    assert!(visibility.permits_doc("Report", "partial"));
    visibility.bind_projection(key.clone(), (0, 8), 1, &indexed, &values, &restricted);
    assert!(!visibility.permits_doc("Report", "partial"));
    assert!(!visibility.allowed_fields.contains_key(&key));
    visibility.bind_projection(key.clone(), (0, 7), 1, &indexed, &values, &restricted);
    assert!(visibility.permits_doc("Report", "partial"));
    values.remove("title");
    visibility.bind_projection(key.clone(), (0, 7), 1, &indexed, &values, &restricted);
    assert!(!visibility.permits_doc("Report", "partial"));
    assert!(!visibility.allowed_fields.contains_key(&key));
}

#[test]
fn governed_binding_enforces_exact_version_location_and_raw_semantics() {
    let key = ("Report".to_owned(), "doc-1".to_owned());
    let meta = |doc_id, version, commit_seq, doc_len| DocMetaBlock {
        docs: vec![DocMetaEntry {
            doc_id,
            object_type: "Report".to_owned(),
            object_id: "doc-1".to_owned(),
            version,
            commit_seq,
            doc_len,
        }],
    };
    let (seg0, seg1) = (meta(2, 1, 10, 4), meta(5, 2, 20, 6));
    let bm25_query = SearchQuery {
        mode: SearchMode::Bm25Wand,
        text: Some("public".to_owned()),
        vector: None,
        substring: None,
        filters: Vec::new(),
        top_k: 5,
        include_snippets: false,
    };
    let trigram_query = SearchQuery {
        mode: SearchMode::Trigram,
        text: None,
        substring: Some("public".to_owned()),
        ..bm25_query.clone()
    };
    let stored_for = |doc_id| StoredDocFields {
        doc_id,
        text_fields: BTreeMap::from([
            ("title".to_owned(), "public summary".to_owned()),
            ("secret".to_owned(), "hidden".to_owned()),
        ]),
        filter_fields: BTreeMap::from([("status".to_owned(), "open".to_owned())]),
    };
    let base = stored_for(5);
    let values: BTreeMap<_, _> = base
        .text_fields
        .into_iter()
        .chain(base.filter_fields)
        .map(|(name, value)| (name, norn_ir::RuntimeValue::String(value)))
        .collect();
    let restricted = BTreeSet::from(["secret".to_owned()]);
    let filters = [BTreeMap::new(), BTreeMap::new()];
    let tombstones = BTreeMap::new();
    let resolve = |metas: &[&DocMetaBlock], vis: &VisibilitySet, query: &SearchQuery| {
        AuthorizedCorpus::resolve(metas, &filters, &tombstones, vis, query)
    };

    let mut exact = VisibilitySet::empty();
    exact.bind_projection(key.clone(), (1, 5), 2, &stored_for(5), &values, &restricted);
    let exact_corpus = resolve(&[&seg0, &seg1], &exact, &trigram_query);
    let selected = exact_corpus.by_location.get(&(1, 5)).expect("exact bound");
    assert_eq!(
        (
            selected.version,
            selected.doc_len,
            exact_corpus.by_location.len()
        ),
        (2, 0, 1)
    );
    assert!(resolve(&[&seg0, &seg1], &exact, &bm25_query).is_empty());

    for (location, version, metas) in [
        ((1, 5), 3, [&seg0, &seg1]),
        ((0, 5), 2, [&seg0, &seg1]),
        ((1, 6), 2, [&seg0, &seg1]),
        ((0, 2), 1, [&seg0, &seg1]),
        ((1, 2), 1, [&seg1, &seg0]),
    ] {
        let mut mismatched = VisibilitySet::empty();
        mismatched.bind_projection(
            key.clone(),
            location,
            version,
            &stored_for(location.1),
            &values,
            &BTreeSet::new(),
        );
        assert!(mismatched.permits_doc("Report", "doc-1"));
        assert!(resolve(&metas, &mismatched, &bm25_query).is_empty());
    }

    let raw = VisibilitySet::from_pairs([key]);
    assert!(resolve(&[&seg0, &seg1], &raw, &bm25_query).is_empty());
    assert!(resolve(&[&seg0], &raw, &bm25_query).is_empty());
    let mut unbound = exact;
    unbound.allow_doc("Report", "doc-1");
    assert!(resolve(&[&seg0, &seg1], &unbound, &trigram_query).is_empty());
    assert!(resolve(&[&seg0, &seg1], &unbound, &bm25_query).is_empty());
}

#[test]
fn hidden_document_non_interference_across_all_modes() {
    run_async(async {
        let auth_docs = authorized_fixture_docs();
        let mut mixed_docs = auth_docs.clone();
        mixed_docs.extend(hidden_adversarial_docs(5, 50));

        let config = SegmentBuildConfig {
            posting_block_size: 4,
            ..SegmentBuildConfig::default()
        };
        let (_mem_a, store_a, loaded_a) = publish_single_segment_store(&auth_docs, config).await;
        let (_mem_b, store_b, loaded_b) = publish_single_segment_store(&mixed_docs, config).await;

        let mut visibility = bind_segment_docs(0, &auth_docs);
        let inv01_restricted = BTreeSet::from(["secret_note".to_owned(), "status".to_owned()]);
        bind_doc(&mut visibility, 0, &auth_docs[0], &inv01_restricted);

        for (label, query) in non_interference_queries() {
            let res_a = store_a
                .query_hybrid(loaded_a.manifest(), &visibility, &query)
                .await
                .expect("query index A");
            let res_b = store_b
                .query_hybrid(loaded_b.manifest(), &visibility, &query)
                .await
                .expect("query index B");
            assert_responses_bit_identical(&res_a, &res_b, label);
            for hit in &res_b.hits {
                assert!(
                    !hit.object_id.starts_with("hidden-"),
                    "{label}: hidden doc leaked: {}",
                    hit.object_id
                );
                if hit.object_id == "inv-01"
                    && let Some(snippet) = hit.snippet.as_deref()
                {
                    assert!(
                        !snippet.contains("restricted audit key"),
                        "{label}: denied field leaked into snippet"
                    );
                }
            }
        }
    });
}

#[test]
fn search_totals_count_only_disclosed_documents() {
    run_async(async {
        let auth_docs = authorized_fixture_docs();
        let mut docs = auth_docs.clone();
        docs.extend(hidden_adversarial_docs(5, 20));
        let (_mem, store, loaded) =
            publish_single_segment_store(&docs, SegmentBuildConfig::default()).await;
        let query = SearchQuery {
            mode: SearchMode::Bm25Wand,
            text: Some("quantum".to_owned()),
            vector: None,
            substring: None,
            filters: vec![],
            top_k: 1,
            include_snippets: false,
        };
        let found = store
            .query_hybrid(loaded.manifest(), &bind_segment_docs(0, &auth_docs), &query)
            .await
            .expect("governed query");
        assert_eq!(
            (found.hits.len(), found.total_hits),
            (1, 3),
            "the total counted an undisclosed document"
        );
    });
}

#[test]
fn search_never_matches_a_withheld_field() {
    run_async(async {
        let docs = authorized_fixture_docs();
        let (_mem, store, loaded) =
            publish_single_segment_store(&docs, SegmentBuildConfig::default()).await;
        let query = SearchQuery {
            mode: SearchMode::Trigram,
            text: None,
            vector: None,
            substring: Some("audit key".to_owned()),
            filters: vec![],
            top_k: 5,
            include_snippets: true,
        };
        let open = bind_segment_docs(0, &docs);
        let mut limited = open.clone();
        let withheld = BTreeSet::from(["secret_note".to_owned()]);
        bind_doc(&mut limited, 0, &docs[0], &withheld);
        for (visibility, expected) in [(&open, 1), (&limited, 0)] {
            let found = store
                .query_hybrid(loaded.manifest(), visibility, &query)
                .await
                .expect("governed query");
            assert_eq!(
                (found.hits.len(), found.total_hits),
                (usize::from(expected == 1), expected),
                "a withheld field decided a match"
            );
        }
    });
}

#[test]
fn search_scopes_do_not_share_cached_blocks() {
    run_async(async {
        let shared = TempDir::new().expect("create shared cache tempdir");
        let mem = Arc::new(InMemory::new());
        let docs = authorized_fixture_docs();
        let query = SearchQuery {
            mode: SearchMode::Bm25Exhaustive,
            text: Some("ledger".to_owned()),
            vector: None,
            substring: None,
            filters: vec![],
            top_k: 5,
            include_snippets: false,
        };
        for (scope, owned) in [
            ("org-a/search", &docs[..3]),
            ("org-b/search", &docs[4..]),
            ("org-c/search", &docs[..3]),
        ] {
            let store = new_store(&mem, scope, Some(shared.path().to_path_buf()));
            let encoded = SegmentBuilder::build(
                "seg-01",
                AnalyzerPin::default(),
                Some(default_embedding_pin()),
                owned,
            )
            .expect("build segment");
            let entry = store
                .publish_segment(&encoded)
                .await
                .expect("publish segment");
            let manifest = base_manifest(Some(default_embedding_pin()), vec![entry], 50);
            let loaded = store
                .advance_manifest(None, &manifest)
                .await
                .expect("publish manifest");
            let found = store
                .query_hybrid(loaded.manifest(), &bind_segment_docs(0, owned), &query)
                .await
                .map(|response| response.hits.len())
                .map_err(|error| error.to_string());
            let expected = owned
                .iter()
                .filter(|doc| doc.text_fields["title"].contains("ledger"))
                .count();
            assert_eq!(
                found,
                Ok(expected),
                "{scope} was served cached blocks of another scope"
            );
            assert_eq!(
                store.stats().cache_hits,
                0,
                "{scope} reused a block from another scope"
            );
        }
    });
}

fn build_wand_parity_docs() -> (Vec<SearchDocument>, VisibilitySet, SegmentBuildConfig) {
    let mut docs = Vec::new();
    let mut visibility = VisibilitySet::empty();
    for doc_id in 0..40_u32 {
        let text = if doc_id < 4 {
            "apollo apollo apollo apollo apollo rocket rocket".to_owned()
        } else {
            let filler = "noise ".repeat(40);
            format!("apollo {filler} mission")
        };
        let id = format!("doc-{doc_id:02}");
        let doc = make_doc(DocSpec {
            doc_id,
            object_type: "Report",
            object_id: &id,
            version: 1,
            commit_seq: u64::from(doc_id),
            title: &text,
            secret_note: "",
            status: "published",
            embedding: vec![1.0, 0.0, 0.0, 0.0],
        });
        bind_doc(&mut visibility, 0, &doc, &BTreeSet::new());
        docs.push(doc);
    }
    let config = SegmentBuildConfig {
        posting_block_size: 4,
        ..SegmentBuildConfig::default()
    };
    (docs, visibility, config)
}

#[test]
fn block_max_wand_matches_exhaustive_oracle_and_skips_blocks() {
    let (docs, visibility, config) = build_wand_parity_docs();
    let encoded = SegmentBuilder::build_with_config(
        "seg-wand",
        AnalyzerPin::default(),
        Some(default_embedding_pin()),
        &docs,
        config,
    )
    .expect("build wand parity segment");

    let (meta_idx, _entry) = encoded
        .toc
        .find_block(BlockKind::DocMeta, doc_meta_label())
        .expect("doc_meta");
    let doc_meta: DocMetaBlock = encoded
        .decode_block_json(meta_idx)
        .expect("decode doc_meta");
    let corpus = AuthorizedCorpus::resolve(
        &[&doc_meta],
        &[BTreeMap::new()],
        &BTreeMap::new(),
        &visibility,
        &SearchQuery {
            mode: SearchMode::Bm25Wand,
            text: Some("apollo rocket".to_owned()),
            vector: None,
            substring: None,
            filters: Vec::new(),
            top_k: 5,
            include_snippets: false,
        },
    );

    let query_terms = canonical_query_terms("apollo rocket");
    let mut dir_terms: BTreeMap<String, Vec<PostingBlockSummary>> = BTreeMap::new();
    for (term, _tf) in &query_terms {
        let bucket = term_bucket(term, encoded.toc.term_buckets);
        if let Some((idx, _entry)) = encoded
            .toc
            .find_block(BlockKind::PostingDir, &posting_dir_label(bucket))
        {
            let dir: PostingDirBlock = encoded.decode_block_json(idx).expect("decode dir");
            if let Some(list) = dir.terms.get(term) {
                dir_terms.insert(term.clone(), list.clone());
            }
        }
    }
    let summary_storage: Vec<Vec<(usize, PostingBlockSummary)>> = query_terms
        .iter()
        .map(|(term, _tf)| {
            dir_terms
                .get(term)
                .map_or_default(|list| list.iter().map(|s| (0_usize, s.clone())).collect())
        })
        .collect();
    let summary_refs: Vec<Vec<(usize, &PostingBlockSummary)>> = summary_storage
        .iter()
        .map(|list| list.iter().map(|(seg, sum)| (*seg, sum)).collect())
        .collect();

    let loader = |block_ref: PostingBlockRef| -> Result<PostingBlock, SearchError> {
        encoded.decode_block_json(block_ref.block_idx)
    };
    let exhaustive = score_bm25_exhaustive(&corpus, &query_terms, &summary_refs, 3, loader)
        .expect("exhaustive bm25");
    let wand = score_bm25_block_max_wand(&corpus, &query_terms, &summary_refs, 3, loader)
        .expect("wand bm25");

    assert_eq!(exhaustive.total_hits, wand.total_hits, "total_hits parity");
    assert_eq!(exhaustive.hits.len(), wand.hits.len(), "top_k len parity");
    assert!(
        wand.blocks_skipped_wand > 0,
        "expected WAND to skip low-upper-bound posting blocks"
    );
    for (a, b) in exhaustive.hits.iter().zip(wand.hits.iter()) {
        assert_eq!(a.object_type, b.object_type, "type parity");
        assert_eq!(a.object_id, b.object_id, "id parity");
        assert_eq!(a.version, b.version, "version parity");
        assert_eq!(a.score.to_bits(), b.score.to_bits(), "score bit parity");
    }
}

#[test]
fn disaggregated_store_wand_skips_remote_posting_blocks() {
    run_async(async {
        let (docs, visibility, config) = build_wand_parity_docs();
        let (_mem, store, loaded) = publish_single_segment_store(&docs, config).await;

        let wand_query = SearchQuery {
            mode: SearchMode::Bm25Wand,
            text: Some("apollo rocket".to_owned()),
            vector: None,
            substring: None,
            filters: vec![],
            top_k: 3,
            include_snippets: false,
        };
        let exhaustive_query = SearchQuery {
            mode: SearchMode::Bm25Exhaustive,
            ..wand_query.clone()
        };

        let prior_skips = store.stats().blocks_skipped_wand;
        let wand_res = store
            .query_hybrid(loaded.manifest(), &visibility, &wand_query)
            .await
            .expect("store wand query");
        let exh_res = store
            .query_hybrid(loaded.manifest(), &visibility, &exhaustive_query)
            .await
            .expect("store exhaustive query");

        assert!(store.stats().blocks_skipped_wand > prior_skips);
        assert!(
            serde_json::to_value(&wand_res)
                .expect("search response")
                .get("blocks_skipped_wand")
                .is_none()
        );
        assert!(
            store.stats().blocks_skipped_wand > 0,
            "store stats must record skipped WAND blocks"
        );
        assert_responses_bit_identical(&wand_res, &exh_res, "store_wand_vs_exhaustive");
    });
}

fn two_segment_docs() -> (Vec<SearchDocument>, Vec<SearchDocument>) {
    let seg1_docs = vec![
        make_doc(DocSpec {
            doc_id: 0,
            object_type: "Doc",
            object_id: "d1",
            version: 1,
            commit_seq: 1,
            title: "nebula starlight",
            secret_note: "",
            status: "live",
            embedding: vec![1.0, 0.0, 0.0, 0.0],
        }),
        make_doc(DocSpec {
            doc_id: 1,
            object_type: "Doc",
            object_id: "d2",
            version: 1,
            commit_seq: 2,
            title: "nebula deleted",
            secret_note: "",
            status: "live",
            embedding: vec![0.9, 0.1, 0.0, 0.0],
        }),
    ];
    let seg2_docs = vec![
        make_doc(DocSpec {
            doc_id: 0,
            object_type: "Doc",
            object_id: "d1",
            version: 2,
            commit_seq: 5,
            title: "nebula pulsar updated",
            secret_note: "",
            status: "live",
            embedding: vec![0.0, 1.0, 0.0, 0.0],
        }),
        make_doc(DocSpec {
            doc_id: 1,
            object_type: "Doc",
            object_id: "d3",
            version: 1,
            commit_seq: 6,
            title: "nebula galaxy",
            secret_note: "",
            status: "live",
            embedding: vec![0.5, 0.5, 0.0, 0.0],
        }),
    ];
    (seg1_docs, seg2_docs)
}

async fn publish_two_segment_fixture(
    store: &DisaggregatedSearchStore,
) -> (LoadedManifest, VisibilitySet) {
    let (seg1_docs, seg2_docs) = two_segment_docs();
    let enc1 = SegmentBuilder::build(
        "seg-1",
        AnalyzerPin::default(),
        Some(default_embedding_pin()),
        &seg1_docs,
    )
    .expect("build seg-1");
    let enc2 = SegmentBuilder::build(
        "seg-2",
        AnalyzerPin::default(),
        Some(default_embedding_pin()),
        &seg2_docs,
    )
    .expect("build seg-2");
    let e1 = store.publish_segment(&enc1).await.expect("publish seg-1");
    let e2 = store.publish_segment(&enc2).await.expect("publish seg-2");

    let mut manifest = base_manifest(Some(default_embedding_pin()), vec![e1, e2], 6);
    manifest.record_tombstone("Doc", "d2", 1);
    let loaded = store
        .advance_manifest(None, &manifest)
        .await
        .expect("publish manifest");
    let mut visibility = VisibilitySet::empty();
    let empty = BTreeSet::new();
    bind_doc(&mut visibility, 0, &seg1_docs[1], &empty);
    bind_doc(&mut visibility, 1, &seg2_docs[0], &empty);
    bind_doc(&mut visibility, 1, &seg2_docs[1], &empty);
    (loaded, visibility)
}

#[test]
fn cold_restart_with_wiped_cache_preserves_governed_hits_and_tombstones() {
    run_async(async {
        let temp_a = TempDir::new().expect("create cache tempdir A");
        let temp_b = TempDir::new().expect("create cache tempdir B");
        let mem = Arc::new(InMemory::new());

        let store_a = new_store(&mem, "restart-test", Some(temp_a.path().to_path_buf()));
        let (loaded, visibility) = publish_two_segment_fixture(&store_a).await;
        let query = SearchQuery {
            mode: SearchMode::Bm25Wand,
            text: Some("nebula".to_owned()),
            vector: None,
            substring: None,
            filters: vec![],
            top_k: 5,
            include_snippets: true,
        };

        let warm_res = store_a
            .query_hybrid(loaded.manifest(), &visibility, &query)
            .await
            .expect("initial query");
        assert_eq!(
            warm_res.total_hits, 2,
            "tombstoned d2 excluded, d1 deduplicated"
        );
        assert!(
            warm_res.hits.iter().all(|h| h.object_id != "d2"),
            "tombstoned doc must be absent"
        );
        let d1_hit = warm_res
            .hits
            .iter()
            .find(|h| h.object_id == "d1")
            .expect("d1 present");
        assert_eq!(d1_hit.version, 2, "latest version of d1 must win");

        store_a.cache().wipe().expect("wipe disposable cache");
        assert_eq!(store_a.cache().cached_bytes(), 0, "cache wiped cleanly");

        let store_b = new_store(&mem, "restart-test", Some(temp_b.path().to_path_buf()));
        let reloaded = store_b
            .load_manifest()
            .await
            .expect("load manifest")
            .expect("manifest exists");
        let cold_res = store_b
            .query_hybrid(reloaded.manifest(), &visibility, &query)
            .await
            .expect("cold restart query");
        assert_responses_bit_identical(&warm_res, &cold_res, "cold_restart");
    });
}

#[test]
fn revocation_on_warm_cache_drops_doc_and_recomputes_corpus_scores() {
    run_async(async {
        let docs = authorized_fixture_docs();
        let (_mem, store, loaded) =
            publish_single_segment_store(&docs, SegmentBuildConfig::default()).await;

        let mut visibility = bind_segment_docs(0, &docs);
        let query = SearchQuery {
            mode: SearchMode::Bm25Wand,
            text: Some("quantum alpha".to_owned()),
            vector: None,
            substring: None,
            filters: vec![],
            top_k: 5,
            include_snippets: true,
        };

        let before = store
            .query_hybrid(loaded.manifest(), &visibility, &query)
            .await
            .expect("warm cache query");
        assert!(
            before.hits.iter().any(|h| h.object_id == "inv-01"),
            "inv-01 initially visible"
        );

        visibility.revoke_doc("Invoice", "inv-01");
        let after = store
            .query_hybrid(loaded.manifest(), &visibility, &query)
            .await
            .expect("post-revocation query");
        assert!(
            store.stats().cache_hits > 0,
            "re-query should hit warm block cache"
        );
        assert!(
            after.hits.iter().all(|h| h.object_id != "inv-01"),
            "revoked inv-01 must be immediately absent on warm cache"
        );

        let without_inv01: Vec<SearchDocument> = docs
            .into_iter()
            .filter(|doc| doc.object_id != "inv-01")
            .collect();
        let (_mem_clean, clean_store, clean_loaded) =
            publish_single_segment_store(&without_inv01, SegmentBuildConfig::default()).await;
        let oracle = clean_store
            .query_hybrid(clean_loaded.manifest(), &visibility, &query)
            .await
            .expect("oracle query without inv-01");
        assert_responses_bit_identical(&after, &oracle, "post_revocation_oracle");
    });
}

#[hegel::test(cases(24))]
fn compaction_keeps_tombstones_and_cas_conflict_fails_closed(tc: TestCase) {
    run_async(async {
        let mem = Arc::new(InMemory::new());
        let store = new_store(&mem, "compact-test", None);
        let (gen1, visibility) = publish_two_segment_fixture(&store).await;

        let query = SearchQuery {
            mode: [
                SearchMode::HybridRrf,
                SearchMode::Bm25Wand,
                SearchMode::Vector,
                SearchMode::Trigram,
            ][draw(&tc, 0..4_usize)],
            text: Some("nebula pulsar".to_owned()),
            vector: Some(vec![0.0, 1.0, 0.0, 0.0]),
            substring: Some("nebula".to_owned()),
            filters: vec![],
            top_k: draw(&tc, 1..6_u32),
            include_snippets: draw(&tc, 0..2_u8) == 0,
        };
        let pre = store
            .query_hybrid(gen1.manifest(), &visibility, &query)
            .await
            .expect("pre-compaction query");

        let gen2 = store
            .compact_segments(&gen1, "seg-compacted")
            .await
            .expect("compact segments");
        assert_eq!(gen2.manifest().generation, 2, "generation advanced");
        assert_eq!(gen2.manifest().segments.len(), 1, "merged into 1 segment");
        assert_eq!(
            gen2.manifest().segments[0].doc_count,
            2,
            "tombstoned d2 and superseded d1 v1 dropped"
        );
        assert_eq!(
            gen2.manifest().tombstones,
            gen1.manifest().tombstones,
            "compaction keeps every deletion"
        );

        let stale_post = store
            .query_hybrid(gen2.manifest(), &visibility, &query)
            .await
            .expect("stale gen1 visibility query");
        assert_eq!(
            stale_post.total_hits, 0,
            "stale gen1 segment bindings must fail closed after compaction"
        );

        let (_, seg2_docs) = two_segment_docs();
        let compacted_visibility = bind_segment_docs(0, &seg2_docs);
        let post = store
            .query_hybrid(gen2.manifest(), &compacted_visibility, &query)
            .await
            .expect("post-compaction query");
        assert_responses_bit_identical(&pre, &post, "compaction_parity");

        let stale_next = gen1.manifest().next_generation(7).expect("stale next gen");
        let conflict = store.advance_manifest(Some(&gen1), &stale_next).await;
        assert!(
            matches!(
                conflict,
                Err(SearchError::ManifestConflict { generation: 2, .. })
            ),
            "stale CAS advance must fail with ManifestConflict, got {conflict:?}"
        );

        let unmarked = Shelf::open().await;
        let mut deleting = unmarked.loaded.manifest().clone();
        deleting.record_tombstone("Doc", "d1", 1);
        let other = new_store(&Arc::new(InMemory::new()), "deletions", None);
        other
            .advance_manifest(None, &deleting)
            .await
            .expect("store with a deletion");
        let foreign = unmarked.loaded.manifest().next_generation(9).expect("next");
        let crossed = other
            .advance_manifest(Some(&unmarked.loaded), &foreign)
            .await;
        assert!(
            matches!(crossed, Err(SearchError::ManifestConflict { .. })),
            "a manifest loaded from another store is refused, got {crossed:?}"
        );

        let mut without_field: serde_json::Value =
            serde_json::to_value(gen2.manifest()).expect("manifest json");
        without_field
            .as_object_mut()
            .expect("manifest object")
            .remove("tombstones");
        let bytes = without_field.to_string().into_bytes();
        assert!(
            matches!(
                SearchManifest::from_bytes(&bytes),
                Err(SearchError::Codec(_))
            ),
            "a manifest without its deletions is refused"
        );
    });
}

#[test]
fn corrupt_posting_block_fails_closed_with_digest_mismatch() {
    run_async(async {
        let docs = authorized_fixture_docs();
        let (mem, _writer, loaded) =
            publish_single_segment_store(&docs, SegmentBuildConfig::default()).await;

        let seg_entry = &loaded.manifest().segments[0];
        let path = ObjectPath::from(seg_entry.object_path.as_str());
        let mut raw = mem
            .get(&path)
            .await
            .expect("read segment")
            .bytes()
            .await
            .expect("segment bytes")
            .to_vec();

        let decoded = EncodedSegment::decode_from_bytes(raw.clone()).expect("decode segment");
        let (_idx, posting_entry) = decoded
            .toc
            .find_block(BlockKind::Posting, &posting_label("quantum", 0))
            .expect("quantum posting block");
        let corrupt_offset = usize::try_from(posting_entry.offset).expect("offset fits usize");
        raw[corrupt_offset] ^= 0x01;
        mem.put(&path, raw.into())
            .await
            .expect("overwrite with corrupted block");

        let reader = new_store(&mem, "org-test/search", None);
        let visibility = bind_segment_docs(0, &docs);
        let query = SearchQuery {
            mode: SearchMode::Bm25Wand,
            text: Some("quantum".to_owned()),
            vector: None,
            substring: None,
            filters: vec![],
            top_k: 5,
            include_snippets: false,
        };
        let err = reader
            .query_hybrid(loaded.manifest(), &visibility, &query)
            .await
            .expect_err("corrupted posting block must fail closed");
        assert!(
            matches!(err, SearchError::DigestMismatch { .. }),
            "expected DigestMismatch, got {err:?}"
        );
        assert!(
            reader.stats().corrupt_rejections >= 1,
            "corrupt_rejections counter must increment"
        );
    });
}

#[test]
fn vector_dimension_mismatch_fails_closed() {
    run_async(async {
        let docs = authorized_fixture_docs();
        let (_mem, store, loaded) =
            publish_single_segment_store(&docs, SegmentBuildConfig::default()).await;
        let visibility = bind_segment_docs(0, &docs[..1]);
        let bad_query = SearchQuery {
            mode: SearchMode::Vector,
            text: None,
            vector: Some(vec![1.0, 0.0, 0.0]),
            substring: None,
            filters: vec![],
            top_k: 3,
            include_snippets: false,
        };
        let err = store
            .query_hybrid(loaded.manifest(), &visibility, &bad_query)
            .await
            .expect_err("dimension mismatch must fail closed");
        assert_eq!(
            err,
            SearchError::DimensionMismatch {
                expected: 4,
                actual: 3,
            },
            "expected DimensionMismatch"
        );
    });
}

#[test]
fn deterministic_rrf_tie_breaking_orders_by_type_and_id() {
    let list_a = vec![SearchHit {
        object_type: "Order".to_owned(),
        object_id: "b".to_owned(),
        version: 1,
        score: 10.0,
        snippet: None,
    }];
    let list_b = vec![SearchHit {
        object_type: "Order".to_owned(),
        object_id: "a".to_owned(),
        version: 1,
        score: 10.0,
        snippet: None,
    }];
    let fused = rrf_fuse(&[&list_a, &list_b], 2);
    assert_eq!(fused.len(), 2, "two hits expected");
    assert_eq!(
        fused[0].object_id, "a",
        "lexicographically smaller id first"
    );
    assert_eq!(
        fused[1].object_id, "b",
        "lexicographically larger id second"
    );
    assert_eq!(
        fused[0].score.to_bits(),
        fused[1].score.to_bits(),
        "equal RRF scores"
    );
}

#[test]
fn path_traversal_cross_prefix_and_frontier_regression_are_rejected() {
    let docs = vec![make_doc(DocSpec {
        doc_id: 0,
        object_type: "Invoice",
        object_id: "inv-01",
        version: 1,
        commit_seq: 1,
        title: "alpha",
        secret_note: "",
        status: "open",
        embedding: vec![1.0, 0.0, 0.0, 0.0],
    })];
    let bad_seg = SegmentBuilder::build("../escape", AnalyzerPin::default(), None, &docs);
    assert!(
        matches!(bad_seg, Err(SearchError::InvalidSegment(_))),
        "segment_id with path traversal must fail"
    );

    run_async(async {
        let (_mem, store, loaded) =
            publish_single_segment_store(&docs, SegmentBuildConfig::default()).await;

        let mut traversal_manifest = loaded.manifest().clone();
        traversal_manifest.segments[0].object_path = "search/org-1/../other/seg.nsg2".to_owned();
        assert!(
            matches!(
                traversal_manifest.validate(),
                Err(SearchError::InvalidManifest(_))
            ),
            "path traversal in manifest segment object_path must fail"
        );

        let mut reserved_manifest = loaded.manifest().clone();
        reserved_manifest.segments[0].object_path = "search/org-1/manifest.json".to_owned();
        assert!(
            matches!(
                reserved_manifest.validate(),
                Err(SearchError::InvalidManifest(_))
            ),
            "reserved manifest.json segment path must fail"
        );

        let mut cross_prefix_manifest = loaded.manifest().clone();
        cross_prefix_manifest.segments[0].object_path =
            "other-tenant/segments/seg-01.nsg2".to_owned();
        let visibility = bind_segment_docs(0, &docs);
        let query = SearchQuery {
            mode: SearchMode::Bm25Wand,
            text: Some("alpha".to_owned()),
            vector: None,
            substring: None,
            filters: vec![],
            top_k: 5,
            include_snippets: false,
        };
        let err = store
            .query_hybrid(&cross_prefix_manifest, &visibility, &query)
            .await
            .expect_err("cross-prefix object path must fail closed");
        assert!(
            matches!(err, SearchError::InvalidManifest(_)),
            "expected InvalidManifest for cross-prefix escape, got {err:?}"
        );

        let mut base = loaded.manifest().clone();
        base.frontier_commit_seq = 5;
        let regressed = base.next_generation(4).expect("build regressed candidate");
        assert!(
            matches!(
                base.validate_advance(&regressed),
                Err(SearchError::InvalidManifest(_))
            ),
            "regressing frontier_commit_seq must fail closed"
        );

        base.record_tombstone("Doc", "a", 0);
        base.record_tombstone("Doc", "b", 4);
        let successor = base.next_generation(5).expect("successor");
        for (key, version, accepted) in [
            ("a", None, false),
            ("b", None, false),
            ("b", Some(3), false),
            ("b", Some(4), true),
            ("b", Some(5), true),
            ("c", Some(1), true),
        ] {
            let mut next = successor.clone();
            let key = ("Doc".to_owned(), key.to_owned());
            match version {
                Some(version) => next.tombstones.insert(key.clone(), version),
                None => next.tombstones.remove(&key),
            };
            let outcome = base.validate_advance(&next);
            assert_eq!(outcome.is_ok(), accepted, "{key:?} at {version:?}");
            assert!(
                accepted || matches!(outcome, Err(SearchError::InvalidManifest(_))),
                "{outcome:?}"
            );
            next.rebuilds = base.rebuilds.saturating_add(1);
            let kept = base.validate_advance(&next);
            assert!(
                matches!(kept, Err(SearchError::InvalidManifest(_))),
                "a rebuild that keeps a segment is refused, got {kept:?}"
            );
            next.segments.clear();
            assert_eq!(base.validate_advance(&next), Ok(()), "{key:?} rebuilt");
            let counted_out = SearchManifest {
                rebuilds: u64::MAX,
                ..base.clone()
            };
            let mut next = counted_out.next_generation(5).expect("successor");
            next.tombstones.clear();
            assert!(
                counted_out.validate_advance(&next).is_err(),
                "a counter at its end is no rebuild"
            );
        }

        let mut repeated = serde_json::to_value(&base).expect("manifest json");
        repeated["tombstones"] = serde_json::json!([
            {"object_type": "Doc", "object_id": "b", "version": 4},
            {"object_type": "Doc", "object_id": "b", "version": 2},
        ]);
        let bytes = repeated.to_string().into_bytes();
        let parsed = SearchManifest::from_bytes(&bytes).expect("repeated deletions");
        assert!(
            parsed.is_tombstoned("Doc", "b", 4),
            "the greatest deletion wins in any order"
        );
    });
}

#[test]
fn corrupt_disk_cache_is_rejected_without_promoting_to_memory() {
    let temp = TempDir::new().expect("create cache tempdir");
    let cache = DisposableSearchCache::new(ONE_MIB, Some(temp.path().to_path_buf()));
    let good = b"verified-block-payload";
    let expected = super::segment::sha256_hex(good);
    cache.put("seg/block-0", good);
    assert_eq!(cache.entry_count(), 1, "seeded in-memory entry");

    let mut blk_files: Vec<std::path::PathBuf> = std::fs::read_dir(temp.path())
        .expect("read cache dir")
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.extension().and_then(|ext| ext.to_str()) == Some("blk"))
        .collect();
    assert_eq!(blk_files.len(), 1, "expected one spilled block file");
    let blk_path = blk_files.pop().expect("block path");
    std::fs::write(&blk_path, b"tampered-disk-bytes").expect("tamper disk file");

    let cold_cache = DisposableSearchCache::new(ONE_MIB, Some(temp.path().to_path_buf()));
    let res = cold_cache.get_verified("seg/block-0", &expected);
    assert!(res.is_err(), "tampered disk file must fail verification");
    assert_eq!(
        cold_cache.entry_count(),
        0,
        "corrupt disk bytes must never be promoted into memory"
    );
    assert_eq!(
        cold_cache.cached_bytes(),
        0,
        "cached_bytes must remain zero after rejecting corrupt disk file"
    );
    assert!(
        !blk_path.exists(),
        "corrupt disk cache file should be evicted from disk"
    );
}

#[test]
fn can_prune_matches_ieee_float_comparison_across_special_values() {
    let values = [
        f64::NEG_INFINITY,
        f64::MIN,
        -10.5_f64,
        -1.0_f64,
        -f64::MIN_POSITIVE,
        f64::from_bits(0x8000_0000_0000_0001_u64),
        -0.0_f64,
        0.0_f64,
        f64::from_bits(1_u64),
        f64::MIN_POSITIVE,
        1.0_f64,
        10.5_f64,
        f64::MAX,
        f64::INFINITY,
        f64::NAN,
        -f64::NAN,
        f64::from_bits(0x7ff0_0000_0000_0001_u64),
        f64::from_bits(0xfff0_0000_0000_0001_u64),
    ];
    for top_k in 0_usize..=2_usize {
        for kept in 0_usize..=2_usize {
            for upper_bound in values {
                let old_none = top_k == 0;
                let new_none =
                    super::visibility_core::scan_complete(top_k, kept, upper_bound.to_bits(), None);
                assert_eq!(new_none, old_none);
                for lowest in values {
                    let old = if top_k == 0 {
                        true
                    } else if kept < top_k {
                        false
                    } else {
                        upper_bound < lowest
                    };
                    let new = super::visibility_core::scan_complete(
                        top_k,
                        kept,
                        upper_bound.to_bits(),
                        Some(lowest.to_bits()),
                    );
                    assert_eq!(
                        new,
                        old,
                        "mismatch for top_k={top_k}, kept={kept}, bound={upper_bound:?} ({:#x}), lowest={lowest:?} ({:#x})",
                        upper_bound.to_bits(),
                        lowest.to_bits()
                    );
                }
            }
        }
    }
}

struct Shelf {
    mem: Arc<InMemory>,
    store: DisaggregatedSearchStore,
    loaded: LoadedManifest,
    segments: usize,
}

type Written = BTreeMap<(String, u64, u64), SearchDocument>;

impl Shelf {
    async fn open() -> Self {
        let mem = Arc::new(InMemory::new());
        let store = new_store(&mem, "deletions", None);
        let loaded = store
            .advance_manifest(
                None,
                &base_manifest(Some(default_embedding_pin()), vec![], 9),
            )
            .await
            .expect("first manifest");
        Self {
            mem,
            store,
            loaded,
            segments: 0,
        }
    }

    fn segment_id(&mut self) -> String {
        self.segments = self.segments.saturating_add(1);
        format!("seg-{}", self.segments)
    }

    async fn advance(&mut self, change: impl FnOnce(&mut SearchManifest)) {
        let mut next = self.loaded.manifest().next_generation(9).expect("next");
        change(&mut next);
        self.loaded = self
            .store
            .advance_manifest(Some(&self.loaded), &next)
            .await
            .expect("advance");
    }

    async fn write(&mut self, doc: &SearchDocument) {
        let encoded = SegmentBuilder::build(
            self.segment_id(),
            AnalyzerPin::default(),
            Some(default_embedding_pin()),
            std::slice::from_ref(doc),
        )
        .expect("segment");
        let entry = self
            .store
            .publish_segment(&encoded)
            .await
            .expect("publish segment");
        self.advance(|next| next.segments.push(entry)).await;
    }

    async fn compact(&mut self) {
        let before = self.loaded.manifest().tombstones.clone();
        let id = self.segment_id();
        self.loaded = self
            .store
            .compact_segments(&self.loaded, &id)
            .await
            .expect("compact");
        assert_eq!(before, self.loaded.manifest().tombstones);
        self.store = new_store(&self.mem, "deletions", None);
        self.loaded = self
            .store
            .load_manifest()
            .await
            .expect("reload")
            .expect("manifest");
        assert_eq!(before, self.loaded.manifest().tombstones);
    }

    async fn answer(&self, written: &Written) -> SearchResponse {
        let mut greatest = BTreeMap::new();
        for (segment, entry) in self.loaded.manifest().segments.iter().enumerate() {
            let bytes = self
                .mem
                .get(&ObjectPath::from(entry.object_path.as_str()))
                .await
                .expect("segment")
                .bytes()
                .await
                .expect("segment bytes");
            let decoded = EncodedSegment::decode_from_bytes(bytes.to_vec()).expect("decode");
            let (block, _entry) = decoded
                .toc
                .find_block(BlockKind::DocMeta, doc_meta_label())
                .expect("document block");
            let metas: DocMetaBlock = decoded.decode_block_json(block).expect("documents");
            for meta in metas.docs {
                let rank = (meta.version, meta.commit_seq, segment, meta.doc_id);
                let held = greatest.entry(meta.object_id).or_insert(rank);
                *held = rank.max(*held);
            }
        }
        let mut visibility = VisibilitySet::empty();
        for (id, (version, commit_seq, segment, doc_id)) in greatest {
            let mut doc = written[&(id, version, commit_seq)].clone();
            doc.doc_id = doc_id;
            bind_doc(&mut visibility, segment, &doc, &BTreeSet::new());
        }
        let query = SearchQuery {
            mode: SearchMode::HybridRrf,
            text: Some("nebula".to_owned()),
            vector: Some(vec![1.0, 0.0, 0.0, 0.0]),
            substring: Some("nebula".to_owned()),
            filters: vec![],
            top_k: 9,
            include_snippets: true,
        };
        self.store
            .query_hybrid(self.loaded.manifest(), &visibility, &query)
            .await
            .expect("search")
    }
}

#[hegel::test(cases(96))]
fn deletions_outlive_compaction_in_any_order(tc: TestCase) {
    run_async(async {
        let (mut compacted, mut whole) = (Shelf::open().await, Shelf::open().await);
        let mut written = Written::new();
        let mut latest: BTreeMap<String, (u64, u64)> = BTreeMap::new();
        let mut deleted: BTreeMap<String, u64> = BTreeMap::new();
        for _ in 0..draw(&tc, 1..12_usize) {
            let id = format!("d{}", draw(&tc, 0..2_u8));
            let version = draw(&tc, 0..4_u64);
            match draw(&tc, 0..5_u8) {
                0 | 1 => {
                    let commit_seq = draw(&tc, 1..4_u64);
                    let doc = make_doc(DocSpec {
                        doc_id: 0,
                        object_type: "Doc",
                        object_id: &id,
                        version,
                        commit_seq,
                        title: &format!("nebula v{version} c{commit_seq}"),
                        secret_note: "",
                        status: "live",
                        embedding: vec![1.0, 0.0, 0.0, 0.0],
                    });
                    compacted.write(&doc).await;
                    whole.write(&doc).await;
                    written.insert((id.clone(), version, commit_seq), doc);
                    let held = latest.entry(id).or_insert((version, commit_seq));
                    *held = (version, commit_seq).max(*held);
                }
                2 => {
                    for shelf in [&mut compacted, &mut whole] {
                        shelf
                            .advance(|next| next.record_tombstone("Doc", &id, version))
                            .await;
                    }
                    let held = deleted.entry(id).or_insert(version);
                    *held = version.max(*held);
                }
                _ => compacted.compact().await,
            }
            let answer = compacted.answer(&written).await;
            assert_responses_bit_identical(&answer, &whole.answer(&written).await, "twin");
            let shown: BTreeMap<String, u64> = answer
                .hits
                .iter()
                .map(|hit| (hit.object_id.clone(), hit.version))
                .collect();
            let expected: BTreeMap<String, u64> = latest
                .iter()
                .filter(|(id, (version, _))| deleted.get(*id).is_none_or(|gone| version > gone))
                .map(|(id, (version, _))| (id.clone(), *version))
                .collect();
            assert_eq!(shown, expected, "deleted {deleted:?}");
            for hit in &answer.hits {
                let (version, commit_seq) = latest[&hit.object_id];
                let title = format!("v{version} c{commit_seq}");
                assert!(
                    hit.snippet
                        .as_deref()
                        .is_some_and(|text| text.contains(&title)),
                    "the latest write is shown: {title}"
                );
            }
        }
    });
}
