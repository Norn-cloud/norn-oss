#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "test module helpers and assertions"
)]

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::sync::Arc;

use hegel::generators as gs;
use norn_testkit::finite::check_property;
use object_store::memory::InMemory;
use object_store::path::Path as ObjectPath;
use object_store::{ObjectStore, ObjectStoreExt as _};
use tempfile::TempDir;

use crate::hegel_support::{TestCase, cases, draw};

use super::governed::SearchSnapshot;
use super::legacy_writer::SegmentBuilder;
use super::manifest::{MANIFEST_FORMAT, SearchManifest, SegmentManifestEntry};
use super::scoring::{AuthorizedCorpus, rrf_fuse};
use super::sealed::SealedSegment;
use super::segment::{DocMetaBlock, DocMetaEntry, StoredDocFields};
use super::segment_reader::{Ready, SegmentHost};
use super::store::{DisaggregatedSearchStore, DisposableSearchCache, LoadedManifest};
use super::types::{
    AnalyzerPin, Correction, EmbeddingPin, FilterPredicate, SearchDocument, SearchError, SearchHit,
    SearchMode, SearchQuery, SearchResponse, VectorMetric, VisibilitySet,
};
use super::typos::Speller;

const ONE_MIB: u64 = 1_048_576;

#[derive(Clone, Copy, Debug)]
enum Format {
    Packed,
    Old,
}

const BOTH: [(Format, Format); 2] = [(Format::Old, Format::Packed), (Format::Packed, Format::Old)];

fn seal(format: Format, id: &str, docs: &[SearchDocument]) -> SealedSegment {
    seal_under(AnalyzerPin::default(), format, id, docs)
}

fn seal_under(
    analyzer: AnalyzerPin,
    format: Format,
    id: &str,
    docs: &[SearchDocument],
) -> SealedSegment {
    let pin = default_embedding_pin();
    match format {
        Format::Packed => SealedSegment::build(id, &analyzer, Some(&pin), docs).expect("packed"),
        Format::Old => SegmentBuilder::build(id, analyzer, Some(pin), docs)
            .expect("old format")
            .into(),
    }
}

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
                fix_typos: false,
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
                fix_typos: false,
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
                fix_typos: false,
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
                fix_typos: false,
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
                fix_typos: false,
            },
        ),
    ]
}

async fn publish_single_segment_store(
    docs: &[SearchDocument],
    format: Format,
) -> (Arc<InMemory>, DisaggregatedSearchStore, LoadedManifest) {
    let mem = Arc::new(InMemory::new());
    let search_store = new_store(&mem, "org-test/search", None);
    let encoded = seal(format, "seg-01", docs);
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

#[test]
fn an_index_under_older_word_rules_answers_only_after_compaction() {
    check_property([Format::Packed, Format::Old], |format| {
        run_async(async {
            let older = AnalyzerPin {
                name: "unicode_alnum_lower".to_owned(),
                version: 1,
            };
            let docs = authorized_fixture_docs();
            let store = new_store(&Arc::new(InMemory::new()), "org-test/search", None);
            let sealed = seal_under(older.clone(), format, "seg-01", &docs);
            let entry = store.publish_segment(&sealed).await.unwrap();
            let pin = Some(default_embedding_pin());
            let manifest = SearchManifest {
                analyzer: older,
                ..base_manifest(pin, vec![entry], 50)
            };
            let loaded = store.advance_manifest(None, &manifest).await.unwrap();
            let (_, query) = non_interference_queries().remove(0);
            let visible = bind_segment_docs(0, &docs);
            let refused = store.query_hybrid(&manifest, &visible, &query).await;
            assert!(matches!(refused, Err(SearchError::PinMismatch(_))));
            let compacted = store.compact_segments(&loaded, "seg-02").await.unwrap();
            let manifest = compacted.manifest();
            assert_eq!(manifest.analyzer, AnalyzerPin::default());
            let snapshot = SearchSnapshot::open(&store, manifest).await.unwrap();
            let visible = bind_segment_docs(0, &snapshot.live_documents(&store).await.unwrap());
            let found = store.query_hybrid(manifest, &visible, &query).await;
            assert_ne!(found.unwrap().hits, []);
        });
    });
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
        fix_typos: false,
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

        for (left_format, right_format) in BOTH {
            let (_mem_a, store_a, loaded_a) =
                publish_single_segment_store(&sparse_docs, left_format).await;
            let (_mem_b, store_b, loaded_b) =
                publish_single_segment_store(&changed_docs, right_format).await;

            let mut visibility = VisibilitySet::empty();
            let partial_restricted =
                BTreeSet::from(["secret_note".to_owned(), "status".to_owned()]);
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
                assert_responses_bit_identical(
                    &left,
                    &right,
                    &format!("partial field mode {index}"),
                );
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
                fix_typos: false,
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
        }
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
        fix_typos: false,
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

        for (left_format, right_format) in BOTH {
            let (_mem_a, store_a, loaded_a) =
                publish_single_segment_store(&auth_docs, left_format).await;
            let (_mem_b, store_b, loaded_b) =
                publish_single_segment_store(&mixed_docs, right_format).await;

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
        }
    });
}

#[test]
fn search_totals_count_only_disclosed_documents() {
    run_async(async {
        let auth_docs = authorized_fixture_docs();
        let mut docs = auth_docs.clone();
        docs.extend(hidden_adversarial_docs(5, 20));
        let (_mem, store, loaded) = publish_single_segment_store(&docs, Format::Packed).await;
        let query = SearchQuery {
            mode: SearchMode::Bm25Wand,
            text: Some("quantum".to_owned()),
            vector: None,
            substring: None,
            filters: vec![],
            top_k: 1,
            include_snippets: false,
            fix_typos: false,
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
        let (_mem, store, loaded) = publish_single_segment_store(&docs, Format::Packed).await;
        let query = SearchQuery {
            mode: SearchMode::Trigram,
            text: None,
            vector: None,
            substring: Some("audit key".to_owned()),
            filters: vec![],
            top_k: 5,
            include_snippets: true,
            fix_typos: false,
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

#[hegel::test(cases(24))]
fn a_filter_answers_as_if_other_records_were_hidden(tc: TestCase) {
    let draws: Vec<(bool, &str, &str)> = (0..70)
        .map(|_| {
            (
                tc.draw(gs::booleans()),
                tc.draw(gs::sampled_from(vec!["open", "closed", "held"])),
                tc.draw(gs::sampled_from(vec!["apollo", "apollo apollo", "gemini"])),
            )
        })
        .collect();
    let values = tc.draw(gs::sampled_from(vec![
        vec!["open"],
        vec!["open", "held"],
        vec!["lost"],
    ]));
    let field = "status".to_owned();
    let filter = match values.as_slice() {
        [value] => FilterPredicate::Eq {
            field,
            value: (*value).to_owned(),
        },
        _ => FilterPredicate::In {
            field,
            values: values.iter().map(|value| (*value).to_owned()).collect(),
        },
    };
    run_async(async {
        let docs: Vec<SearchDocument> = (0..)
            .zip(&draws)
            .map(|(doc_id, (_, status, title))| {
                make_doc(DocSpec {
                    doc_id,
                    object_type: "Report",
                    object_id: &format!("doc-{doc_id:02}"),
                    version: 1,
                    commit_seq: 1,
                    title,
                    secret_note: "mission",
                    status,
                    embedding: vec![
                        1.0,
                        f32::from(u8::try_from(doc_id).expect("small")),
                        0.0,
                        0.0,
                    ],
                })
            })
            .collect();
        let readable = docs.iter().zip(&draws).filter(|(_, (shown, _, _))| *shown);
        let readable: Vec<SearchDocument> = readable.map(|(doc, _)| doc.clone()).collect();
        let mut matching = readable.clone();
        matching.retain(|doc| values.contains(&doc.filter_fields["status"].as_str()));
        for format in [Format::Packed, Format::Old] {
            let (_mem, store, loaded) = publish_single_segment_store(&docs, format).await;
            for mode in [
                SearchMode::Bm25Wand,
                SearchMode::Bm25Exhaustive,
                SearchMode::Trigram,
                SearchMode::Vector,
                SearchMode::HybridRrf,
            ] {
                let mut query = SearchQuery {
                    mode,
                    text: Some("apollo mission".to_owned()),
                    vector: Some(vec![1.0, 0.0, 0.0, 0.0]),
                    substring: Some("gemini".to_owned()),
                    filters: vec![filter.clone()],
                    top_k: 70,
                    include_snippets: false,
                    fix_typos: false,
                };
                let filtered = store
                    .query_hybrid(loaded.manifest(), &bind_segment_docs(0, &readable), &query)
                    .await
                    .expect("filtered");
                query.filters.clear();
                let hidden = store
                    .query_hybrid(loaded.manifest(), &bind_segment_docs(0, &matching), &query)
                    .await
                    .expect("hidden");
                assert_responses_bit_identical(&filtered, &hidden, "filter");
                assert_eq!(
                    filtered.total_hits,
                    u64::try_from(filtered.hits.len()).expect("count")
                );
            }
        }
    });
}

async fn ask_split(
    format: Format,
    docs: &[(bool, SearchDocument)],
    split: usize,
    query: &SearchQuery,
) -> SearchResponse {
    let store = new_store(&Arc::new(InMemory::new()), "org-test/search", None);
    let (mut entries, mut visible) = (Vec::new(), VisibilitySet::empty());
    let (first, second) = docs.split_at(split);
    let parts = [first, second].into_iter().filter(|part| !part.is_empty());
    for (segment, part) in parts.enumerate() {
        let all: Vec<_> = part.iter().map(|(_, doc)| doc.clone()).collect();
        let sealed = seal(format, &format!("seg-{segment:02}"), &all);
        entries.push(store.publish_segment(&sealed).await.expect("segment"));
        for (_, doc) in part.iter().filter(|(shown, _)| *shown) {
            bind_doc(&mut visible, segment, doc, &BTreeSet::new());
        }
    }
    let manifest = base_manifest(Some(default_embedding_pin()), entries, 50);
    let answer = store.query_hybrid(&manifest, &visible, query).await;
    answer.expect("typo query")
}

#[hegel::test(cases(60))]
fn a_typo_is_read_as_the_nearest_word_the_caller_can_read(tc: TestCase) {
    let words = vec![
        "pumps", "pumped", "plumps", "jumps", "pump5", "puma", "pomps",
    ];
    let draws: Vec<(bool, String)> = (0..tc.draw(gs::integers::<u32>().min_value(1).max_value(12)))
        .map(|_| {
            let shown = tc.draw(gs::booleans());
            let title = format!(
                "{} {}",
                tc.draw(gs::sampled_from(words.clone())),
                tc.draw(gs::sampled_from(words.clone()))
            );
            (shown, title)
        })
        .collect();
    let typed = tc.draw(gs::sampled_from(vec![
        "pmups", "pumpps", "pumpz", "pumps", "pum",
    ]));
    let split = tc.draw(gs::integers::<usize>().min_value(0).max_value(draws.len()));
    let mode = tc.draw(gs::sampled_from(vec![
        SearchMode::Bm25Wand,
        SearchMode::Bm25Exhaustive,
        SearchMode::HybridRrf,
    ]));
    run_async(async {
        let docs: Vec<(bool, SearchDocument)> = (0..)
            .zip(&draws)
            .map(|(doc_id, (shown, title))| {
                let doc = make_doc(DocSpec {
                    doc_id,
                    object_type: "Report",
                    object_id: &format!("doc-{doc_id:02}"),
                    version: 1,
                    commit_seq: 1,
                    title,
                    secret_note: "mission",
                    status: if doc_id % 2 == 0 { "open" } else { "held" },
                    embedding: vec![1.0, 0.0, 0.0, 0.0],
                });
                (*shown, doc)
            })
            .collect();
        let readable: Vec<SearchDocument> = docs
            .iter()
            .filter(|(shown, _)| *shown)
            .map(|(_, doc)| doc.clone())
            .collect();
        let holding = |word: &str| {
            let holds = |doc: &&SearchDocument| {
                let title = doc.text_fields["title"].split(' ');
                title.into_iter().any(|held| held == word)
            };
            readable.iter().filter(holds).count()
        };
        let wanted = (holding(typed) == 0)
            .then(|| {
                let mut speller = Speller::new(typed)?;
                let near = words
                    .iter()
                    .filter(|word| holding(word) > 0)
                    .filter_map(|word| {
                        let edits = speller.edits(word)?;
                        Some((edits, std::cmp::Reverse(holding(word)), *word))
                    });
                near.min()
            })
            .flatten()
            .map(|(_, _, word)| word);
        for fix_typos in [false, true] {
            let query = SearchQuery {
                mode,
                text: Some(typed.to_owned()),
                vector: None,
                substring: None,
                filters: vec![FilterPredicate::Eq {
                    field: "status".to_owned(),
                    value: "open".to_owned(),
                }],
                top_k: 20,
                include_snippets: true,
                fix_typos,
            };
            let mut answers = Vec::new();
            for (format, docs, split) in [
                (Format::Packed, docs.clone(), split),
                (Format::Old, docs.clone(), split),
                (
                    Format::Packed,
                    docs.iter().filter(|(shown, _)| *shown).cloned().collect(),
                    0,
                ),
            ] {
                answers.push(ask_split(format, &docs, split, &query).await);
            }
            let corrections: Vec<_> = wanted
                .filter(|_| fix_typos)
                .into_iter()
                .map(|word| Correction {
                    word: typed.to_owned(),
                    read_as: word.to_owned(),
                })
                .collect();
            for answer in &answers {
                assert_eq!(
                    answer.corrections, corrections,
                    "a correction used a word from a hidden record"
                );
            }
            for other in &answers[1..] {
                assert_responses_bit_identical(&answers[0], other, "typo");
            }
            let asked = wanted.filter(|_| fix_typos).unwrap_or(typed);
            let open = |doc: &&SearchDocument| {
                doc.filter_fields["status"] == "open"
                    && doc.text_fields["title"]
                        .split(' ')
                        .any(|held| held == asked)
            };
            assert_eq!(answers[0].hits.len(), readable.iter().filter(open).count());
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
            fix_typos: false,
        };
        for (scope, owned) in [
            ("org-a/search", &docs[..3]),
            ("org-b/search", &docs[4..]),
            ("org-c/search", &docs[..3]),
        ] {
            let store = new_store(&mem, scope, Some(shared.path().to_path_buf()));
            let encoded = seal(Format::Packed, "seg-01", owned);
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
            let unshared = new_store(&mem, scope, None);
            unshared
                .query_hybrid(loaded.manifest(), &bind_segment_docs(0, owned), &query)
                .await
                .expect("query without a shared cache");
            assert!(unshared.stats().remote_gets > 0, "{scope} read nothing");
            assert_eq!(
                store.stats(),
                unshared.stats(),
                "{scope} reused a block from another scope"
            );
        }
    });
}

struct Recorded<'a> {
    store: &'a DisaggregatedSearchStore,
    reads: std::sync::Mutex<Vec<(String, std::ops::Range<u64>)>>,
}

impl SegmentHost for Recorded<'_> {
    async fn read(
        &self,
        object_path: &str,
        digest: &str,
        range: std::ops::Range<u64>,
    ) -> Result<Vec<u8>, SearchError> {
        let read = (object_path.to_owned(), range.clone());
        self.reads.lock().expect("reads").push(read);
        self.store.read(object_path, digest, range).await
    }

    fn held(&self, _object_path: &str, _digest: &str, _part: &str) -> Option<Ready> {
        None
    }

    fn hold(&self, _path: &str, _digest: &str, _part: &str, _bytes: usize, _value: Ready) {}

    fn refuse(&self, object_path: &str, digest: &str, range: std::ops::Range<u64>) {
        self.store.refuse(object_path, digest, range);
    }
}

#[hegel::test(cases(4))]
fn what_a_caller_may_read_never_changes_which_parts_are_read(tc: TestCase) {
    let hidden: Vec<bool> = tc.draw(gs::vecs(gs::booleans()).min_size(8).max_size(8));
    run_async(async {
        let docs: Vec<SearchDocument> = (0..400)
            .map(|doc_id| {
                make_doc(DocSpec {
                    doc_id,
                    object_type: "Report",
                    object_id: &format!("doc-{doc_id:05}"),
                    version: 1,
                    commit_seq: 1,
                    title: &format!("apollo mission {} unique{doc_id}", "noise ".repeat(20)),
                    secret_note: "classified",
                    status: if doc_id % 2 == 0 {
                        "published"
                    } else {
                        "draft"
                    },
                    embedding: vec![1.0, 0.0, 0.0, 0.0],
                })
            })
            .collect();
        for format in [Format::Packed, Format::Old] {
            let (_mem, store, loaded) = publish_single_segment_store(&docs, format).await;
            let mut partial = bind_segment_docs(0, &docs);
            for (doc, _) in docs
                .iter()
                .zip(hidden.iter().cycle())
                .filter(|(_, hidden)| **hidden)
            {
                partial.revoke_doc(&doc.object_type, &doc.object_id);
            }
            let callers = [bind_segment_docs(0, &docs), partial, VisibilitySet::empty()];
            for (mode, top_k) in [
                (SearchMode::Bm25Wand, 5),
                (SearchMode::Bm25Wand, 0),
                (SearchMode::Bm25Exhaustive, 5),
            ] {
                let query = SearchQuery {
                    mode,
                    text: Some("apollo classified unique399".to_owned()),
                    vector: None,
                    substring: None,
                    filters: vec![FilterPredicate::Eq {
                        field: "status".to_owned(),
                        value: "published".to_owned(),
                    }],
                    top_k,
                    include_snippets: false,
                    fix_typos: false,
                };
                let mut seen = Vec::new();
                for visibility in &callers {
                    let host = Recorded {
                        store: &store,
                        reads: std::sync::Mutex::default(),
                    };
                    let snapshot = SearchSnapshot::open(&host, loaded.manifest())
                        .await
                        .expect("snapshot");
                    let readable = snapshot.readable(visibility);
                    snapshot
                        .answer(&host, &readable, &query)
                        .await
                        .expect("answer");
                    let mut another = loaded.manifest().clone();
                    another.record_tombstone("Report", "doc-00000", 1);
                    let moved = SearchSnapshot::open(&host, &another)
                        .await
                        .expect("snapshot");
                    assert_eq!(
                        moved.answer(&host, &readable, &query).await,
                        Err(SearchError::SnapshotMoved)
                    );
                    seen.push(host.reads.into_inner().expect("reads"));
                }
                assert_ne!(seen[0].len(), 0);
                assert_eq!(seen[0], seen[1]);
                assert_eq!(seen[0], seen[2]);
            }
        }
    });
}

#[test]
fn disaggregated_store_wand_skips_remote_posting_blocks() {
    run_async(async {
        let docs: Vec<SearchDocument> = (0..600)
            .map(|doc_id| {
                let text = if doc_id < 4 {
                    "apollo apollo apollo apollo apollo rocket rocket".to_owned()
                } else {
                    format!("apollo {} mission", "noise ".repeat(40))
                };
                make_doc(DocSpec {
                    doc_id,
                    object_type: "Report",
                    object_id: &format!("doc-{doc_id:03}"),
                    version: 1,
                    commit_seq: 1,
                    title: &text,
                    secret_note: "",
                    status: "published",
                    embedding: vec![1.0, 0.0, 0.0, 0.0],
                })
            })
            .collect();
        let (_mem, store, loaded) = publish_single_segment_store(&docs, Format::Packed).await;
        let visibility = bind_segment_docs(0, &docs);
        let mut query = SearchQuery {
            mode: SearchMode::Bm25Exhaustive,
            text: Some("apollo rocket".to_owned()),
            vector: None,
            substring: None,
            filters: vec![],
            top_k: 3,
            include_snippets: false,
            fix_typos: false,
        };
        let full = store
            .query_hybrid(loaded.manifest(), &visibility, &query)
            .await
            .expect("full ranking");
        assert_eq!(store.stats().blocks_skipped_wand, 0);
        query.mode = SearchMode::Bm25Wand;
        let pruned = store
            .query_hybrid(loaded.manifest(), &visibility, &query)
            .await
            .expect("pruned ranking");
        assert!(store.stats().blocks_skipped_wand > 0);
        let public = serde_json::to_value(&pruned).expect("search response");
        assert!(public.get("blocks_skipped_wand").is_none());
        assert_responses_bit_identical(&pruned, &full, "pruned ranking");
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
    let enc1 = seal(Format::Old, "seg-1", &seg1_docs);
    let enc2 = seal(Format::Packed, "seg-2", &seg2_docs);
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
            fix_typos: false,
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
        assert_eq!(store_a.cache().bytes_used(), 0, "cache wiped cleanly");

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
        let (_mem, store, loaded) = publish_single_segment_store(&docs, Format::Packed).await;

        let mut visibility = bind_segment_docs(0, &docs);
        let query = SearchQuery {
            mode: SearchMode::Bm25Wand,
            text: Some("quantum alpha".to_owned()),
            vector: None,
            substring: None,
            filters: vec![],
            top_k: 5,
            include_snippets: true,
            fix_typos: false,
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
            publish_single_segment_store(&without_inv01, Format::Packed).await;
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
            fix_typos: false,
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
        for format in [Format::Packed, Format::Old] {
            let (mem, writer, loaded) = publish_single_segment_store(&docs, format).await;
            let entry = &loaded.manifest().segments[0];
            SearchSnapshot::open(&writer, loaded.manifest())
                .await
                .expect("first open keeps the segment");
            let mut recounted = loaded.manifest().clone();
            recounted.segments[0].doc_count += 1;
            let opened = SearchSnapshot::open(&writer, &recounted).await;
            assert!(matches!(opened, Err(SearchError::InvalidSegment(_))));
            let mut relabelled = loaded.manifest().clone();
            relabelled.segments[0].toc_sha256 = "0".repeat(64);
            let opened = SearchSnapshot::open(&writer, &relabelled).await;
            assert!(matches!(opened, Err(SearchError::DigestMismatch { .. })));
            let path = ObjectPath::from(entry.object_path.as_str());
            let good = mem.get(&path).await.expect("segment").bytes().await;
            let good = good.expect("segment bytes").to_vec();
            let header_end = usize::try_from(entry.header_len).expect("header") + 8;
            for at in [
                8,
                header_end - 1,
                header_end,
                good.len() / 2,
                good.len() - 1,
            ] {
                let mut raw = good.clone();
                raw[at] ^= 1;
                mem.put(&path, raw.into()).await.expect("overwrite");
                let reader = new_store(&mem, "org-test/search", None);
                let query = SearchQuery {
                    mode: SearchMode::HybridRrf,
                    text: Some("quantum".to_owned()),
                    vector: Some(vec![1.0, 0.0, 0.0, 0.0]),
                    substring: Some("quantum".to_owned()),
                    filters: vec![],
                    top_k: 5,
                    include_snippets: true,
                    fix_typos: false,
                };
                let visibility = bind_segment_docs(0, &docs);
                let answer = reader
                    .query_hybrid(loaded.manifest(), &visibility, &query)
                    .await;
                assert!(
                    matches!(answer, Err(SearchError::DigestMismatch { .. })),
                    "tampered segment bytes must fail verification, byte {at}: {answer:?}"
                );
                assert!(reader.stats().corrupt_rejections >= 1);
            }
        }
    });
}

#[test]
fn vector_dimension_mismatch_fails_closed() {
    run_async(async {
        let docs = authorized_fixture_docs();
        let (_mem, store, loaded) = publish_single_segment_store(&docs, Format::Packed).await;
        let visibility = bind_segment_docs(0, &docs[..1]);
        let bad_query = SearchQuery {
            mode: SearchMode::Vector,
            text: None,
            vector: Some(vec![1.0, 0.0, 0.0]),
            substring: None,
            filters: vec![],
            top_k: 3,
            include_snippets: false,
            fix_typos: false,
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
    let bad_seg = SealedSegment::build("../escape", &AnalyzerPin::default(), None, &docs);
    assert!(
        matches!(bad_seg, Err(SearchError::InvalidSegment(_))),
        "segment_id with path traversal must fail"
    );

    run_async(async {
        let (_mem, store, loaded) = publish_single_segment_store(&docs, Format::Packed).await;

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
            fix_typos: false,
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
    run_async(async {
        let docs = authorized_fixture_docs();
        let (mem, _writer, loaded) = publish_single_segment_store(&docs, Format::Packed).await;
        let (visibility, temp) = (bind_segment_docs(0, &docs), TempDir::new().expect("dir"));
        let [query, ..] = partial_search_queries();
        let open = || new_store(&mem, "org-test/search", Some(temp.path().to_path_buf()));
        let ask = async |store: &DisaggregatedSearchStore| {
            store
                .query_hybrid(loaded.manifest(), &visibility, &query)
                .await
        };
        let wanted = ask(&open()).await.expect("first answer");
        let files: Vec<_> = std::fs::read_dir(temp.path())
            .expect("cache dir")
            .map(|entry| entry.expect("cache file").path())
            .collect();
        assert_ne!(files.len(), 0);
        let sizes = |files: &[std::path::PathBuf]| -> Vec<u64> {
            let len = |file: &std::path::PathBuf| std::fs::metadata(file).expect("size").len();
            files.iter().map(len).collect()
        };
        let whole = sizes(&files);
        for file in &files {
            std::fs::write(file, b"cut").expect("cut short");
        }
        let repaired = open();
        assert_eq!(
            repaired.cache().disk_bytes_used(),
            sizes(&files).iter().sum::<u64>()
        );
        assert_eq!(
            ask(&repaired).await.expect("cut files are replaced"),
            wanted
        );
        assert_eq!(sizes(&files), whole);
        assert_eq!(
            repaired.cache().disk_bytes_used(),
            whole.iter().sum::<u64>()
        );
        let reopened = DisposableSearchCache::new(ONE_MIB, Some(temp.path().to_path_buf()));
        assert_eq!(reopened.disk_bytes_used(), whole.iter().sum::<u64>());
        let small = DisposableSearchCache::new(0, Some(temp.path().join("none")));
        let small =
            DisaggregatedSearchStore::new(Arc::<InMemory>::clone(&mem), "org-test/search", small);
        assert_eq!(ask(&small).await.expect("no cache"), wanted);
        assert_eq!(small.cache().disk_bytes_used(), 0);
        assert!(!temp.path().join("none").exists());
        for file in &files {
            let mut bytes = std::fs::read(file).expect("cache file");
            bytes[20] ^= 1;
            std::fs::write(file, bytes).expect("tamper");
        }
        let store = open();
        assert!(
            matches!(ask(&store).await, Err(SearchError::DigestMismatch { .. })),
            "tampered disk file must fail verification"
        );
        assert_eq!(
            (store.cache().entry_count(), store.cache().bytes_used()),
            (0, 0)
        );
        assert_eq!(files.iter().filter(|file| file.exists()).count(), 0);
        assert_eq!(ask(&store).await.expect("read again"), wanted);
    });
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
        let id = self.segment_id();
        let format = if self.segments.is_multiple_of(2) {
            Format::Old
        } else {
            Format::Packed
        };
        let encoded = seal(format, &id, std::slice::from_ref(doc));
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
        let snapshot = SearchSnapshot::open(&self.store, self.loaded.manifest())
            .await
            .expect("snapshot");
        for (segment, metas) in snapshot.metas().into_iter().enumerate() {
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
            fix_typos: false,
        };
        self.store
            .query_hybrid(self.loaded.manifest(), &visibility, &query)
            .await
            .expect("search")
    }
}

#[hegel::test(cases(12))]
fn a_deletion_finds_its_record_however_its_id_is_composed(tc: TestCase) {
    let forms = ["caf\u{e9}", "cafe\u{301}"];
    let pins = forms.map(|model_id| EmbeddingPin {
        model_id: model_id.to_owned(),
        ..default_embedding_pin()
    });
    assert_eq!(pins[0], pins[1]);
    let [written, deleted, asked] = [0, 1, 2].map(|_| forms[draw(&tc, 0..2_usize)]);
    run_async(async {
        let mut shelf = Shelf::open().await;
        let mut doc = make_doc(DocSpec {
            doc_id: 0,
            object_type: "Doc",
            object_id: written,
            version: 1,
            commit_seq: 1,
            title: written,
            secret_note: "",
            status: written,
            embedding: vec![1.0, 0.0, 0.0, 0.0],
        });
        shelf.write(&doc).await;
        doc.object_id = forms[0].to_owned();
        let mut visibility = VisibilitySet::empty();
        bind_doc(&mut visibility, 0, &doc, &BTreeSet::new());
        let queries = [SearchMode::Bm25Wand, SearchMode::Trigram].map(|mode| SearchQuery {
            mode,
            text: Some(asked.to_owned()),
            vector: None,
            substring: Some(asked.to_owned()),
            filters: vec![FilterPredicate::Eq {
                field: "status".to_owned(),
                value: asked.to_owned(),
            }],
            top_k: 5,
            include_snippets: true,
            fix_typos: false,
        });
        for total in [1, 0] {
            for query in &queries {
                let found = shelf
                    .store
                    .query_hybrid(shelf.loaded.manifest(), &visibility, query)
                    .await
                    .expect("search");
                assert_eq!(found.total_hits, total);
                for hit in found.hits {
                    assert_eq!(hit.snippet, Some(format!("title: {written}")));
                }
            }
            shelf
                .advance(|next| next.record_tombstone("Doc", deleted, 1))
                .await;
        }
    });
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

#[test]
fn typo_speed() {
    run_async(async {
        for count in [10_000_u32, 50_000] {
            let mut seed = 7_u64;
            let mut word = || {
                seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
                let mut left = seed >> 20;
                let len = 4 + left % 7;
                left /= 7;
                let mut out = String::new();
                for _ in 0..len {
                    out.push(char::from(b'a' + u8::try_from(left % 26).unwrap()));
                    left /= 26;
                }
                out
            };
            let docs: Vec<SearchDocument> = (0..count)
                .map(|doc_id| {
                    let title: Vec<String> = (0..10).map(|_| word()).collect();
                    let mut doc = make_doc(DocSpec {
                        doc_id,
                        object_type: "Report",
                        object_id: &format!("doc-{doc_id:06}"),
                        version: 1,
                        commit_seq: 1,
                        title: &format!("{} quantum settlement", title.join(" ")),
                        secret_note: "n",
                        status: "open",
                        embedding: vec![1.0, 0.0, 0.0, 0.0],
                    });
                    doc.embedding = None;
                    doc
                })
                .collect();
            let mem = Arc::new(InMemory::new());
            let cache = || DisposableSearchCache::new(1 << 30, None);
            let writer = DisaggregatedSearchStore::new(Arc::clone(&mem) as Arc<dyn ObjectStore>, "t", cache());
            let sealed = SealedSegment::build("seg-01", &AnalyzerPin::default(), None, &docs).unwrap();
            let entry = writer.publish_segment(&sealed).await.unwrap();
            let manifest = base_manifest(None, vec![entry], 50);
            let visible = bind_segment_docs(0, &docs);
            for (typed, fix_typos) in [("quantum", false), ("quantum", true), ("quantm", false), ("quantm", true), ("setlemnt", true), ("zzzzqqqq", true)] {
                let store = DisaggregatedSearchStore::new(Arc::clone(&mem) as Arc<dyn ObjectStore>, "t", cache());
                let query = SearchQuery {
                    mode: SearchMode::Bm25Wand,
                    text: Some(typed.to_owned()),
                    vector: None,
                    substring: None,
                    filters: vec![],
                    top_k: 10,
                    include_snippets: false,
                    fix_typos,
                };
                let snapshot = SearchSnapshot::open(&store, &manifest).await.unwrap();
                let readable = snapshot.readable(&visible);
                let before = store.stats();
                let started = std::time::Instant::now();
                let (answer, _) = snapshot.answer(&store, &readable, &query).await.unwrap();
                let cold = started.elapsed();
                let after = store.stats();
                let mut warm = Vec::new();
                for _ in 0..50 {
                    let started = std::time::Instant::now();
                    drop(snapshot.answer(&store, &readable, &query).await.unwrap());
                    warm.push(started.elapsed());
                }
                warm.sort();
                println!("SPEED docs={count} typed={typed} fix={fix_typos} cold={cold:?} warm_p50={:?} warm_max={:?} gets={} bytes={} hits={} fix={:?}", warm[25], warm[49], after.remote_gets - before.remote_gets, after.remote_bytes - before.remote_bytes, answer.total_hits, answer.corrections);
            }
        }
    });
}
