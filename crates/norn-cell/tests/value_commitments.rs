#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    missing_docs,
    reason = "integration-test assertions"
)]

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use norn_cell::engine::NativeEngine;
use norn_cell::export::ExportRecord;
use norn_cell::reactive::{BudgetedRead, DecodeBudget, ReactiveLimits};
use norn_cell::test_door::TestCommit as _;
use norn_cell::{
    CellError, CellStore, CommitBatch, Consumption, EffectRow, FactWriteRow, HistoricalEvidence,
    KnowledgeCutoff, LedgerHead, MAIN_WORLD, Model, OutboxCommand, StoreOptions,
};
use norn_ir::{
    DataQualityFinding, DataQualityFindingStatus, DataQualityOutcome, DataQualityRuleRef,
    DataQualitySeverity, DataQualitySubject, FactChange, ObjectTypeName, PropertyId,
    ResourceLimitProfile, RuntimeValue as Value, TransitionId, UtcTimestamp,
};
use norn_kernel::{FactExpectation, FactKey, FactVersion, LogicalTime};
use norn_testkit::proptest::prelude::*;
use serde_json::{Value as Json, json};

use super::builders::{delete_row, put_row};

type Store = CellStore<NativeEngine>;
type Commit = norn_cell::CommitOutcome;
type Labels = Option<BTreeSet<String>>;
type HistoricalRead = Result<BudgetedRead, CellError>;
const ITEM: &str = "proof.Item";
const INPUT: &str = "proof.Input";
const ITEM_KEY: &str = "item";
const CLASSIFIED: &str = "unrelated classified scalar";

fn runtime(v: Json) -> Value {
    Value::from_json(v).expect("rt")
}
fn runtime_json(s: &str) -> Value {
    runtime(serde_json::from_str(s).expect("j"))
}
fn model() -> Model {
    let defs: Vec<_> = serde_json::from_str::<Vec<Json>>(r#"[
        {"name":"proof.Item","properties":[{"id":"value","type":{"kind":"text"}}]},
        {"name":"proof.Input","properties":[{"id":"value","type":{"kind":"text"},"markings":["pii.contact"]}]},
        {"name":"proof.Empty","properties":[]},
        {"name":"proof.Child","extends":"proof.Item"},
        {"name":"proof.Observed","properties":[{"id":"observationJson","type":{"kind":"text"}}]},
        {"name":"proof.Defaulted","properties":[{"id":"value","type":{"kind":"text"}},{"id":"optional","type":{"kind":"text"},"constraints":{"nullable":true}},{"id":"defaulted","type":{"kind":"text"},"default":"declared"}]},
        {"name":"proof.State","properties":[{"id":"status","type":{"kind":"enum","values":[{"value":"draft"},{"value":"approved"}]}}],"lifecycles":[{"property":"status","initial":["draft"],"terminal":["approved"],"transitions":[{"id":"approve","from":["draft"],"to":"approved"}]}]},
        {"name":"proof.Number","properties":[{"id":"value","type":{"kind":"integer"}}]},
        {"name":"proof.PrivateEmpty","properties":[],"markings":["pii.contact"]},
        {"name":"norn.RuleRun","properties":[{"id":"outcome","type":{"kind":"text"}},{"id":"triggerSeq","type":{"kind":"integer"}},{"id":"detail","type":{"kind":"json-ext"}}]}
    ]"#).expect("j").into_iter().map(|v| serde_json::from_value(v).expect("d")).collect();
    Model::from_definitions(&defs, &[]).expect("m")
}
fn mem() -> Store {
    CellStore::open_in_memory(model()).expect("s")
}
fn disk(p: &Path) -> Store {
    CellStore::open(p, model(), StoreOptions::default()).expect("s")
}
fn limits() -> ReactiveLimits {
    ReactiveLimits::from_profile(&ResourceLimitProfile::norn_limits_v1())
}
fn cutoff(ms: u64, f: u64) -> KnowledgeCutoff {
    KnowledgeCutoff {
        recorded_at: LogicalTime::from_millis(ms),
        frontier: f,
    }
}
fn batch(writes: Vec<FactWriteRow>) -> CommitBatch {
    super::builders::writes_batch("org/dev", 0, writes)
}
fn timed_batch(t: u64, w: Vec<FactWriteRow>) -> CommitBatch {
    CommitBatch {
        logical_time: t,
        ..batch(w)
    }
}
fn event_batch(e: Vec<Value>, w: Vec<FactWriteRow>) -> CommitBatch {
    CommitBatch {
        events: e,
        ..batch(w)
    }
}
fn fact_batch(
    facts: Vec<FactChange>,
    reads: Vec<FactExpectation>,
    events: Vec<Value>,
) -> CommitBatch {
    CommitBatch {
        facts,
        marking_reads: reads,
        events,
        ..batch(vec![])
    }
}
fn put(ty: &str, k: &str, v: &str) -> FactWriteRow {
    text_fields(ty, k, "value", v)
}
#[track_caller]
fn commit(store: &mut Store, batch: &CommitBatch) -> Commit {
    store.commit(batch).expect("commit")
}

#[track_caller]
fn write(store: &mut Store, writes: Vec<FactWriteRow>) -> Commit {
    commit(store, &batch(writes))
}

#[track_caller]
fn record(store: &mut Store, event: Value, writes: Vec<FactWriteRow>) -> Commit {
    commit(store, &event_batch(vec![event], writes))
}

#[track_caller]
fn write_at(store: &mut Store, time: u64, row: FactWriteRow) -> Commit {
    commit(store, &timed_batch(time, vec![row]))
}

fn text_fields(ty: &str, key: &str, field: &str, value: &str) -> FactWriteRow {
    put_row(
        ty,
        key,
        BTreeMap::from([(field.into(), Value::from(value))]),
    )
}

fn item(value: &str) -> FactWriteRow {
    put(ITEM, ITEM_KEY, value)
}

fn input(value: &str) -> FactWriteRow {
    put(INPUT, "input", value)
}

fn item_delete() -> FactWriteRow {
    delete_row(ITEM, ITEM_KEY)
}

fn put_item(store: &mut Store, value: &str) -> Commit {
    write(store, vec![item(value)])
}
fn set_v(ty: &str, k: &str, v: Value) -> FactChange {
    FactChange::Set {
        object_type: ObjectTypeName(ty.into()),
        key: k.into(),
        property: PropertyId("value".into()),
        value: v,
    }
}
fn delete_fact(ty: &str, k: &str) -> FactChange {
    FactChange::Delete {
        object_type: ObjectTypeName(ty.into()),
        key: k.into(),
    }
}
fn modified(before: &str, after: &str) -> Value {
    runtime(json!({
        "op": "modified", "key": {"objectType": ITEM, "key": "item"},
        "beforeVersion": 1, "afterVersion": 2, "before": {"value": before},
        "after": {"value": after}, "changedProperties": ["value"]
    }))
}

fn fact_event(op: &str, v: &str) -> Value {
    match op {
        "created" => runtime(
            json!({"op":"created","key":{"objectType":ITEM,"key":"item"},"values":{"value":v}}),
        ),
        "set" => runtime(
            json!({"op":"set","key":{"objectType":ITEM,"key":"item"},"property":"value","value":v}),
        ),
        _ => modified("one", v),
    }
}
fn observed_event(obs: bool, ev: Value) -> Value {
    if obs {
        runtime(json!({"op":"observed_fact","event":ev}))
    } else {
        ev
    }
}
fn unproven<T>(r: &Result<T, CellError>) -> bool {
    matches!(r, Err(CellError::HistoricalValueUnproven(_)))
}
fn execute_sql(p: &Path, q: &str, ps: impl rusqlite::Params) {
    rusqlite::Connection::open(p)
        .expect("db")
        .execute(q, ps)
        .expect("sql");
}
fn try_replay(rs: &[ExportRecord], h: &str) -> Result<Store, CellError> {
    CellStore::rebuild_export_history(NativeEngine::open_in_memory()?, rs, h)
}
fn replay(s: &Store, n: u64) -> Store {
    let rs: Vec<_> = (1..=n)
        .map(|i| s.export_record(i).expect("e").expect("r"))
        .collect();
    try_replay(&rs, &rs.last().expect("h").hash().expect("h")).expect("rb")
}
fn history_proofs(s: &Store) -> (Option<Value>, Labels, Labels) {
    let r = s.read();
    let e = r.ledger(0).expect("l").pop().expect("e");
    (
        r.verified_history_event(&e).expect("p"),
        r.fact_event_markings(&e).expect("m"),
        r.ledger_markings(&e).expect("l"),
    )
}
fn assert_masked(s: &Store, ledger: bool) {
    let (event, fact_markings, ledger_markings) = history_proofs(s);
    assert!(
        event.is_none()
            && if ledger {
                ledger_markings.is_none()
            } else {
                fact_markings.is_none()
            }
    );
    let pg = s.read().verified_ledger_page(0, 10).expect("p");
    assert_eq!(pg[0].event, runtime_json(r#"{"masked":true}"#));
    assert!(!serde_json::to_string(&pg).expect("j").contains(CLASSIFIED));
}
fn known_value(
    store: &Store,
    world: &str,
    version: u64,
    time: u64,
    limits: &ReactiveLimits,
) -> HistoricalRead {
    let key = FactKey::new(ITEM, "item");
    store.read().object_at_version_known_at_with_budget(
        world,
        &key,
        version,
        LogicalTime::from_millis(time),
        &mut DecodeBudget::new(limits),
    )
}
fn known_evidence(
    s: &Store,
    t: u64,
    f: u64,
    l: &ReactiveLimits,
) -> Result<HistoricalEvidence, CellError> {
    s.read().fact_evidence_known_at_with_budget(
        MAIN_WORLD,
        ITEM,
        "item",
        cutoff(t, f),
        &mut DecodeBudget::new(l),
    )
}
fn historical_object(s: &Store, v: u64) -> Result<Option<norn_cell::ObjectRecord>, CellError> {
    s.read().object_at_version(MAIN_WORLD, ITEM, "item", v)
}
fn version_receipt(
    s: &Store,
    w: &str,
    ty: &str,
    k: &str,
    v: u64,
) -> Result<norn_cell::Receipt, CellError> {
    s.read().receipt_for_fact_version(w, ty, k, v)
}
fn version_evidence(
    store: &Store,
    world: &str,
    object_type: &str,
    key: &str,
    version: u64,
    limits: &ReactiveLimits,
) -> Result<Option<norn_cell::FactVersionEvidence>, CellError> {
    store.read().fact_version_evidence_with_budget(
        world,
        object_type,
        key,
        version,
        &mut DecodeBudget::new(limits),
    )
}

#[test]
fn materialized_values_and_event_snapshots_survive_restart() {
    let dir = tempfile::tempdir().expect("directory");
    let path = dir.path().join("materialized.sqlite");
    let mut store = disk(&path);
    let writes = ["one", "two"].map(item);
    write(&mut store, writes.into());
    drop(store);
    let store = disk(&path);
    for (version, value) in [(1, "one"), (2, "two")] {
        let row = historical_object(&store, version)
            .expect("proof")
            .expect("value");
        assert_eq!(row.values["value"], Value::from(value));
    }
    let check = |event| store.read().verify_event_snapshots(MAIN_WORLD, &event);
    check(modified("one", "two")).expect("authentic snapshot pair");
    assert!(unproven(&check(modified(CLASSIFIED, "two"))));
    execute_sql(
        &path,
        "UPDATE _norn_fact_values SET snapshot='{}' WHERE version=1",
        [],
    );
    assert!(unproven(&historical_object(&store, 1)));
}

#[test]
fn legacy_format_is_refused_before_snapshot_verification() {
    let dir = tempfile::tempdir().expect("directory");
    let p0 = dir.path().join("leg.sqlite");
    let mut s = disk(&p0);
    put_item(&mut s, "orig");
    drop(s);
    execute_sql(
        &p0,
        "UPDATE _norn_meta SET value='norn.cell.store/7' WHERE key='format'",
        [],
    );
    execute_sql(&p0, "UPDATE _norn_fact_values SET snapshot='invalid'", []);
    assert!(matches!(
        CellStore::open(&p0, model(), StoreOptions::default()).expect_err("leg"),
        CellError::StoreFormat { found, expected } if found == "norn.cell.store/7" && expected == "norn.cell.store/8"
    ));
}

#[test]
fn exact_budget_admits_one_historical_proof() {
    let l = limits();
    let mut s = mem();
    put_item(&mut s, "known");
    let mut bd = DecodeBudget::new(&l);
    s.read()
        .fact_version_evidence_with_budget(MAIN_WORLD, ITEM, "item", 1, &mut bd)
        .expect("p")
        .expect("a");
    let ex = ReactiveLimits {
        max_candidate_bytes_per_commit: l
            .max_candidate_bytes_per_commit
            .checked_sub(bd.remaining_bytes())
            .expect("charged bytes"),
        max_scan: l
            .max_scan
            .checked_sub(bd.remaining_rows())
            .expect("charged rows"),
        ..l
    };
    let mut bd = DecodeBudget::new(&ex);
    let fk = FactKey::new(ITEM, "item");
    let BudgetedRead::Found(rec) = s
        .read()
        .object_at_version_known_at_with_budget(
            MAIN_WORLD,
            &fk,
            1,
            LogicalTime::from_millis(0),
            &mut bd,
        )
        .expect("k")
    else {
        panic!("fit")
    };
    assert!(
        rec.values["value"] == Value::from("known")
            && bd.remaining_bytes() == 0
            && bd.remaining_rows() == 0
    );
}

#[test]
fn recorded_time_bounds_each_incarnation() {
    let l = limits();
    let dir = tempfile::tempdir().expect("directory");
    for latest in [None, Some("corrected")] {
        let path = dir
            .path()
            .join(format!("cutoff-{}.sqlite", latest.is_some()));
        let mut store = disk(&path);
        let write = latest.map_or_else(item_delete, item);
        write_at(&mut store, 100, item("original"));
        write_at(&mut store, 300, write);
        drop(store);
        let store = disk(&path);
        for (version, emitted, value) in [(1, 100, Some("original")), (2, 300, latest)] {
            for cutoff in [99, 100, 200, 299, 300, 400] {
                let read = known_value(&store, MAIN_WORLD, version, cutoff, &l);
                match (cutoff >= emitted, value) {
                    (false, _) => {
                        let error = read.expect_err("future incarnation");
                        assert!(matches!(error, CellError::TemporalLeakage));
                        assert_eq!(error.to_string(), "core.world.temporal_leakage");
                    }
                    (true, None) => assert!(matches!(read, Ok(BudgetedRead::Missing))),
                    (true, Some(value)) => {
                        let BudgetedRead::Found(row) = read.expect("proof") else {
                            panic!("missing incarnation {version}");
                        };
                        assert_eq!(row.values.get("value"), Some(&Value::from(value)));
                        assert_eq!((row.version, row.scope.as_str()), (version, "org/dev"));
                    }
                }
            }
        }
        assert!(unproven(&known_value(&store, "fork", 2, 400, &l)));
        assert!(unproven(&known_value(&store, MAIN_WORLD, 3, 400, &l)));
        assert_eq!(store.export_commit_count().expect("unchanged history"), 2);
    }
}

#[test]
fn historical_receipts_require_the_exact_identity_and_proofs() {
    let l = limits();
    let dir = tempfile::tempdir().expect("directory");
    let p = dir.path().join("r.sqlite");
    let mut s = disk(&p);
    let r1 = write_at(&mut s, 100, item("1"));
    let r2 = write_at(&mut s, 300, item_delete());
    let r3 = write_at(&mut s, 302, put(ITEM, "other", "3"));
    drop(s);
    let s = disk(&p);
    assert_eq!(
        version_receipt(&s, MAIN_WORLD, ITEM, "item", 1).expect("r"),
        *r1.receipt()
    );
    for (w, ty, k, v) in [
        ("w", ITEM, "item", 1),
        (MAIN_WORLD, "proof.Input", "item", 1),
        (MAIN_WORLD, "proof.Child", "item", 1),
        (MAIN_WORLD, ITEM, "m", 1),
        (MAIN_WORLD, ITEM, "item", 0),
        (MAIN_WORLD, ITEM, "item", 3),
    ] {
        assert!(
            version_receipt(&s, w, ty, k, v).is_err()
                && version_evidence(&s, w, ty, k, v, &l).is_err()
        );
    }
    for (bytes, rows) in [(0, 100), (1_000_000, 1)] {
        let bl = ReactiveLimits {
            max_candidate_bytes_per_commit: bytes,
            max_scan: rows,
            ..l
        };
        assert!(
            s.read()
                .receipt_for_fact_version_with_budget(
                    MAIN_WORLD,
                    ITEM,
                    "item",
                    1,
                    &mut DecodeBudget::new(&bl)
                )
                .expect("ok")
                .is_none()
        );
    }
    let mut bd = DecodeBudget::new(&l);
    let got = s
        .read()
        .receipt_for_fact_version_with_budget(MAIN_WORLD, ITEM, "item", 1, &mut bd)
        .expect("ok");
    assert!(
        got == Some(r1.receipt().clone())
            && bd.remaining_bytes() < l.max_candidate_bytes_per_commit
            && bd.remaining_rows() == l.max_scan.checked_sub(2).expect("two proof rows")
    );
    verify_receipt_damage(
        dir.path(),
        &p,
        [r1, r2, r3].map(|out| out.receipt().body.commit_seq),
        &l,
    );
}

fn verify_receipt_damage(
    dir: &Path,
    p: &Path,
    [first, deleted, unrelated]: [u64; 3],
    l: &ReactiveLimits,
) {
    let tiny = ReactiveLimits {
        max_candidate_bytes_per_commit: 0,
        ..*l
    };
    #[rustfmt::skip]
    let mut damage: Vec<_> = [
        (format!("commit_seq={deleted}"), MAIN_WORLD, "item", 1), (format!("commit_seq={unrelated}"), MAIN_WORLD, "item", 1),
        ("commit_seq=0".into(), MAIN_WORLD, "item", 1), ("world='w'".into(), "w", "item", 1),
        ("id='w'".into(), MAIN_WORLD, "w", 1), ("version=9".into(), MAIN_WORLD, "item", 9),
        ("snapshot='{}'".into(), MAIN_WORLD, "item", 1), ("hash='{}'".into(), MAIN_WORLD, "item", 1),
    ].into_iter().map(|(e, w, k, v)| (format!("UPDATE _norn_fact_values SET {e} WHERE id='item' AND version=1"), w, k, v)).collect();
    for c in ["receipt", "receipt_hash", "world"] {
        damage.push((
            format!("UPDATE _norn_receipt SET {c}='{{}}' WHERE commit_seq={first}"),
            MAIN_WORLD,
            "item",
            1,
        ));
    }
    damage.push((
        "DELETE FROM _norn_fact_values WHERE id='item' AND version=2".into(),
        MAIN_WORLD,
        "item",
        2,
    ));
    damage.push((
        format!("DELETE FROM _norn_receipt WHERE commit_seq={first}"),
        MAIN_WORLD,
        "item",
        1,
    ));
    for (i, (q, w, k, v)) in damage.into_iter().enumerate() {
        let cp = dir.join(format!("t{i}.sqlite"));
        std::fs::copy(p, &cp).expect("cp");
        let ts = disk(&cp);
        execute_sql(&cp, &q, []);
        assert!(version_receipt(&ts, w, ITEM, k, v).is_err(), "{q}");
        if q.contains("SET receipt=") {
            assert!(matches!(
                known_value(&ts, MAIN_WORLD, 1, 99, &tiny),
                Ok(BudgetedRead::Exhausted)
            ));
            assert!(matches!(
                known_evidence(&ts, 99, 1, &tiny),
                Ok(HistoricalEvidence::Exhausted)
            ));
            assert!(
                known_value(&ts, MAIN_WORLD, 1, 99, l).is_err()
                    && known_evidence(&ts, 99, 1, l).is_err()
            );
        }
    }

    let frontier = dir.join("frontier.sqlite");
    std::fs::copy(p, &frontier).expect("copy history");
    let store = disk(&frontier);
    execute_sql(
        &frontier,
        "UPDATE _norn_receipt SET receipt_hash='incorrect' WHERE commit_seq=2",
        [],
    );
    assert!(known_evidence(&store, 300, 2, l).is_err());
}

#[test]
fn knowledge_selection_keeps_tombstones_and_refuses_partial_answers() {
    let l = limits();
    let tiny = ReactiveLimits {
        max_candidate_bytes_per_commit: 0,
        ..l
    };
    let mut s = mem();
    for (t, w) in [(10, item("old")), (20, item("corr")), (30, item_delete())] {
        write_at(&mut s, t, w);
    }
    assert!(matches!(
        known_evidence(&s, 9, 3, &l).expect("ok"),
        HistoricalEvidence::Missing
    ));
    assert!(matches!(
        known_evidence(&s, 20, 3, &tiny).expect("ok"),
        HistoricalEvidence::Exhausted
    ));
    for (t, v) in [(10, 1), (19, 1), (20, 2), (30, 3)] {
        let HistoricalEvidence::Found(p) = known_evidence(&s, t, 3, &l).expect("ok") else {
            panic!("m")
        };
        assert!(
            p.snapshot().version == v
                && p.snapshot().values.is_none() == (v == 3)
                && p.receipt().body.logical_time <= t
        );
    }
    let mut partial = false;
    for bytes in (1..16_384).step_by(32) {
        let bl = ReactiveLimits {
            max_candidate_bytes_per_commit: bytes,
            ..l
        };
        let mut bd = DecodeBudget::new(&bl);
        match s
            .read()
            .fact_evidence_known_at_with_budget(MAIN_WORLD, ITEM, "item", cutoff(20, 3), &mut bd)
            .expect("ok")
        {
            HistoricalEvidence::Exhausted => {
                partial |= bd.remaining_rows() <= l.max_scan.saturating_sub(7);
            }
            HistoricalEvidence::Found(p) => assert_eq!(p.snapshot().version, 2),
            HistoricalEvidence::Missing => panic!("lost"),
        }
    }
    assert!(partial);
}

#[test]
fn historical_revision_reproduces_its_prefix_within_budget() {
    let limits = limits();
    let tiny = ReactiveLimits {
        max_candidate_bytes_per_commit: 0,
        ..limits
    };
    let mut r = mem();
    commit(&mut r, &timed_batch(10, vec![]));
    let old = r.verified_head().expect("h");
    commit(
        &mut r,
        &CommitBatch {
            logical_time: 20,
            events: vec![Value::from("later")],
            ..batch(vec![])
        },
    );
    let hr = |f, lm: &ReactiveLimits| {
        r.read()
            .historical_revision_with_budget(cutoff(10, f), &mut DecodeBudget::new(lm))
    };
    assert!(
        hr(1, &limits).expect("1") == Some(old)
            && hr(0, &limits).expect("0") == Some(LedgerHead::genesis())
    );
    assert!(
        hr(1, &tiny).expect("t").is_none()
            && matches!(hr(2, &limits), Err(CellError::TemporalLeakage))
    );
}

#[test]
fn every_written_version_requires_a_receipt_commitment() {
    let dir = tempfile::tempdir().expect("directory");
    let l = limits();
    let pm = dir.path().join("m.sqlite");
    let mut m = disk(&pm);
    let out = write(
        &mut m,
        vec![item("1"), item("2"), item_delete(), item_delete()],
    );
    assert_eq!(out.receipt().body.written.len(), 4);
    for row in &out.receipt().body.written {
        let p = version_evidence(&m, MAIN_WORLD, ITEM, "item", row.version, &l)
            .expect("p")
            .expect("b");
        assert!(
            row.snapshot_sha256.as_deref() == Some(p.snapshot_sha256())
                && p.receipt() == out.receipt()
        );
    }
    drop(m);
    let m = disk(&pm);
    assert!(
        historical_object(&m, 1).expect("1").expect("l").values["value"] == Value::from("1")
            && historical_object(&m, 4).expect("4").is_none()
    );
    let mut rc = out.receipt().clone();
    rc.body.written[0].snapshot_sha256 = None;
    let enc = serde_json::to_string(&rc.body).expect("e");
    rc.hash = norn_ir::canonical::HashProfile::Norn1
        .hash_json(&enc)
        .expect("h");
    execute_sql(
        &pm,
        "UPDATE _norn_receipt SET receipt=?1,receipt_hash=?2",
        rusqlite::params![enc, rc.hash],
    );
    assert!(
        m.read().receipt_at(1).expect("r") == Some(rc)
            && unproven(&historical_object(&m, 1))
            && unproven(&version_receipt(&m, MAIN_WORLD, ITEM, "item", 1))
    );
}

#[test]
fn occurrence_lineage_covers_empty_and_noop_mutations() {
    let pii = Some(BTreeSet::from(["pii.contact".to_owned()]));
    let in_r = FactExpectation {
        key: FactKey::new("proof.Input", "input"),
        expected: FactVersion(1),
    };
    let occ = |s: &Store, ty, k, v| {
        s.read()
            .fact_occurrence_markings(MAIN_WORLD, ty, k, Some(v))
            .expect("o")
    };
    let eff = |s: &Store, ty, k, v, p: &str| {
        s.read()
            .effective_markings(MAIN_WORLD, ty, k, Some(v))
            .expect("e")
            .expect("c")[p]
            .clone()
    };

    let mut s = mem();
    let num = put_row(
        "proof.Number",
        "n",
        BTreeMap::from([("value".into(), Value::from(1_i64))]),
    );
    write(
        &mut s,
        vec![
            input("s"),
            item("same"),
            put_row("proof.PrivateEmpty", "p", BTreeMap::new()),
            num,
        ],
    );
    assert_eq!(occ(&s, "proof.PrivateEmpty", "p", 1), pii);
    for (fact, ty, k, v, chk) in [
        (
            set_v(ITEM, "item", Value::from("same")),
            ITEM,
            "item",
            2,
            true,
        ),
        (
            FactChange::Create {
                object_type: ObjectTypeName("proof.Empty".into()),
                key: "e".into(),
                values: BTreeMap::new(),
            },
            "proof.Empty",
            "e",
            1,
            false,
        ),
        (
            delete_fact("proof.Empty", "e"),
            "proof.Empty",
            "e",
            2,
            false,
        ),
        (
            set_v("proof.Number", "n", Value::from("1")),
            "proof.Number",
            "n",
            2,
            true,
        ),
    ] {
        commit(&mut s, &fact_batch(vec![fact], vec![in_r.clone()], vec![]));
        assert!(occ(&s, ty, k, v) == pii && (!chk || eff(&s, ty, k, v, "value").is_empty()));
    }
    for is_set in [false, true] {
        let mut s = mem();
        write(&mut s, vec![input("s"), item("same")]);
        let (ws, fs) = if is_set {
            (vec![], vec![set_v(ITEM, "item", Value::from("same"))])
        } else {
            (vec![item("same")], vec![])
        };
        let req = CommitBatch {
            writes: ws,
            facts: fs,
            marking_reads: vec![in_r.clone()],
            marking_occurrence_reads: Some(vec![]),
            ..batch(vec![])
        };
        commit(&mut s, &req);
        assert!(occ(&s, ITEM, "item", 2) == pii && occ(&replay(&s, 2), ITEM, "item", 2) == pii);
    }
    let mut s = mem();
    write(&mut s, vec![input("s"), item("same")]);
    let before = s.read().dump().expect("d");
    let request = CommitBatch {
        marking_value_reads: vec![in_r],
        ..batch(vec![item("same")])
    };
    assert!(unproven(&s.commit(&request)));
    assert_eq!(before, s.read().dump().expect("after refusal"));
}

#[test]
fn authenticated_triggers_do_not_authorize_unrelated_rule_detail() {
    let eff = |store: &Store, key| {
        store
            .read()
            .effective_markings(MAIN_WORLD, "norn.RuleRun", key, Some(1))
            .expect("markings")
            .expect("rule run")
    };
    let mut s = mem();
    let trig = fact_event("created", "public");
    record(&mut s, trig.clone(), vec![item("public")]);
    let rule = |k: &str, ev: Value| {
        let det = runtime(json!({"inputs":{"event":ev,"unrelated":CLASSIFIED},"explanation":"x"}));
        put_row(
            "norn.RuleRun",
            k,
            BTreeMap::from([
                ("outcome".into(), Value::from("d")),
                ("triggerSeq".into(), Value::from(1_i64)),
                ("detail".into(), det),
            ]),
        )
    };
    commit(
        &mut s,
        &CommitBatch {
            marking_events: vec![1],
            ..batch(vec![
                rule("real", trig),
                rule("forged", runtime_json(r#"{"secret":"x"}"#)),
            ])
        },
    );
    for k in ["real", "forged"] {
        assert_eq!(eff(&s, k)["detail"], ["norn.unknown-lineage"]);
    }
}

#[test]
fn replay_requires_complete_envelopes_and_authentic_event_snapshots() {
    let dir = tempfile::tempdir().expect("d");
    let pe = dir.path().join("env.sqlite");
    let mut s = disk(&pe);
    put_item(&mut s, "one");
    record(&mut s, fact_event("modified", "two"), vec![item("two")]);
    assert!(
        s.read()
            .verify_event_snapshots(MAIN_WORLD, &fact_event("modified", "two"))
            .is_ok()
    );
    assert!(unproven(&s.read().verify_event_snapshots(
        MAIN_WORLD,
        &fact_event("modified", CLASSIFIED)
    )));
    let mut recs: Vec<_> = (1..=2)
        .map(|i| s.export_record(i).expect("e").expect("r"))
        .collect();
    let head = recs[1].hash().expect("h");
    for ver in 2..=6 {
        let mut leg = recs.clone();
        leg[0].store_format = format!("norn.cell.store/{ver}");
        assert!(unproven(&try_replay(&leg, &head)));
    }
    assert!(
        historical_object(&try_replay(&recs, &head).expect("ok"), 1)
            .expect("1")
            .expect("l")
            .values["value"]
            == Value::from("one")
            && unproven(&try_replay(&recs[..1], &head))
    );
    recs[0].initial_model = None;
    assert!(unproven(&try_replay(&recs, &head)));
    let mut rec = s.export_record(2).expect("e").expect("r");
    rec.entries[0]
        .event
        .as_object_mut()
        .expect("o")
        .insert("after".into(), runtime(json!({"value":CLASSIFIED})));
    execute_sql(
        &pe,
        "UPDATE _norn_export_journal SET hash=?1,record=?2 WHERE commit_seq=2",
        [
            rec.hash().expect("h"),
            serde_json::to_string(&rec).expect("j"),
        ],
    );
    assert!(unproven(&s.export_record(2)));
}

#[test]
fn scope_binds_live_versions_and_tombstones() {
    let mut s = mem();
    put_item(&mut s, "one");
    let wrong = CommitBatch {
        scope: "other/dev".into(),
        ..batch(vec![item("two")])
    };
    assert!(unproven(&s.commit(&wrong)));
    assert_eq!(s.export_commit_count().expect("head"), 1);
    put_item(&mut s, "two");
    commit(
        &mut s,
        &fact_batch(vec![delete_fact(ITEM, "item")], vec![], vec![]),
    );
    assert!(
        historical_object(&s, 1).expect("1").expect("l").scope == "org/dev"
            && historical_object(&s, 3).expect("t").is_none()
    );
    assert!(s.commit(&wrong).is_err());
    assert_eq!(
        s.read().dump().expect("store"),
        replay(&s, 3).read().dump().expect("replay")
    );
    let mut bc = mem();
    bc.bind("scope", "org/dev").expect("b");
    let before = bc.read().dump().expect("b");
    for w in [put(ITEM, "new", "v"), delete_row(ITEM, "absent")] {
        let err = bc
            .commit(&CommitBatch {
                scope: "other/dev".into(),
                ..batch(vec![w])
            })
            .expect_err("b");
        assert!(
            matches!(err, CellError::BindingMismatch { key, expected, found } if key == "scope" && expected == "other/dev" && found == "org/dev")
        );
        assert_eq!(before, bc.read().dump().expect("a"));
    }
    write(&mut bc, vec![delete_row(ITEM, "absent")]);
    assert!(
        bc.read()
            .object_at_version(MAIN_WORLD, ITEM, "absent", 1)
            .expect("p")
            .is_none()
    );
}

#[test]
fn fact_event_proofs_refuse_substitution_and_duplicate_disclosure() {
    for op in ["created", "set", "modified"] {
        for obs in [false, true] {
            let mut s = mem();
            if op != "created" {
                put_item(&mut s, "one");
            }
            let before = s.read().dump().expect("b");
            let forged = observed_event(obs, fact_event(op, CLASSIFIED));
            let out = s.commit(&event_batch(vec![forged.clone()], vec![item("two")]));
            if matches!(op, "created" | "modified") {
                assert!(unproven(&out));
                assert_eq!(before, s.read().dump().expect("after refusal"));
                assert!(unproven(&historical_object(
                    &s,
                    if op == "created" { 1 } else { 2 }
                )));
            } else {
                out.expect("ok");
                assert!(history_proofs(&s).0.is_none() && history_proofs(&s).1.is_none());
            }
            let before = s.read().dump().expect("before duplicate");
            let ev = fact_event(op, "two");
            assert!(unproven(&s.commit(&event_batch(
                vec![ev.clone(), observed_event(true, ev.clone())],
                vec![item("two")]
            ))));
            assert_eq!(s.read().dump().expect("after duplicate refusal"), before);
            record(&mut s, observed_event(obs, ev), vec![item("two")]);
            let r = s.read();
            let mut e = r.ledger(0).expect("l").pop().expect("e");
            assert!(r.verified_history_event(&e).expect("p").is_some());
            e.event = forged;
            assert!(
                r.verified_history_event(&e).expect("p").is_none()
                    && r.fact_event_markings(&e).expect("m").is_none()
            );
        }
    }
}

#[test]
fn replay_authenticates_the_payload_of_a_created_or_set_event() {
    for op in ["created", "set"] {
        let mut store = mem();
        if op == "set" {
            put_item(&mut store, "one");
        }
        record(&mut store, fact_event(op, "two"), vec![item("two")]);
        let count = store.export_commit_count().expect("commit count");
        let mut records: Vec<_> = (1..=count)
            .map(|seq| store.export_record(seq).expect("export").expect("record"))
            .collect();
        let last = records.last_mut().expect("event record");
        let forged = fact_event(op, CLASSIFIED);
        last.entries[0].event = forged.clone();
        last.batch.events[0] = forged;
        let head = last.hash().expect("recomputed envelope hash");
        assert!(unproven(&try_replay(&records, &head)));
    }
}

#[test]
fn creation_proofs_require_the_original_writer_contract_and_absence() {
    for obs in [false, true] {
        let mut s = mem();
        let ev = observed_event(
            obs,
            runtime_json(
                r#"{"op":"created","key":{"objectType":"proof.Defaulted","key":"item"},"values":{"value":"public"}}"#,
            ),
        );
        record(
            &mut s,
            ev.clone(),
            vec![put("proof.Defaulted", "item", "public")],
        );
        let r = s.read();
        let mut e = r.ledger(0).expect("l").pop().expect("e");
        assert!(
            r.verified_history_event(&e).expect("p") == Some(ev)
                && r.fact_event_markings(&e).expect("m") == Some(BTreeSet::default())
        );
        for prop in ["value", "optional", "defaulted", "undeclared"] {
            let mut f = e.event.clone();
            let nat = if obs {
                f.as_object_mut().expect("w").get_mut("event").expect("n")
            } else {
                &mut f
            };
            nat.as_object_mut()
                .expect("n")
                .get_mut("values")
                .expect("v")
                .as_object_mut()
                .expect("v")
                .insert(prop.into(), CLASSIFIED.into());
            let saved = std::mem::replace(&mut e.event, f);
            assert!(
                r.verified_history_event(&e).expect("p").is_none()
                    && r.fact_event_markings(&e).expect("m").is_none()
            );
            e.event = saved;
        }
        let mut s = mem();
        put_item(&mut s, "one");
        for v in ["one", "two"] {
            let before = s.read().dump().expect("before invalid creation");
            assert!(unproven(&s.commit(&event_batch(
                vec![observed_event(obs, fact_event("created", v))],
                vec![item(v)]
            ))));
            assert_eq!(s.read().dump().expect("after creation refusal"), before);
        }
        write(&mut s, vec![item_delete()]);
        record(&mut s, fact_event("created", "two"), vec![item("two")]);
        assert!(history_proofs(&replay(&s, 3)).0.is_some());
    }
}

#[test]
fn history_masks_opaque_payload_kinds() {
    let opaques: Vec<Json> = serde_json::from_str(&format!(r#"[
        {{"type":"command.result","message":"{CLASSIFIED}"}},
        {{"op":"command_enqueued","commandId":"c","generation":1,"idempotencyKey":"c","actionCall":"a","payload":{{"message":"{CLASSIFIED}"}}}},
        {{"op":"naming_series_allocated","key":{{"objectType":"proof.Item","key":"item"}},"counter":{{"objectType":"proof.Item","key":"item"}},"pattern":"{CLASSIFIED}","timezone":"Etc/UTC","epochMillis":0,"tzdbVersion":"2026b","scope":{{}},"period":"","value":1,"resetPolicy":"never","gapPolicy":"gapless_within_commit"}},
        {{"op":"naming_series_counter_seeded","counter":{{"objectType":"proof.Item","key":"item"}},"objectType":"proof.Item","keyName":"value","scope":{{"value":"{CLASSIFIED}"}},"period":"","current":1}},
        {{"op":"transitioned","key":{{"objectType":"proof.Item","key":"item"}},"lifecycle":"value","transition":"change","from":"{CLASSIFIED}","to":"public"}},
        {{"op":"invariant_refused","key":{{"objectType":"proof.Item","key":"item"}},"owner":{{"kind":"object","name":"proof.Item"}},"id":"c","message":"{CLASSIFIED}","outcome":{{"kind":"not_satisfied"}},"attemptId":"a"}},
        {{"op":"observed_transition","key":{{"objectType":"proof.Item","key":"item"}},"property":"value","transition":"change","from":"{CLASSIFIED}","to":"public"}},
        {{"op":"observed_deleted","key":{{"objectType":"proof.Item","key":"item"}},"tombstoned":false,"provenance":{{"source":{{"system":"public","record":"{CLASSIFIED}"}}}}}},
        {{"type":"observation.recorded","payload":{{"message":"{CLASSIFIED}"}}}}
    ]"#)).expect("j");
    for (i, pl) in opaques.into_iter().enumerate() {
        let mut s = mem();
        record(&mut s, runtime(pl), vec![item("p")]);
        assert_masked(&s, i == 0);
    }
}

#[test]
fn seed_summaries_require_the_ordered_creations_of_their_receipt() {
    let pii = Some(BTreeSet::from(["pii.contact".to_owned()]));
    let mut s = mem();
    let sum = runtime_json(
        r#"{"type":"seed.loaded","objects":[{"objectType":"proof.Item","key":"pub"},{"objectType":"proof.Input","key":"priv"}]}"#,
    );
    let mut ev = sum.clone();
    ev.as_object_mut()
        .expect("o")
        .insert("message".into(), Value::from("unproven"));
    record(
        &mut s,
        ev,
        vec![put(ITEM, "pub", "p"), put("proof.Input", "priv", "s")],
    );
    for cur in [&s, &replay(&s, 1)] {
        assert!(history_proofs(cur).0 == Some(sum.clone()) && history_proofs(cur).2 == pii);
    }
    for (pl, key, ok_r) in [
        (r#"{"note":"ok"}"#, "item", true),
        (
            r#"{"world":"w","rootType":"proof.Item","objectType":"proof.Item","lineage":["proof.Item"],"modelHash":"u","key":"u","scope":"org/dev","version":99,"values":{"value":"f"}}"#,
            "u",
            false,
        ),
    ] {
        let mut s = mem();
        let sm = runtime(
            json!({"type":"seed.loaded","objects":[{"objectType":"proof.Observed","key":"src"},{"objectType":ITEM,"key":key}]}),
        );
        let obs = put_row(
            "proof.Observed",
            "src",
            BTreeMap::from([("observationJson".into(), Value::from(pl))]),
        );
        record(&mut s, sm.clone(), vec![obs, item("v")]);
        assert_eq!(history_proofs(&s).0, ok_r.then_some(sm));
    }
    let bad: Vec<Json> = serde_json::from_str(r#"[
        [{"objectType":"proof.Item","key":"u"},{"objectType":"proof.Item","key":"2"}],
        [{"objectType":"proof.Input","key":"1"},{"objectType":"proof.Item","key":"2"}],
        [{"objectType":"proof.Item","key":"1"}],[{"objectType":"proof.Item","key":"1"},{"objectType":"proof.Item","key":"1"}],
        [{"objectType":"proof.Item","key":"2"},{"objectType":"proof.Item","key":"1"}],
        [{"objectType":"proof.Item","key":"1","message":"x"},{"objectType":"proof.Item","key":"2"}],
        [],"bad",null
    ]"#).expect("j");
    for objs in bad {
        let mut s = mem();
        record(
            &mut s,
            runtime(json!({"type":"seed.loaded","objects":objs})),
            vec![put(ITEM, "1", "a"), put(ITEM, "2", "b")],
        );
        assert!(history_proofs(&s).0.is_none() && history_proofs(&s).2.is_none());
    }
    for upd in [false, true] {
        let mut s = mem();
        put_item(&mut s, "o");
        record(
            &mut s,
            runtime_json(
                r#"{"type":"seed.loaded","objects":[{"objectType":"proof.Item","key":"item"}]}"#,
            ),
            if upd { vec![item("u")] } else { vec![] },
        );
        assert!(history_proofs(&s).0.is_none());
    }
    let mut s = mem();
    record(
        &mut s,
        runtime_json(
            r#"{"type":"seed.loaded","objects":[{"objectType":"proof.Item","key":"lg"}]}"#,
        ),
        vec![put(ITEM, "lg", &"x".repeat(1024 * 1024))],
    );
    assert!(history_proofs(&s).0.is_none());
}

#[test]
fn history_masks_unproven_findings_and_consumed_payloads() {
    let ts = UtcTimestamp("2026-10-08T00:00:00Z".into());
    let f = DataQualityFinding::v2(
        DataQualityRuleRef::Builtin {
            id: "u".into(),
            version: "1".into(),
        },
        vec![DataQualitySubject::new(ObjectTypeName(ITEM.into()), "item")],
        DataQualitySeverity::Error,
        CLASSIFIED,
        DataQualityOutcome::NotSatisfied,
        vec![],
        ts.clone(),
        ts,
        DataQualityFindingStatus::Open,
    )
    .expect("f");
    let mut s = mem();
    record(
        &mut s,
        norn_ir::runtime_object! { "op" => "data_quality_finding", "fact" => norn_ir::runtime::encode(&f).expect("e") },
        vec![item("p")],
    );
    for cur in [&s, &replay(&s, 1)] {
        assert_masked(cur, true);
    }
    let mut s = mem();
    s.inject(
        "obs",
        &runtime(json!({"input":{"message":CLASSIFIED,"markings":["pii.contact"]}})),
    )
    .expect("i");
    commit(
        &mut s,
        &CommitBatch {
            consumes: Some(Consumption::Observation {
                observation_id: "obs".into(),
            }),
            events: vec![runtime(
                json!({"type":"observation.recorded","payload":{"message":CLASSIFIED}}),
            )],
            ..batch(vec![item("p")])
        },
    );
    for cur in [&s, &replay(&s, 1)] {
        assert_masked(cur, true);
    }
    let mut s = mem();
    let cmd = OutboxCommand {
        command_id: "c".into(),
        generation: 1,
        idempotency_key: "c".into(),
        deadline: None,
        command: runtime_json(r#"{"payload":"p"}"#),
    };
    commit(
        &mut s,
        &CommitBatch {
            effects: vec![EffectRow::Enqueue { command: cmd }],
            ..batch(vec![])
        },
    );
    s.record_performed(
        "c",
        1,
        &runtime(json!({"input":{"message":CLASSIFIED,"markings":["pii.contact"]}})),
    )
    .expect("r");
    let res_ev = runtime(
        json!({"type":"command.result","commandId":"c","generation":1,"result":{"message":CLASSIFIED,"markings":["pii.contact"]}}),
    );
    commit(
        &mut s,
        &CommitBatch {
            consumes: Some(Consumption::Result {
                command_id: "c".into(),
                generation: 1,
            }),
            events: vec![res_ev],
            ..batch(vec![item("p")])
        },
    );
    for cur in [&s, &replay(&s, 2)] {
        let ev = history_proofs(cur).0.expect("t");
        let pg =
            serde_json::to_string(&cur.read().verified_ledger_page(0, 10).expect("p")).expect("j");
        assert!(
            ev.get("commandId").and_then(Value::as_str) == Some("c")
                && ev.get("result").is_none()
                && !pg.contains(CLASSIFIED)
        );
    }
}

#[test]
fn transition_and_deletion_proofs_require_adjacent_mutations() {
    let mut s = mem();
    write(
        &mut s,
        vec![put_row(
            "proof.State",
            "st",
            BTreeMap::from([("status".into(), Value::from("draft"))]),
        )],
    );
    let tr = runtime_json(
        r#"{"op":"transitioned","key":{"objectType":"proof.State","key":"st"},"lifecycle":"status","transition":"approve","from":"draft","to":"approved"}"#,
    );
    let tf = FactChange::Transition {
        object_type: ObjectTypeName("proof.State".into()),
        key: "st".into(),
        lifecycle: PropertyId("status".into()),
        transition: TransitionId("approve".into()),
    };
    commit(&mut s, &fact_batch(vec![tf], vec![], vec![tr.clone()]));
    let r = s.read();
    let mut auth = r
        .ledger_page(0, 10)
        .expect("history page")
        .pop()
        .expect("event");
    assert!(r.verified_history_event(&auth).expect("p").is_some());
    auth.event = runtime(
        json!({"op":"transitioned","key":{"objectType":"proof.State","key":"st"},"lifecycle":"status","transition":"approve","from":"x","to":CLASSIFIED}),
    );
    assert!(r.verified_history_event(&auth).expect("p").is_none());
    let app = r
        .object(MAIN_WORLD, "proof.State", "st")
        .expect("o")
        .expect("l");
    for ev in [
        tr,
        runtime_json(
            r#"{"op":"observed_transition","key":{"objectType":"proof.State","key":"st"},"property":"status","transition":"approve","from":"draft","to":"approved"}"#,
        ),
        runtime_json(r#"{"op":"deleted","key":{"objectType":"proof.State","key":"st"}}"#),
    ] {
        record(
            &mut s,
            ev,
            vec![put_row("proof.State", "st", app.values.clone())],
        );
        assert!(history_proofs(&s).0.is_none() && history_proofs(&s).1.is_none());
    }
    commit(
        &mut s,
        &fact_batch(
            vec![delete_fact("proof.State", "st")],
            vec![],
            vec![runtime_json(
                r#"{"op":"deleted","key":{"objectType":"proof.State","key":"st"}}"#,
            )],
        ),
    );
    assert!(history_proofs(&s).0.is_some());
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]
    #[test]
    fn corrections_preserve_the_old_answer(
        original in any::<u64>(),
        corrections in prop::collection::vec(any::<u64>(), 1..8),
        first_time in 0_u64..1_000_000,
        same_clock in any::<bool>(),
    ) {
        let limits = limits();
        let mut store = mem();
        write_at(&mut store, first_time, item(&original.to_string()));
        let select = |store: &Store, at, frontier| match known_evidence(store, at, frontier, &limits) {
            Ok(HistoricalEvidence::Found(proof)) => Ok(proof),
            other => Err(TestCaseError::fail(format!("expected evidence, got {other:?}"))),
        };
        let initial = serde_json::to_vec(&*select(&store, first_time, 1)?).expect("initial evidence");
        for (version, correction) in (2_u64..).zip(corrections) {
            let time = if same_clock { first_time } else {
                first_time.checked_add(version).expect("bounded clock")
            };
            write_at(&mut store, time, item(&correction.to_string()));
            if !same_clock {
                prop_assert!(matches!(
                    known_value(&store, MAIN_WORLD, version, first_time, &limits),
                    Err(CellError::TemporalLeakage)
                ));
            }
            for (recorded, ver, value) in [(first_time, 1, original), (time, version, correction)] {
                let proof = select(&store, recorded, ver)?;
                let read = known_value(&store, MAIN_WORLD, ver, recorded, &limits).expect("known value");
                let BudgetedRead::Found(row) = read else { return Err(TestCaseError::fail("known row missing")) };
                let expected = Value::from(value.to_string());
                prop_assert_eq!(&row.values["value"], &expected);
                prop_assert_eq!(proof.snapshot().version, ver);
                prop_assert_eq!(&proof.snapshot().values.as_ref().expect("live")["value"], &expected);
                if ver == 1 {
                    prop_assert_eq!(&serde_json::to_vec(&*proof).expect("reproduced evidence"), &initial);
                }
            }
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]
    #[test]
    fn snapshot_and_colocated_hash_changes_do_not_replace_receipt_commitments(
        original in any::<u64>(), bit in 0_u32..64, tombstone in any::<bool>(),
    ) {
        let limits = limits();
        let dir = tempfile::tempdir().expect("directory");
        let path = dir.path().join("commitments.sqlite");
        let mut store = disk(&path);
        put_item(&mut store, &original.to_string());
        if tombstone { write(&mut store, vec![item_delete()]); }
        let version = if tombstone { 2 } else { 1 };
        let evidence = |store: &Store| version_evidence(store, MAIN_WORLD, ITEM, ITEM_KEY, version, &limits);
        let proof = evidence(&store).expect("proof").expect("fits");
        prop_assert_eq!(proof.receipt().body.written[0].snapshot_sha256.as_deref(), Some(proof.snapshot_sha256()));
        let mut forged = serde_json::to_value(proof.snapshot()).expect("snapshot");
        forged["values"] = json!({"value": (original ^ (1_u64 << bit)).to_string()});
        let encoded = serde_json::to_string(&forged).expect("encode forged snapshot");
        let digest = norn_ir::canonical::HashProfile::Norn1.hash_json(&encoded).expect("snapshot digest");
        execute_sql(&path, "UPDATE _norn_fact_values SET snapshot=?1,hash=?2 WHERE id='item' AND version=?3",
            rusqlite::params![encoded, digest, i64::try_from(version).expect("version")]);
        prop_assert!(unproven(&historical_object(&store, version)));
        prop_assert!(unproven(&version_receipt(&store, MAIN_WORLD, ITEM, ITEM_KEY, version)));
        prop_assert!(unproven(&known_evidence(&store, u64::MAX, version, &limits)));
        let mut budget = DecodeBudget::new(&limits);
        prop_assert!(unproven(&store.read().object_at_version_with_budget(MAIN_WORLD, ITEM, ITEM_KEY, version, &mut budget)));
        prop_assert!(unproven(&evidence(&store)));
        prop_assert_eq!(store.read().receipt_at(version).expect("receipt"), Some(proof.receipt().clone()));
        drop(store);
        prop_assert!(unproven(&CellStore::open(&path, model(), StoreOptions::default())));
    }
}
