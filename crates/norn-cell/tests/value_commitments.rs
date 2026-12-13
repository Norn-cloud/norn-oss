#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    missing_docs,
    reason = "integration-test assertions"
)]

use crate::hegel_support::{Gen, VecOf, assert_hegel, draw, gs};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use norn_cell::engine::NativeEngine;
use norn_cell::export::ExportRecord;
use norn_cell::reactive::{BudgetedRead, DecodeBudget, ReactiveLimits};
use norn_cell::test_door::TestCommit as _;
use norn_cell::{
    CellError, CommitBatch, Consumption, EffectRow, FactWriteRow, HistoricalEvidence, HostStore,
    KnowledgeCutoff, LedgerHead, MAIN_WORLD, Model, OutboxCommand, StoreOptions,
};
use norn_ir::{
    DataQualityFinding, DataQualityFindingStatus, DataQualityOutcome, DataQualityRuleRef,
    DataQualitySeverity, DataQualitySubject, ObjectTypeName, ResourceLimitProfile,
    RuntimeValue as Value, UtcTimestamp,
};
use norn_kernel::{FactKey, LogicalTime};
use serde_json::{Value as Json, json};

use super::builders::{delete_row, put_row};

type Store = HostStore<NativeEngine>;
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
    HostStore::open_in_memory(model()).expect("s")
}
fn disk(p: &Path) -> Store {
    HostStore::open(p, model(), StoreOptions::default()).expect("s")
}
fn disk_fixture() -> (tempfile::TempDir, std::path::PathBuf, Store) {
    let dir = tempfile::tempdir().expect("directory");
    let path = dir.path().join("cell.sqlite");
    let store = disk(&path);
    (dir, path, store)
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
    HostStore::rebuild_export_history(NativeEngine::open_in_memory()?, rs, h)
}
fn export_records(store: &Store, count: u64) -> Vec<ExportRecord> {
    (1..=count)
        .map(|seq| store.export_record(seq).expect("export").expect("record"))
        .collect()
}
fn replay(s: &Store, n: u64) -> Store {
    let rs = export_records(s, n);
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
#[track_caller]
fn assert_no_fact_proof(store: &Store) {
    let (event, labels, _) = history_proofs(store);
    assert_eq!((event, labels), (None, None));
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
fn exact_budget_admits_one_historical_proof() {
    assert_hegel(5, |tc| {
        let known = draw(&tc, "[a-z]{1,12}");
        let l = limits();
        let mut s = mem();
        put_item(&mut s, known.as_str());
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
            rec.values["value"] == Value::from(known.as_str())
                && bd.remaining_bytes() == 0
                && bd.remaining_rows() == 0
        );
    });
}

#[test]
fn historical_receipts_require_the_exact_identity_and_proofs() {
    assert_hegel(5, |tc| {
        let wrong = draw(&tc, "missing-[a-z]{1,12}");
        let l = limits();
        let (dir, p, mut s) = disk_fixture();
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
            (MAIN_WORLD, ITEM, wrong.as_str(), 1),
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
    });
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
    assert_hegel(5, |tc| {
        let before = draw(&tc, 10u64..20);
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
        for (t, v) in [(10, 1), (before, 1), (20, 2), (30, 3)] {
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
                .fact_evidence_known_at_with_budget(
                    MAIN_WORLD,
                    ITEM,
                    "item",
                    cutoff(20, 3),
                    &mut bd,
                )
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
    });
}

#[test]
fn historical_revision_reproduces_its_prefix_within_budget() {
    assert_hegel(5, |tc| {
        let second = draw(&tc, 11u64..1000);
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
                logical_time: second,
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
    });
}

#[test]
fn every_written_version_requires_a_receipt_commitment() {
    assert_hegel(5, |tc| {
        let next = draw(&tc, "next-[a-z]{1,12}");
        let (_dir, pm, mut m) = disk_fixture();
        let l = limits();
        let out = write(
            &mut m,
            vec![item("1"), item(next.as_str()), item_delete(), item_delete()],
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
    });
}

#[test]
fn fact_event_proofs_refuse_substitution_and_duplicate_disclosure() {
    assert_hegel(5, |tc| {
        let next = draw(&tc, "next-[a-z]{1,12}");
        for op in ["created", "set", "modified"] {
            for obs in [false, true] {
                let mut s = mem();
                if op != "created" {
                    put_item(&mut s, "one");
                }
                let before = s.read().dump().expect("b");
                let forged = observed_event(obs, fact_event(op, CLASSIFIED));
                let out = s.commit(&event_batch(
                    vec![forged.clone()],
                    vec![item(next.as_str())],
                ));
                if matches!(op, "created" | "modified") {
                    assert!(unproven(&out));
                    assert_eq!(before, s.read().dump().expect("after refusal"));
                    assert!(unproven(&historical_object(
                        &s,
                        if op == "created" { 1 } else { 2 }
                    )));
                } else {
                    out.expect("ok");
                    assert_no_fact_proof(&s);
                }
                let before = s.read().dump().expect("before duplicate");
                let ev = fact_event(op, next.as_str());
                assert!(unproven(&s.commit(&event_batch(
                    vec![ev.clone(), observed_event(true, ev.clone())],
                    vec![item(next.as_str())]
                ))));
                assert_eq!(s.read().dump().expect("after duplicate refusal"), before);
                record(&mut s, observed_event(obs, ev), vec![item(next.as_str())]);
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
    });
}

#[test]
fn history_masks_opaque_payload_kinds() {
    assert_hegel(5, |tc| {
        let command = draw(&tc, "cmd-[a-z]{1,12}");
        let opaques: Vec<Json> = serde_json::from_str(&format!(r#"[
                {{"type":"command.result","message":"{CLASSIFIED}"}},
                {{"op":"command_enqueued","commandId":"{command}","generation":1,"idempotencyKey":"{command}","actionCall":"a","payload":{{"message":"{CLASSIFIED}"}}}},
                {{"op":"naming_series_allocated","key":{{"objectType":"proof.Item","key":"item"}},"counter":{{"objectType":"proof.Item","key":"item"}},"pattern":"{CLASSIFIED}","timezone":"Etc/UTC","epochMillis":0,"tzdbVersion":"2026b","scope":{{}},"period":"","value":1,"resetPolicy":"never","gapPolicy":"gapless_within_commit"}},
                {{"op":"naming_series_counter_seeded","counter":{{"objectType":"proof.Item","key":"item"}},"objectType":"proof.Item","keyName":"value","scope":{{"value":"{CLASSIFIED}"}},"period":"","current":1}},
                {{"op":"transitioned","key":{{"objectType":"proof.Item","key":"item"}},"lifecycle":"value","transition":"change","from":"{CLASSIFIED}","to":"public"}},
                {{"op":"invariant_refused","key":{{"objectType":"proof.Item","key":"item"}},"owner":{{"kind":"object","name":"proof.Item"}},"id":"{command}","message":"{CLASSIFIED}","outcome":{{"kind":"not_satisfied"}},"attemptId":"a"}},
                {{"op":"observed_transition","key":{{"objectType":"proof.Item","key":"item"}},"property":"value","transition":"change","from":"{CLASSIFIED}","to":"public"}},
                {{"op":"observed_deleted","key":{{"objectType":"proof.Item","key":"item"}},"tombstoned":false,"provenance":{{"source":{{"system":"public","record":"{CLASSIFIED}"}}}}}},
                {{"type":"observation.recorded","payload":{{"message":"{CLASSIFIED}"}}}}
            ]"#)).expect("j");
        for (i, pl) in opaques.into_iter().enumerate() {
            let mut s = mem();
            record(&mut s, runtime(pl), vec![item("p")]);
            assert_masked(&s, i == 0);
        }
    });
}

#[test]
fn history_masks_unproven_findings_and_consumed_payloads() {
    assert_hegel(5, |tc| {
        let delivery = draw(&tc, "obs-[a-z]{1,12}");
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
        let finding = norn_ir::runtime_object! {
            "op" => "data_quality_finding", "fact" => norn_ir::runtime::encode(&f).expect("finding")
        };
        let classified_input =
            runtime(json!({"input":{"message":CLASSIFIED,"markings":["pii.contact"]}}));
        let observation =
            runtime(json!({"type":"observation.recorded","payload":{"message":CLASSIFIED}}));
        let consume_observation = Consumption::Observation {
            observation_id: delivery.clone(),
        };
        for (event, consumes) in [(finding, None), (observation, Some(consume_observation))] {
            let mut store = mem();
            if consumes.is_some() {
                store
                    .inject(&delivery, &classified_input)
                    .expect("inject observation");
            }
            let batch = CommitBatch {
                consumes,
                ..event_batch(vec![event], vec![item("p")])
            };
            commit(&mut store, &batch);
            for version in [&store, &replay(&store, 1)] {
                assert_masked(version, true);
            }
        }
        let mut s = mem();
        let cmd = OutboxCommand {
            enqueue_position: None,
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
        s.record_performed("c", 1, &classified_input)
            .expect("record performed result");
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
            let pg = serde_json::to_string(&cur.read().verified_ledger_page(0, 10).expect("p"))
                .expect("j");
            assert!(
                ev.get("commandId").and_then(Value::as_str) == Some("c")
                    && ev.get("result").is_none()
                    && !pg.contains(CLASSIFIED)
            );
        }
    });
}

#[test]
fn corrections_preserve_the_old_answer() {
    assert_hegel(64, |tc| {
        let original = draw(&tc, Gen(gs::integers::<u64>()));
        let corrections = draw(&tc, VecOf(Gen(gs::integers::<u64>()), 1..8));
        let first_time = draw(&tc, 0_u64..1_000_000);
        let same_clock = draw(&tc, Gen(gs::booleans()));
        let limits = limits();
        let mut store = mem();
        write_at(&mut store, first_time, item(&original.to_string()));
        let select =
            |store: &Store, at, frontier| match known_evidence(store, at, frontier, &limits) {
                Ok(HistoricalEvidence::Found(proof)) => proof,
                other => panic!("expected evidence, got {other:?}"),
            };
        let initial =
            serde_json::to_vec(&*select(&store, first_time, 1)).expect("initial evidence");
        for (version, correction) in (2_u64..).zip(corrections) {
            let time = if same_clock {
                first_time
            } else {
                first_time.checked_add(version).expect("bounded clock")
            };
            write_at(&mut store, time, item(&correction.to_string()));
            if !same_clock {
                assert!(matches!(
                    known_value(&store, MAIN_WORLD, version, first_time, &limits),
                    Err(CellError::TemporalLeakage)
                ));
            }
            for (recorded, ver, value) in [(first_time, 1, original), (time, version, correction)] {
                let proof = select(&store, recorded, ver);
                let read =
                    known_value(&store, MAIN_WORLD, ver, recorded, &limits).expect("known value");
                let BudgetedRead::Found(row) = read else {
                    panic!("known row missing")
                };
                let expected = Value::from(value.to_string());
                assert_eq!(&row.values["value"], &expected);
                assert_eq!(proof.snapshot().version, ver);
                assert_eq!(
                    &proof.snapshot().values.as_ref().expect("live")["value"],
                    &expected
                );
                if ver == 1 {
                    assert_eq!(
                        &serde_json::to_vec(&*proof).expect("reproduced evidence"),
                        &initial
                    );
                }
            }
        }
    });
}

#[test]
fn snapshot_and_colocated_hash_changes_do_not_replace_receipt_commitments() {
    assert_hegel(32, |tc| {
        let original = draw(&tc, Gen(gs::integers::<u64>()));
        let bit = draw(&tc, 0_u32..64);
        let tombstone = draw(&tc, Gen(gs::booleans()));
        let limits = limits();
        let (_dir, path, mut store) = disk_fixture();
        put_item(&mut store, &original.to_string());
        if tombstone {
            write(&mut store, vec![item_delete()]);
        }
        let version = if tombstone { 2 } else { 1 };
        let evidence =
            |store: &Store| version_evidence(store, MAIN_WORLD, ITEM, ITEM_KEY, version, &limits);
        let proof = evidence(&store).expect("proof").expect("fits");
        assert_eq!(
            proof.receipt().body.written[0].snapshot_sha256.as_deref(),
            Some(proof.snapshot_sha256())
        );
        let mut forged = serde_json::to_value(proof.snapshot()).expect("snapshot");
        forged["values"] = json!({"value": (original ^ (1_u64 << bit)).to_string()});
        let encoded = serde_json::to_string(&forged).expect("encode forged snapshot");
        let digest = norn_ir::canonical::HashProfile::Norn1
            .hash_json(&encoded)
            .expect("snapshot digest");
        execute_sql(
            &path,
            "UPDATE _norn_fact_values SET snapshot=?1,hash=?2 WHERE id='item' AND version=?3",
            rusqlite::params![encoded, digest, i64::try_from(version).expect("version")],
        );
        assert!(unproven(&historical_object(&store, version)));
        assert!(unproven(&version_receipt(
            &store, MAIN_WORLD, ITEM, ITEM_KEY, version
        )));
        assert!(unproven(&known_evidence(
            &store,
            u64::MAX,
            version,
            &limits
        )));
        let mut budget = DecodeBudget::new(&limits);
        assert!(unproven(&store.read().object_at_version_with_budget(
            MAIN_WORLD,
            ITEM,
            ITEM_KEY,
            version,
            &mut budget
        )));
        assert!(unproven(&evidence(&store)));
        assert_eq!(
            store.read().receipt_at(version).expect("receipt"),
            Some(proof.receipt().clone())
        );
        drop(store);
        assert!(unproven(&HostStore::open(
            &path,
            model(),
            StoreOptions::default()
        )));
    });
}
