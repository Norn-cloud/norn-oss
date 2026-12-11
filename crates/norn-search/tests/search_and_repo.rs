//! Integration tests for `norn-search` hybrid retrieval, pre-filtered authz
//! isolation, SPFresh LIRE splits, segment integrity, and actor-native
//! `RepoStore` CAS / scoped projections.

use std::collections::BTreeSet;

use norn_search::repo_store::{Commit, RepoStore, TreeEntry};
use norn_search::segment::SearchSegment;
use norn_search::spfresh::{SpFreshConfig, SpFreshIndex};
use norn_search::{AllowedSet, SearchDoc, SearchError};

fn sample_docs() -> Vec<SearchDoc> {
    vec![
        SearchDoc {
            key: "doc/public-handbook".into(),
            text: "Acme engineering onboarding handbook and deployment checklist".into(),
            embedding: Some(vec![1.0, 0.0, 0.0, 0.0]),
        },
        SearchDoc {
            key: "doc/hr-salaries".into(),
            text: "Confidential executive compensation salaries and bonus table".into(),
            embedding: Some(vec![0.0, 1.0, 0.0, 0.0]),
        },
        SearchDoc {
            key: "doc/finance-invoice".into(),
            text: "Supplier invoice INV-2026-0042 customs fee reconciliation handbook".into(),
            embedding: Some(vec![0.7, 0.7, 0.0, 0.0]),
        },
        SearchDoc {
            key: "doc/secret-acquisition".into(),
            text: "Project Phoenix confidential acquisition term sheet INV-2026-9999".into(),
            embedding: Some(vec![0.0, 0.0, 1.0, 0.0]),
        },
    ]
}

#[test]
fn pre_filter_enforces_strictest_wins_intersection_across_all_search_modes()
-> Result<(), SearchError> {
    let segment = SearchSegment::build(&sample_docs(), Some(SpFreshConfig::new(4)))?;

    let source_acl = AllowedSet::from_doc_ids([0, 1, 2]);
    let ontology_authz = AllowedSet::from_doc_ids([0, 2, 3]);
    let effective = source_acl.intersect(&ontology_authz);

    assert!(effective.permits(0));
    assert!(!effective.permits(1));
    assert!(effective.permits(2));
    assert!(!effective.permits(3));

    let bm25_hits = segment.search_bm25("confidential salaries acquisition", 10, &effective);
    assert!(bm25_hits.is_empty());

    let vec_hits = segment.search_vector(&[0.0, 1.0, 0.0, 0.0], 10, &effective)?;
    assert!(
        vec_hits
            .iter()
            .all(|hit| hit.doc_id != 1 && hit.doc_id != 3)
    );

    let hybrid = segment.search_hybrid(
        "invoice handbook",
        Some(&[0.7, 0.7, 0.0, 0.0]),
        5,
        &effective,
    )?;
    assert_eq!(
        hybrid.first().map(|h| h.key.as_str()),
        Some("doc/finance-invoice")
    );
    assert!(hybrid.iter().all(|hit| hit.doc_id == 0 || hit.doc_id == 2));

    let grep_hits = segment.grep(r"INV-2026-\d{4}", Some("INV-2026-"), 10, &effective)?;
    assert_eq!(grep_hits.len(), 1);
    assert_eq!(
        grep_hits.first().map(|m| m.matched.as_str()),
        Some("INV-2026-0042")
    );

    Ok(())
}

#[test]
fn spfresh_lire_splits_and_merges_while_preserving_top1_recall() -> Result<(), SearchError> {
    let mut cfg = SpFreshConfig::new(4);
    cfg.max_posting_size = 4;
    cfg.min_posting_size = 2;
    cfg.nprobe = 8;

    let mut index = SpFreshIndex::new(cfg)?;
    let mut keys = Vec::new();
    let vectors = [
        [1.0_f32, 0.0, 0.0, 0.0],
        [0.95, 0.05, 0.0, 0.0],
        [0.9, 0.1, 0.0, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [0.05, 0.95, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [0.0, 0.05, 0.95, 0.0],
        [0.0, 0.0, 0.0, 1.0],
        [0.0, 0.0, 0.05, 0.95],
    ];

    for (idx, vec) in vectors.iter().enumerate() {
        let doc_id = u32::try_from(idx).unwrap_or(0);
        keys.push(format!("vec/{idx}"));
        index.insert(doc_id, vec)?;
    }

    assert!(
        index.posting_count() >= 2,
        "expected LIRE split above max_posting_size"
    );
    assert_eq!(index.vector_count(), vectors.len());

    let all = AllowedSet::allow_all(u32::try_from(vectors.len()).unwrap_or(0));
    let top = index.search(&[0.0, 0.0, 0.0, 1.0], 1, &all, &keys)?;
    assert_eq!(top.first().map(|h| h.key.as_str()), Some("vec/7"));

    index.delete(7);
    assert_eq!(index.vector_count(), vectors.len().saturating_sub(1));
    let after_delete = index.search(&[0.0, 0.0, 0.0, 1.0], 1, &all, &keys)?;
    assert_eq!(after_delete.first().map(|h| h.key.as_str()), Some("vec/8"));

    Ok(())
}

#[test]
fn segment_envelope_round_trip_and_corruption_refusal() -> Result<(), SearchError> {
    let segment = SearchSegment::build(&sample_docs(), Some(SpFreshConfig::new(4)))?;
    let mut encoded = segment.encode()?;

    let decoded = SearchSegment::decode(&encoded)?;
    assert_eq!(decoded, segment);

    if let Some(byte) = encoded.get_mut(12) {
        *byte ^= 0x01;
    }
    assert!(matches!(
        SearchSegment::decode(&encoded),
        Err(SearchError::ChecksumMismatch { .. })
    ));
    Ok(())
}

#[test]
fn repo_store_cas_refs_and_caller_scoped_nornfs_projection() -> Result<(), SearchError> {
    let mut repo = RepoStore::new();
    let public_stub = repo.put_blob(b"export async function listOrders() {}".to_vec())?;
    let admin_stub = repo.put_blob(b"export async function approveWire() {}".to_vec())?;
    let skill_doc = repo.put_blob(b"# Purchasing Skill\nAlways check budget.".to_vec())?;

    let tree_v1 = repo.put_tree(vec![
        TreeEntry {
            path: "actions/purchasing/listOrders.ts".into(),
            blob_id: public_stub.clone(),
            executable: false,
        },
        TreeEntry {
            path: "actions/treasury/approveWire.ts".into(),
            blob_id: admin_stub,
            executable: false,
        },
        TreeEntry {
            path: "skills/purchasing/SKILL.md".into(),
            blob_id: skill_doc,
            executable: false,
        },
    ])?;

    let commit_v1 = repo.put_commit(Commit {
        tree_id: tree_v1,
        parent_id: None,
        author: "system:compiler".into(),
        message: "Materialize model_hash v1".into(),
        model_hash: Some("sha256:model-v1".into()),
        timestamp_ms: 1_796_500_800_000,
    })?;

    repo.compare_and_swap_ref("refs/heads/main", None, commit_v1.clone())?;
    let conflict = repo.compare_and_swap_ref("refs/heads/main", None, commit_v1.clone());
    assert!(matches!(conflict, Err(SearchError::RefConflict { .. })));

    let member_allowed = BTreeSet::from([
        "actions/purchasing/listOrders.ts".to_owned(),
        "skills/purchasing/SKILL.md".to_owned(),
    ]);
    let projected = repo.project_tree(&commit_v1, &member_allowed)?;
    assert_eq!(projected.len(), 2);
    assert!(projected.contains_key("actions/purchasing/listOrders.ts"));
    assert!(!projected.contains_key("actions/treasury/approveWire.ts"));

    assert!(matches!(
        repo.put_tree(vec![TreeEntry {
            path: "../escape.ts".into(),
            blob_id: public_stub.clone(),
            executable: false,
        }]),
        Err(SearchError::InvalidPath(_))
    ));

    let mut rehydrated = RepoStore::new();
    for id in [&public_stub, &commit_v1] {
        if let Some(raw) = repo.raw_object(id) {
            rehydrated.hydrate_raw_object(id.clone(), raw.to_vec())?;
        }
    }
    rehydrated.hydrate_ref("refs/heads/main".into(), commit_v1.clone())?;
    assert_eq!(rehydrated.resolve_ref("refs/heads/main"), Some(&commit_v1));
    assert!(matches!(
        rehydrated.hydrate_raw_object(public_stub, b"tampered".to_vec()),
        Err(SearchError::IntegrityMismatch { .. })
    ));
    Ok(())
}
