use crate::TestResult;
use norn_projections::{
    BlockingKeySpec as BK, BlockingRule, ComparisonRule as CR, DistanceMetric as DM,
    EntityLineageStore, EntityRecord as Rec, FellegiSunterConfig, FellegiSunterModel as FsModel,
    MergeRequest, ProposalStatus as PS, QuantizationMode as QM, SplitRequest, VectorEntry as VE,
    VectorIndex, build_record_blocks, cluster_proposals,
};
use norn_testkit::hegel::{Hegel, generators as gs};
use std::collections::BTreeSet;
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
    let bk = BlockingRule {
        field: "name".into(),
        key_spec: BK::Prefix { chars: 2 },
    };
    assert!(build_record_blocks(&records, &[bk]).len() >= 3);
    let rules = vec![
        CR::jaro_winkler("name", 0.9),
        CR::exact("city"),
        CR::levenshtein("phone", 0.85),
        CR::numeric_tolerance("amount", 1.0),
    ];
    let cfg = FellegiSunterConfig::default();
    let m1 = FsModel::fit(&records, &[], &rules, &cfg)?;
    crate::check_oracle(0..records.len(), |shift| -> TestResult {
        let mut rev = records.clone();
        rev.rotate_left(shift);
        let m2 = FsModel::fit(&rev, &[], &rules, &cfg)?;
        assert_eq!(m1, m2);
        assert!(m1.lambda.is_finite() && (0.0..1.0).contains(&m1.lambda));
        let ok = |p: &norn_projections::FieldParameters| {
            p.agree_weight_log2.is_finite() && p.disagree_weight_log2.is_finite()
        };
        assert!(m1.field_parameters.iter().all(ok));
        let dup = m1.score_pair(&records[0], &records[1])?;
        let non = m1.score_pair(&records[0], &records[6])?;
        let s = PS::SuggestedNotAdmitted;
        assert_eq!(
            (dup.status, non.status, dup.proposal_sha256.len()),
            (s, s, 64)
        );
        assert!(dup.match_probability > 0.90 && non.match_probability < 0.10);
        let rev_dup = m2.score_pair(&records[1], &records[0])?;
        assert_eq!(
            dup.to_canonical_json_bytes()?,
            rev_dup.to_canonical_json_bytes()?
        );
        let props = m1.propose_matches(&records, &[], 0.90)?;
        assert!(props.len() == 3 && props.iter().all(|p| p.status == s));
        let ids: Vec<String> = records.iter().map(|r| r.id.clone()).collect();
        let cs = cluster_proposals(&ids, &props, 0.90);
        assert!(cs.iter().all(|c| c.status == s));
        assert!(
            cs.iter()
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
        let c1 = store.cluster_for_record("r1").ok_or("c1")?;
        let c2 = store.cluster_for_record("r2").ok_or("c2")?;
        assert_eq!(c1.member_ids, BTreeSet::from(["r1".to_owned()]));
        assert_eq!(c2.member_ids, BTreeSet::from(["r2".to_owned()]));
        let hist = c2.lineage_history.get("r2").map(Vec::as_slice);
        assert_eq!(hist, Some(["merge-1".into(), "split-1".into()].as_slice()));
        Ok(())
    })
}
#[test]
fn vector_index_retrieves_exact_and_quantized_top_k_deterministically() {
    Hegel::new(|tc| {
        let size = |low, high| tc.draw(gs::integers::<usize>().min_value(low).max_value(high));
        let (dimension, count, k, cosine) = (size(1, 4), size(1, 10), size(0, 11), size(0, 1) == 1);
        let cells = dimension.saturating_mul(count.saturating_add(1));
        let drawn = gs::vecs(gs::integers::<i8>().min_value(-9).max_value(8));
        let flat = tc.draw(drawn.min_size(cells).max_size(cells));
        let to_point = |p: &[i8]| p.iter().map(|c| f64::from(*c) + 0.5).collect::<Vec<_>>();
        let mut points = flat.chunks(dimension).map(to_point);
        let query = points.next().expect("query");
        let label = |(i, p): (usize, Vec<f64>)| VE::new(format!("v{i:02}"), p);
        let entries: Vec<VE> = points.enumerate().rev().map(label).collect();
        let square = |v: &[f64]| v.iter().map(|x| x * x).sum::<f64>();
        let dot = |v: &[f64]| v.iter().zip(&query).map(|(a, b)| a * b).sum::<f64>();
        let cos = |v: &[f64]| 1.0 - dot(v) / (square(v) * square(&query)).sqrt();
        let l2 = |v: &[f64]| (square(v) - 2.0 * dot(v) + square(&query)).sqrt();
        let reference = |e: &VE| [l2(&e.values), cos(&e.values)][usize::from(cosine)];
        let mut expected: Vec<_> = entries.iter().map(|e| (reference(e), &*e.id)).collect();
        expected.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(b.1)));
        let metric = [DM::L2, DM::Cosine][usize::from(cosine)];
        let full = VectorIndex::build(&entries, metric, QM::FullPrecision).expect("full");
        let hits = full.search_exact(&query, k).expect("exact");
        assert_eq!(hits.len(), k.min(count));
        let found = |id: &str| reference(entries.iter().find(|e| e.id == id).expect("hit"));
        for (hit, (bound, id)) in hits.iter().zip(&expected) {
            let (a, b) = ((hit.distance - bound).abs(), (bound - found(&hit.id)).abs());
            assert!((cosine || hit.id == *id) && a < 1e-9 && b < 1e-9);
        }
        let quant = VectorIndex::build(&entries, metric, QM::ScalarI8).expect("quantized");
        let ann = quant.search_ann(&query, k, count).expect("ann");
        assert_eq!(ann, quant.search_exact(&query, k).expect("exact"));
        let per_vector = [dimension.saturating_mul(8), dimension.saturating_add(8)];
        let bytes = [&full, &quant].map(VectorIndex::storage_bytes_estimate);
        assert_eq!(bytes, per_vector.map(|b| b.saturating_mul(count)));
    })
    .run();
}
