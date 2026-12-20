#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    missing_docs,
    reason = "integration-test crate"
)]

use crate::hegel_support::{TestCase, cases, draw};
use std::collections::BTreeMap;

use norn_cell::reactive::{DecodeBudget, ReactiveLimits};
use norn_cell::test_door::TestCommit as _;
use norn_cell::{
    CellError, CommitBatch, FactWriteRow, HistoricalEvidence, HostStore, KnowledgeCutoff,
    MAIN_WORLD, Model, StoreOptions,
};
use norn_ir::{ObjectTypeDef, ResourceLimitProfile, RuntimeValue as Value};
use norn_kernel::LogicalTime;
use serde_json::{Value as Json, json};

use super::builders::{delete_row, put_row};

fn runtime(v: Json) -> Value {
    Value::from_json(v).expect("rv")
}
fn model() -> Model {
    let defs: Vec<ObjectTypeDef> = serde_json::from_value(json!([
        {"name":"hist.Item","properties":[{"id":"value","type":{"kind":"text"}}]}
    ]))
    .expect("defs");
    Model::from_definitions(&defs, &[]).expect("model")
}
fn limits() -> ReactiveLimits {
    ReactiveLimits::from_profile(&ResourceLimitProfile::norn_limits_v1())
}
fn item(v: &str) -> FactWriteRow {
    put_row(
        "hist.Item",
        "a",
        BTreeMap::from([("value".into(), Value::from(v))]),
    )
}
fn batch(t: u64, writes: Vec<FactWriteRow>) -> CommitBatch {
    super::builders::writes_batch("org/dev", t, writes)
}

#[hegel::test(cases(4))]
fn historical_receipts_cutoff_and_tamper_refusals_hold(tc: TestCase) {
    check_receipts(draw(&tc, 2u64..6));
}

#[test]
fn reopen_refuses_a_changed_snapshot_commitment() {
    check_receipts(2);
}

fn check_receipts(n: u64) {
    let dir = tempfile::tempdir().expect("dir");
    let path = dir.path().join("cell.sqlite");
    let mut store = HostStore::open(&path, model(), StoreOptions::default()).expect("open");
    let mut commits = Vec::new();
    for i in 1..=n {
        let out = store
            .commit(&batch(i.saturating_mul(10), vec![item(&format!("v{i}"))]))
            .expect("c");
        commits.push(out.receipt().body.commit_seq);
    }
    let del = store
        .commit(&batch(
            n.saturating_mul(10).saturating_add(10),
            vec![delete_row("hist.Item", "a")],
        ))
        .expect("del");
    let del_seq = del.receipt().body.commit_seq;

    norn_cell::history::reset_proven_snapshot_count();
    for (idx, &seq) in commits.iter().enumerate() {
        let v = u64::try_from(idx).expect("idx").saturating_add(1);
        let cutoff = KnowledgeCutoff {
            recorded_at: LogicalTime::from_millis(v.saturating_mul(10)),
            frontier: seq,
        };
        let HistoricalEvidence::Found(ev) = store
            .read()
            .fact_evidence_known_at_with_budget(
                MAIN_WORLD,
                "hist.Item",
                "a",
                cutoff,
                &mut DecodeBudget::new(&limits()),
            )
            .expect("hist")
        else {
            panic!("expected historical evidence");
        };
        let vals = ev.snapshot().values.as_ref().expect("live values");
        assert_eq!(vals.get("value"), Some(&Value::from(format!("v{v}"))));
    }
    assert!(norn_cell::history::proven_snapshot_count() >= 1);
    let HistoricalEvidence::Found(after_del) = store
        .read()
        .fact_evidence_known_at_with_budget(
            MAIN_WORLD,
            "hist.Item",
            "a",
            KnowledgeCutoff {
                recorded_at: LogicalTime::from_millis(1_000),
                frontier: del_seq,
            },
            &mut DecodeBudget::new(&limits()),
        )
        .expect("after del")
    else {
        panic!("expected tombstone evidence");
    };
    assert!(after_del.snapshot().values.is_none());

    let mut body = store
        .read()
        .receipt_at(1)
        .expect("read")
        .expect("first")
        .body;
    let digest = body
        .written
        .first_mut()
        .expect("written")
        .snapshot_sha256
        .as_mut()
        .expect("commitment");
    let other = if digest.starts_with('0') { "1" } else { "0" };
    digest.replace_range(..1, other);
    let tampered = serde_json::to_string(&body).expect("valid receipt body");
    drop(store);
    let raw = rusqlite::Connection::open(&path).expect("raw");
    assert_eq!(
        raw.execute(
            "UPDATE _norn_receipt SET receipt = ?1 WHERE commit_seq = 1",
            [tampered],
        )
        .expect("tamper"),
        1,
    );
    drop(raw);
    assert!(matches!(
        HostStore::open(&path, model(), StoreOptions::default()),
        Err(CellError::LedgerCorrupt { .. })
    ));
}

#[test]
fn opaque_events_are_masked_without_forging_fact_proofs() {
    let mut store = HostStore::open_in_memory(model()).expect("mem");
    let b = CommitBatch {
        events: vec![runtime(json!({"type":"opaque.event","secret":"hidden"}))],
        writes: vec![item("v1")],
        ..super::builders::writes_batch("org/dev", 1, vec![])
    };
    let out = store.commit(&b).expect("commit");
    let rec = store
        .export_record(out.receipt().body.commit_seq)
        .expect("exp")
        .expect("rec");
    assert_eq!(rec.receipt.body.commit_seq, 1);
    assert!(store.read().verify_ledger().is_ok());
}
