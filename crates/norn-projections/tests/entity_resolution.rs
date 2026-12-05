use std::collections::BTreeSet;

use norn_projections::{
    BlockingKeySpec as BK, BlockingRule, ComparisonRule as CR, DistanceMetric as DM,
    EntityLineageStore, EntityRecord as Rec, FellegiSunterConfig, FellegiSunterModel as FsModel,
    MergeRequest, ProposalStatus as PS, QuantizationMode as QM, SplitRequest, VectorEntry as VE,
    VectorIndex, build_record_blocks, cluster_proposals, jaro_winkler_similarity,
    levenshtein_distance, normalize_text, normalized_levenshtein_similarity, phonetic_blocking_key,
    prefix_blocking_key, token_jaccard_similarity,
};

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn hit_ids(hs: &[norn_projections::VectorSearchHit]) -> Vec<&str> {
    hs.iter().map(|h| h.id.as_str()).collect()
}

fn rec(id: &str, name: &str, city: &str, phone: &str, amt: &str) -> Rec {
    Rec::new(
        id,
        [
            ("name", name),
            ("city", city),
            ("phone", phone),
            ("amount", amt),
        ],
    )
}

#[test]
fn arabic_normalization_and_multilingual_comparators_match_canonical_forms() {
    assert_eq!(normalize_text("أحمد محمد"), normalize_text("احمد محمّد"));
    assert_eq!(normalize_text("أحمد محمد"), "احمد محمد");
    assert_eq!(normalize_text("١٢٣"), "123");
    assert_eq!(normalize_text("فاطمة موسى — ١٢٣"), "فاطمه موسي 123");
    assert_eq!(jaro_winkler_similarity("أحمد محمد", "احمد محمّد"), 1.0);
    assert_eq!(normalized_levenshtein_similarity("١٢٣", "123"), 1.0);
    assert_eq!(token_jaccard_similarity("محمد أحمد", "احمد محمّد"), 1.0);
    assert_eq!(levenshtein_distance("kitten", "sitting"), 3);
    assert!(jaro_winkler_similarity("martha", "marhta") > 0.95);
    assert_eq!(
        prefix_blocking_key("أحمد محمّد", 4),
        prefix_blocking_key("احمد محمد", 4)
    );
    assert_eq!(phonetic_blocking_key("أحمد"), phonetic_blocking_key("احمد"));
    assert_eq!(
        phonetic_blocking_key("Robert"),
        phonetic_blocking_key("Rupert")
    );
}

#[test]
fn fellegi_sunter_em_recovers_duplicates_emits_proposals_and_preserves_reversible_lineage()
-> TestResult {
    let records = vec![
        rec("r1", "أحمد محمد", "القاهرة", "010-1234", "١٢٣"),
        rec("r2", "احمد محمّد", "القاهره", "٠١٠١٢٣٤", "123"),
        rec("r3", "فاطمة علي", "الإسكندرية", "011-5555", "450"),
        rec("r4", "فاطمه علي", "الاسكندريه", "٠١١٥٥٥٥", "450"),
        rec("r5", "سارة حسن", "الجيزة", "012-7777", "900"),
        rec("r6", "ساره حسن", "الجيزه", "٠١٢٧٧٧٧", "900"),
        rec("r7", "عمر خالد", "المنصورة", "015-9999", "250"),
        rec("r8", "يوسف طارق", "أسوان", "010-8888", "780"),
    ];
    let blocks = build_record_blocks(
        &records,
        &[BlockingRule {
            field: "name".into(),
            key_spec: BK::Prefix { chars: 2 },
        }],
    );
    assert!(blocks.len() >= 3);
    let rules = vec![
        CR::jaro_winkler("name", 0.9),
        CR::exact("city"),
        CR::levenshtein("phone", 0.85),
        CR::numeric_tolerance("amount", 1.0),
    ];
    let cfg = FellegiSunterConfig::default();
    let m1 = FsModel::fit(&records, &[], &rules, &cfg)?;
    let mut rev = records.clone();
    rev.reverse();
    let m2 = FsModel::fit(&rev, &[], &rules, &cfg)?;
    assert_eq!(m1, m2);
    assert!(m1.lambda.is_finite() && (0.0..1.0).contains(&m1.lambda));
    assert!(
        m1.field_parameters
            .iter()
            .all(|p| p.agree_weight_log2.is_finite() && p.disagree_weight_log2.is_finite())
    );

    let dup = m1.score_pair(&records[0], &records[1])?;
    let non = m1.score_pair(&records[0], &records[6])?;
    assert_eq!(
        (dup.status, non.status),
        (PS::SuggestedNotAdmitted, PS::SuggestedNotAdmitted)
    );
    assert!(dup.match_probability > 0.90 && non.match_probability < 0.10);
    assert_eq!(dup.proposal_sha256.len(), 64);
    assert_eq!(
        dup.to_canonical_json_bytes()?,
        m2.score_pair(&records[1], &records[0])?
            .to_canonical_json_bytes()?
    );
    let props = m1.propose_matches(&records, &[], 0.90)?;
    assert_eq!(props.len(), 3);
    assert!(props.iter().all(|p| p.status == PS::SuggestedNotAdmitted));
    let ids: Vec<String> = records.iter().map(|r| r.id.clone()).collect();
    let clusters = cluster_proposals(&ids, &props, 0.90);
    assert!(
        clusters
            .iter()
            .all(|c| c.status == PS::SuggestedNotAdmitted)
    );
    assert!(
        clusters
            .iter()
            .any(|c| c.cluster_id == "cluster:r1" && c.member_ids == ["r1", "r2"])
    );
    let mut store = EntityLineageStore::new(&ids)?;
    let merge = store.apply_merge(&MergeRequest {
        decision_id: "merge-1".into(),
        record_ids: vec!["r1".into(), "r2".into()],
        approved_proposal_hashes: vec![dup.proposal_sha256],
        approver: "steward:ops".into(),
        rationale: "verified Arabic duplicate".into(),
    })?;
    assert_eq!(merge.merged_record_ids, ["r1", "r2"]);
    let split = store.apply_split(&SplitRequest {
        decision_id: "split-1".into(),
        original_cluster_id: merge.cluster_id,
        split_out_record_ids: vec!["r2".into()],
        parent_merge_decision_id: merge.decision_id,
        approver: "steward:ops".into(),
        rationale: "separate accounts".into(),
    })?;
    assert_eq!(split.preserved_source_ids, ["r1", "r2"]);
    let (c1, c2) = (
        store.cluster_for_record("r1").ok_or("c1")?,
        store.cluster_for_record("r2").ok_or("c2")?,
    );
    assert_eq!(c1.member_ids, BTreeSet::from(["r1".to_owned()]));
    assert_eq!(c2.member_ids, BTreeSet::from(["r2".to_owned()]));
    assert_eq!(
        c2.lineage_history.get("r2").map(Vec::as_slice),
        Some(["merge-1".into(), "split-1".into()].as_slice())
    );
    Ok(())
}

#[test]
fn vector_index_retrieves_exact_and_quantized_top_k_deterministically() -> TestResult {
    let entries = vec![
        VE::new("doc-c", vec![0.0, 1.0, 0.0, 0.0]),
        VE::new("doc-a", vec![1.0, 0.0, 0.0, 0.0]),
        VE::new("doc-b", vec![0.98, 0.15, 0.0, 0.0]),
        VE::new("doc-tie-2", vec![0.70, 0.70, 0.0, 0.0]),
        VE::new("doc-tie-1", vec![0.70, 0.70, 0.0, 0.0]),
        VE::new("doc-d", vec![0.0, 0.0, 1.0, 0.0]),
        VE::new("doc-e", vec![0.0, 0.0, 0.0, 1.0]),
        VE::new("doc-f", vec![-1.0, 0.0, 0.0, 0.0]),
        VE::new("doc-g", vec![0.2, 0.95, 0.1, 0.0]),
        VE::new("doc-h", vec![0.1, 0.1, 0.9, 0.3]),
    ];
    let full = VectorIndex::build(&entries, DM::Cosine, QM::FullPrecision)?;
    let mut rev = entries.clone();
    rev.reverse();
    let quant = VectorIndex::build(&rev, DM::Cosine, QM::ScalarI8)?;
    assert!(quant.storage_bytes_estimate() < full.storage_bytes_estimate());

    let q = [1.0, 0.02, 0.0, 0.0];
    let h_full = full.search_exact(&q, 4)?;
    let h_quant = quant.search_exact(&q, 4)?;
    assert_eq!(
        hit_ids(&h_full),
        ["doc-a", "doc-b", "doc-tie-1", "doc-tie-2"]
    );
    assert_eq!(
        hit_ids(&h_quant),
        ["doc-a", "doc-b", "doc-tie-1", "doc-tie-2"]
    );
    assert_eq!(hit_ids(&quant.search_ann(&q, 2, 10)?), ["doc-a", "doc-b"]);

    let l2 = VectorIndex::build(&entries, DM::L2, QM::FullPrecision)?;
    assert_eq!(
        hit_ids(&l2.search_exact(&[0.0, 0.0, 1.0, 0.0], 2)?),
        ["doc-d", "doc-h"]
    );
    Ok(())
}
