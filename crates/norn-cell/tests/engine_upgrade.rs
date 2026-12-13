//! ENGINE-UPGRADE-1: ordered migrations, receipts/MAC preservation, and fail-closed admission.
#![cfg(feature = "native")]
#![allow(
    clippy::arithmetic_side_effects,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    missing_docs,
    reason = "integration-test crate"
)]

use super::builders::install_input;
use super::common::delegate_sql_engine;
use super::engine_fixture as ef;
use norn_cell::engine::{NativeEngine, SqlEngine, SqlValue};
use norn_cell::engine_release::{
    self as er, Admission, EngineStamp, EngineVersion, STAMP_FORMAT, STAMP_KEY, STORAGE_VERSION,
    StoredVersion,
};
use norn_cell::export::Exporter;
use norn_cell::outbox_ledger as ol;
use norn_cell::test_door::TestCommit as _;
use norn_cell::{
    CellError, CommitOutcome, HostStore, JournalMode, Model, Receipt, RestoreError, ScrubStatus,
    StoreOptions,
};
use norn_ir::canonical::canonical_json_of;
use norn_kernel::world::outbox::Queue;
use norn_kernel::world::outbox_ledger::{
    DispatchProof, OutboxRecord, OutboxRecordKind as OrK, OutcomeEvidence,
};
use serde_json::{Value, from_str, json};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;

#[path = "support/engine_control.rs"]
mod control;
#[rustfmt::skip]
const FIX: [&str; 8] = [
    include_str!("fixtures/engine-storage-v1.json"), include_str!("fixtures/engine-storage-v2.json"),
    include_str!("fixtures/engine-storage-v3.json"), include_str!("fixtures/engine-storage-v4.json"),
    include_str!("fixtures/engine-storage-v5.json"), include_str!("fixtures/engine-storage-v6.json"),
    include_str!("fixtures/engine-storage-v7.json"), include_str!("fixtures/engine-storage-v8.json"),
];

#[rustfmt::skip]
mod h {
    use super::*;
    pub fn arr(v: &Value) -> &[Value] { v.as_array().expect("a") }
    pub fn txt(v: &Value) -> &str { v.as_str().expect("s") }
    pub fn raw(p: &Path) -> NativeEngine { NativeEngine::open(p, StoreOptions::default()).expect("e") }
    pub fn open(p: &Path) -> Result<HostStore<NativeEngine>, CellError> { HostStore::open(p, ef::model(), opts(false)) }
    pub fn open_cp(p: &Path, m: &Model) -> HostStore<NativeEngine> { HostStore::open(p, m.clone(), ef::checkpoint_fixture_options()).expect("cp") }
    pub fn opts(wal: bool) -> StoreOptions { StoreOptions { checkpoint_key: Some(norn_cell::CheckpointKey::from_bytes([7; 32])), journal_mode: if wal { JournalMode::Wal } else { JournalMode::Delete }, ..StoreOptions::default() } }
    pub fn exec_sql(p: &Path, sql: &str, params: impl rusqlite::Params) { rusqlite::Connection::open(p).expect("s").execute(sql, params).expect("m"); }
    pub fn set_stamp(p: &Path, s: &str) { exec_sql(p, "INSERT INTO \"_norn_meta\" (\"key\",\"value\") VALUES (?2,?1) ON CONFLICT (\"key\") DO UPDATE SET \"value\"=excluded.\"value\"", rusqlite::params![s, STAMP_KEY]); }
    pub fn jmode(p: &Path) -> String { let SqlValue::Text(m) = &NativeEngine::open_read_only(p).expect("ro").query("PRAGMA journal_mode", &[]).expect("j")[0][0] else { panic!("j") }; m.to_ascii_lowercase() }
    pub fn norm_schema(img: &Value) -> Vec<(String, Option<String>)> { let mut s: Vec<_> = arr(&img["schema"]).iter().map(|v| (v["name"].to_string(), v["sql"].as_str().map(|q| q.split_whitespace().collect::<Vec<_>>().join(" ")))).collect(); s.sort(); s }
    pub fn expected_fact_time_state(at: &serde_json::Map<String, Value>) -> Value { let fv = &at["_norn_fact_values"]; let fc = arr(&fv["columns"]).iter().position(|c| c == "commit_seq").expect("c"); let ms = arr(&fv["rows"]).iter().filter_map(|r| r[fc].as_i64()).max().unwrap_or(0); json!([[1, 1, ms]]) }
}
use h::*;

fn backfill_outbox(img: &Value) -> Value {
    let cid = arr(&img["tables"]["_norn_meta"]["rows"])
        .iter()
        .find(|r| r[1] == "binding:cell_id")
        .and_then(|r| r[2].as_str())
        .map(|t| norn_cell::cell_identity::CellId::try_from(t.to_owned()).expect("id"));
    let ob = &img["tables"]["_norn_outbox"];
    let col = |n: &str| arr(&ob["columns"]).iter().position(|c| c == n).expect("c");
    #[rustfmt::skip]
    let (ci, cg, cs, cc, cq, cr, cn) = (col("command_id"), col("generation"), col("commit_seq"), col("command"), col("queue"), col("result"), col("consumed_commit_seq"));
    let claims = arr(&img["tables"]["_norn_perform_claim"]["rows"]);
    let (mut out, mut rid) = (Vec::new(), 1_i64);
    for r in arr(&ob["rows"]) {
        let (id, g, seq) = (
            txt(&r[ci]),
            r[cg].as_u64().expect("g"),
            r[cs].as_u64().expect("s"),
        );
        let rv: norn_ir::RuntimeValue = from_str(txt(&r[cc])).expect("rv");
        let op = ol::operation_key_for_cell(cid.as_ref(), id).expect("op");
        let mut ord = 1_i64;
        let mut push = |kind| {
            let t = String::from_utf8(
                canonical_json_of(&OutboxRecord {
                    operation: op,
                    generation: g,
                    kind,
                })
                .expect("c"),
            )
            .expect("u");
            out.push(json!([rid, id, 0_i64, ord, g, t]));
            rid += 1;
            ord += 1;
        };
        push(OrK::Requested {
            queue: Queue::parse(txt(&r[cq])).expect("q"),
            payload_digest: ol::payload_digest(&rv).expect("p"),
            dedup_contract: ol::dedup_contract(&rv).expect("d"),
            commit_seq: seq,
        });
        let disp = claims
            .iter()
            .find(|cl| cl[1] == id && cl[2] == g)
            .map(|cl| {
                let claim_commit_seq = cl[3].as_u64().expect("c");
                push(OrK::Dispatched { claim_commit_seq });
                DispatchProof {
                    operation: op,
                    generation: g,
                    claim_commit_seq,
                }
            });
        if let Some(rt) = r[cr].as_str() {
            let ov: norn_ir::RuntimeValue = from_str(rt).expect("rv");
            let (ev, cseq) = disp.map_or((OutcomeEvidence::Resolved, seq), |proof| {
                (
                    OutcomeEvidence::DispatchProof { proof },
                    proof.claim_commit_seq,
                )
            });
            push(OrK::Outcome {
                evidence: ev,
                ok: ol::outcome_is_ok(&ov),
                outcome_digest: ol::outcome_digest(&ov).expect("d"),
                commit_seq: cseq,
            });
        }
        if let Some(commit_seq) = r[cn].as_u64() {
            push(OrK::Consumed { commit_seq });
        }
    }
    json!(out)
}

fn verify_upgraded(
    from: u32,
    bef: &Value,
    aft: &Value,
    fresh: &Value,
    app: Option<&Value>,
    cp_head: Option<(u64, u64, &str)>,
    v7m: bool,
) {
    assert_eq!(aft["storage"], STORAGE_VERSION);
    assert_eq!(norm_schema(aft), norm_schema(fresh), "v{from} schema");
    let (at, bt, ft) = (
        aft["tables"].as_object().expect("a"),
        bef["tables"].as_object().expect("b"),
        fresh["tables"].as_object().expect("f"),
    );
    assert_eq!(
        at.keys().collect::<BTreeSet<_>>(),
        ft.keys().collect::<BTreeSet<_>>()
    );
    for (name, av) in at {
        assert_eq!(av["columns"], ft[name]["columns"], "v{from} cols {name}");
        match name.as_str() {
            "_norn_meta" => {
                let mut exp = arr(&bt[name]["rows"]).to_vec();
                let st = serde_json::to_string(&EngineStamp::current()).expect("s");
                if from == 1 {
                    exp.push(json!([
                        exp.iter().filter_map(|r| r[0].as_i64()).max().expect("m") + 1,
                        STAMP_KEY,
                        st
                    ]));
                } else {
                    exp.iter_mut().find(|r| r[1] == STAMP_KEY).expect("st")[2] = st.into();
                }
                assert_eq!(av["rows"], Value::Array(exp));
            }
            "_norn_outbox" if from < 10 => {
                let ci = arr(&bt[name]["columns"])
                    .iter()
                    .position(|c| c == "command")
                    .expect("c");
                let exp: Vec<_> = arr(&bt[name]["rows"])
                    .iter()
                    .map(|r| {
                        let p = &from_str::<Value>(txt(&r[ci])).expect("j")["payload"];
                        let pk = p["kind"] == "perform"
                            && matches!(
                                p["function"].as_str(),
                                Some("norn.decision" | "norn.action")
                            )
                            && p["functionVersion"] == "1";
                        [arr(r), &[json!(if pk { "parked" } else { "fifo" })]]
                            .concat()
                            .into()
                    })
                    .collect();
                assert_eq!(av["rows"], Value::Array(exp));
            }
            "_norn_outbox_record" if from < 11 => assert_eq!(av["rows"], backfill_outbox(aft)),
            "_norn_marking_snapshot" if from < 8 => {
                let exp: Vec<_> = arr(&bt[name]["rows"])
                    .iter()
                    .map(|r| {
                        let c = arr(r);
                        let m = v7m
                            && c[2] == "fixture.MarkedItem"
                            && matches!(
                                (c[3].as_str(), c[5].as_i64()),
                                (Some("m1"), Some(0)) | (Some("m2"), Some(0 | 1))
                            );
                        [c, &[json!(i64::from(m))]].concat().into()
                    })
                    .collect();
                assert_eq!(av["rows"], Value::Array(exp));
            }
            "_norn_approved_call" if from <= 2 => assert_eq!(&av["rows"], app.expect("app")),
            "_norn_open_checkpoint" if from < 6 => {
                let ((c, seq, hash), r) = (cp_head.expect("cp"), &arr(&av["rows"])[0]);
                assert!(arr(&av["rows"]).len() == 1 && (r[2] == c && r[3] == seq));
                assert!(r[4] == hash && txt(&r[12]).len() == 64);
            }
            "_norn_merkle_frontier" | "_norn_link_claim_checkpoint" if cp_head.is_some() => {
                let (c, _, _) = cp_head.expect("cp");
                assert!(arr(&av["rows"]).len() == 1 && arr(&av["rows"])[0][2] == c);
            }
            "_norn_merkle_node" if cp_head.is_some() => assert_ne!(av["rows"], json!([])),
            "_norn_fact_time_state" if !bt.contains_key(name) => {
                assert_eq!(av["rows"], expected_fact_time_state(at), "v{from} {name}");
            }
            _ if bt.contains_key(name) => {
                assert_eq!(av["rows"], bt[name]["rows"], "v{from} {name}");
            }
            _ => assert_eq!(av["rows"], json!([]), "v{from} empty {name}"),
        }
    }
}

fn v1_at(dir: &tempfile::TempDir, name: &str) -> PathBuf {
    let p = dir.path().join(format!("{name}.sqlite"));
    ef::load(&control::image(FIX[0]).expect("v1"), &p);
    p
}

fn newer_stamp(distance: u32) -> String {
    json!({"format":STAMP_FORMAT,"storage":STORAGE_VERSION.saturating_add(distance),"writer":"drop-99"}).to_string()
}

fn post_commit(st: &mut HostStore<NativeEngine>, key: &str, seq: u64, time: u64) {
    assert_eq!(st.scrub_to_end(), ScrubStatus::Idle);
    let mut b = ef::batches()[1].clone();
    (b.idempotency_key, b.logical_time) = (Some(key.into()), time);
    let CommitOutcome::Committed(r) = st.commit(&b).expect("c") else {
        panic!("c")
    };
    assert!(r.body.commit_seq == seq && st.read().verify_ledger().expect("l").commits == seq);
}

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(3))]
    #[test]
    fn storage_v1_through_v5_cells_upgrade_with_identical_receipts(delay in 0u64..100_000) {
        for raw in FIX {
            let original: Value = from_str(raw).expect("image");
            let first = &original["tables"]["_norn_export_journal"]["rows"][0][3];
            let packed: Value =
                from_str(txt(first).split_once(':').expect("packed").1).expect("record");
            let mut record: Value = from_str(txt(&packed["inline"])).expect("inline");
            let item = record["initialModel"]["objectTypes"][0].take();
            assert_eq!(item["invariants"][0]["expression"], "self.qty >= 0");
            assert!(serde_json::from_value::<norn_ir::ObjectTypeDef>(item).is_err());
        }
        let fdir = tempfile::tempdir().expect("d");
        let fp = fdir.path().join("fresh.sqlite");
        ef::write_cell(&fp);
        let fresh = ef::image_of(&fp);
        let (fresh_app, empty) = (&fresh["tables"]["_norn_approved_call"]["rows"], json!([]));
        assert!(arr(fresh_app).len() == 1 && fresh_app[0][2] == ef::APPROVAL_DECISION);
        #[rustfmt::skip]
        let cases = [(1_u32, 3_u64, true, Some(("after-upgrade", 4_000_u64))), (2, ef::COMMITS, false, None), (3, ef::COMMITS, true, None), (4, ef::COMMITS, true, None), (5, ef::COMMITS, true, Some(("after-v5-upgrade", 6_000)))];
        for (ver, commits, reopen, post) in cases {
            let img: Value = control::image(FIX[usize::try_from(ver - 1).expect("i")]).expect("f");
            let dir = tempfile::tempdir().expect("d");
            let p = dir.path().join("cell.sqlite");
            ef::load(&img, &p);
            assert!(img["storage"] == ver && ef::image_of(&p) == img);
            if ver == 1 {
                assert_eq!(
                    er::stored_version(&raw(&p)).expect("v"),
                    StoredVersion::Unstamped
                );
            }
            assert_eq!(
                er::admission(&raw(&p)).expect("a"),
                Admission::Upgrade { from: ver }
            );
            let mut st = open(&p).expect("o");
            let (head, recs) = (
                st.read().verify_ledger().expect("l"),
                st.read().receipts().expect("r"),
            );
            assert!(head.commits == commits && u64::try_from(recs.len()).expect("u") == commits);
            for (b, r) in ef::batches().iter().zip(&recs) {
                assert!(matches!(st.commit(b).expect("r"), CommitOutcome::Replayed(ref rr) if rr == r));
            }
            if reopen {
                assert_eq!(st.verified_head().expect("h"), head);
            }
            drop(st);
            let aft = ef::image_of(&p);
            if ver == 2 {
                assert!(
                    arr(&img["tables"]["_norn_decision"]["rows"])
                        .iter()
                        .any(|r| r[2] == ef::APPROVAL_DECISION
                            && r[3] == ef::APPROVAL_COMMAND
                            && r[7] == "decided"
                            && r[8] == "approve")
                );
            }
            if ver == 3 {
                let app = &img["tables"]["_norn_approved_call"]["rows"];
                assert!(
                    arr(app).len() == 1
                        && app[0][2] == ef::APPROVAL_DECISION
                        && app[0][3] == ef::APPROVAL_COMMAND
                );
                for t in ["_norn_approved_call", "_norn_step_call"] {
                    assert_eq!(aft["tables"][t]["rows"], fresh["tables"][t]["rows"]);
                }
            }
            verify_upgraded(
                ver,
                &img,
                &aft,
                &fresh,
                match ver {
                    1 => Some(&empty),
                    2 => Some(fresh_app),
                    _ => None,
                },
                Some((head.commits, head.seq, &head.hash)),
                false,
            );
            assert_eq!(er::admission(&raw(&p)).expect("a"), Admission::Current);
            if reopen {
                assert!(
                    open(&p).expect("re").read().verify_ledger().expect("l") == head
                        && ef::image_of(&p) == aft
                );
            }
            if let Some((k, t)) = post {
                post_commit(&mut open(&p).expect("re"), k, commits + 1, t + delay);
            }
        }
    }
}

async fn exp_restore(
    st: &HostStore<NativeEngine>,
    d: &Path,
    tag: &str,
    m: &Model,
) -> (u64, PathBuf, HostStore<NativeEngine>) {
    let mut exp = Exporter::local(&d.join(format!("e-{tag}"))).expect("e");
    let end = st.export_commit_count().expect("c");
    for seq in 1..=end {
        exp.append(&st.export_record(seq).expect("j").expect("r"))
            .await
            .expect("a");
    }
    let man = exp.verify().await.expect("v");
    let rp = d.join(format!("r-{tag}.sqlite"));
    let opt = StoreOptions::default();
    HostStore::restore_from(&mut exp, &rp, m.clone(), ef::SCOPE, &man.bindings, opt)
        .await
        .expect("r");
    (
        man.head_commit_seq,
        rp.clone(),
        HostStore::open(&rp, m.clone(), opt).expect("o"),
    )
}

fn upgrade_cp(
    path: &Path,
    ver: u32,
    model: &Model,
    fresh: &Value,
    v7m: bool,
    target_n: Option<u64>,
) -> (HostStore<NativeEngine>, Vec<Receipt>) {
    let img: Value = control::image(FIX[usize::try_from(ver - 1).expect("i")]).expect("f");
    ef::load(&img, path);
    assert_eq!(
        er::admission(&raw(path)).expect("a"),
        Admission::Upgrade { from: ver }
    );
    let mut store = open_cp(path, model);
    if let Some(tgt) = target_n {
        assert!(
            matches!(store.scrub_status(), ScrubStatus::Verifying { target, history_ready: false, .. } if target == tgt)
        );
    }
    assert_eq!(store.scrub_to_end(), ScrubStatus::Idle);
    let (head, recs) = (
        store.verified_head().expect("h"),
        store.read().receipts().expect("r"),
    );
    if v7m {
        for (batch, rec) in ef::batches().iter().zip(&recs) {
            assert!(
                matches!(store.commit(batch).expect("r"), CommitOutcome::Replayed(ref rr) if rr == rec)
            );
        }
        let mk = |key: &str, vals: &[&str]| {
            Some(BTreeMap::from([
                ("label".into(), Vec::new()),
                (key.into(), vals.iter().map(|x| (*x).to_owned()).collect()),
            ]))
        };
        #[rustfmt::skip]
        let mks = [("fixture.MarkedItem","m1",None,mk("secret",&[])),("fixture.MarkedItem","m1",Some(1),mk("secret",&["pii.contact"])),("fixture.MarkedItem","m2",None,mk("secret",&["pii.contact"])),("fixture.Item","a0",None,mk("qty",&[]))];
        for (ty, id, rev, exp) in mks {
            assert_eq!(
                store
                    .read()
                    .effective_markings("main", ty, id, rev)
                    .expect("m"),
                exp
            );
        }
    }
    drop(store);
    let after = ef::image_of(path);
    verify_upgraded(ver, &img, &after, fresh, None, None, v7m);
    assert_eq!(er::admission(&raw(path)).expect("a"), Admission::Current);
    let reopened = open_cp(path, model);
    assert!(
        ef::image_of(path) == after
            && reopened.scrub_to_end() == ScrubStatus::Idle
            && reopened.read().verify_ledger().expect("l") == head
            && reopened.read().receipts().expect("r") == recs
    );
    (reopened, recs)
}

#[test]
fn upgrades_preserve_historical_commitments_and_reject_future_formats()
-> Result<(), Box<dyn std::error::Error>> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    norn_testkit::check_property(
        &norn_testkit::Settings::new(file!()).cases(3),
        &(1u32..100_000),
        |delta| {
            let run = || -> Result<(), Box<dyn std::error::Error>> {
                runtime.block_on(storage_v6_v7_v8_and_export_version_contracts(delta))?;
                runtime.block_on(storage_v7_and_v8_upgrade_contracts(delta))?;
                Ok(())
            };
            run().map_err(|error| proptest::test_runner::TestCaseError::fail(error.to_string()))
        },
    );
    Ok(())
}

async fn storage_v6_v7_v8_and_export_version_contracts(
    delta: u32,
) -> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let d = dir.path();
    ef::write_cell(&d.join("f6.sqlite"));
    let fresh6 = ef::image_of(&d.join("f6.sqlite"));

    let (mut s6, r6) = upgrade_cp(
        &d.join("v6.sqlite"),
        6,
        &ef::model(),
        &fresh6,
        false,
        Some(ef::COMMITS),
    );
    let (h6, _, rs6) = exp_restore(&s6, d, "v6", &ef::model()).await;
    post_commit(&mut s6, "after-v6-upgrade", ef::COMMITS + 1, 6_000);
    assert_eq!(h6, ef::COMMITS);
    assert_eq!(rs6.read().receipts()?, r6);

    let leg_p = d.join("leg.sqlite");
    ef::load(&control::image(FIX[0])?, &leg_p);
    let mut lst = open(&leg_p)?;
    let (_, lr, rest) = exp_restore(&lst, d, "leg", &ef::model()).await;
    for s in 1..=3 {
        assert_eq!(rest.export_record(s)?.expect("r").storage_version, None);
    }
    drop(rest);
    assert_eq!(er::admission(&raw(&lr))?, Admission::Current);

    post_commit(&mut lst, "after-upgrade", 4, 4_000);
    let mut prev = norn_cell::system::GENESIS_HASH.to_owned();
    let mut nexp = Exporter::local(&d.join("newer"))?;
    for s in 1..=4 {
        let mut r = lst.export_record(s)?.expect("r");
        if s == 4 {
            assert_eq!(r.storage_version, Some(STORAGE_VERSION));
        }
        r.storage_version =
            norn_cell::export::ExportStorageVersion::Version(STORAGE_VERSION.saturating_add(delta));
        r.previous = prev;
        prev = r.hash()?;
        nexp.append(&r).await?;
    }
    let nm = nexp.verify().await?;
    let stg = d.join("target");
    std::fs::create_dir_all(&stg)?;
    let opt = StoreOptions::default();
    let err = HostStore::restore_from(
        &mut nexp,
        &stg.join("r.sqlite"),
        ef::model(),
        ef::SCOPE,
        &nm.bindings,
        opt,
    )
    .await;
    assert!(
        matches!(err, Err(RestoreError::Cell(CellError::EngineDowngrade { cell, .. })) if cell == STORAGE_VERSION.saturating_add(delta))
    );
    assert_eq!(std::fs::read_dir(&stg)?.count(), 0);
    Ok(())
}

async fn storage_v7_and_v8_upgrade_contracts(delta: u32) -> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let d = dir.path();
    let m7 = ef::v7_marked_model()?;
    drop(open_cp(&d.join("f7.sqlite"), &m7));
    let fresh7 = ef::image_of(&d.join("f7.sqlite"));

    let p7 = d.join("v7.sqlite");
    drop(upgrade_cp(&p7, 7, &m7, &fresh7, true, Some(5)));
    raw(&p7).execute("DELETE FROM _norn_marking_current WHERE world='main' AND object_type='fixture.MarkedItem' AND property='secret' AND subject=(SELECT subject FROM _norn_marking_subject WHERE world='main' AND object_type='fixture.MarkedItem' AND id='m2')", &[])?;
    assert_eq!(
        HostStore::open(&p7, m7.clone(), StoreOptions::default())?
            .read()
            .effective_markings("main", "fixture.MarkedItem", "m2", None)?,
        None
    );

    let jrows = |img: &Value| -> Vec<(u64, String, String)> {
        arr(&img["tables"]["_norn_export_journal"]["rows"])
            .iter()
            .map(|r| {
                (
                    r[1].as_u64().expect("u"),
                    txt(&r[2]).into(),
                    txt(&r[3]).into(),
                )
            })
            .collect()
    };
    let packed = jrows(&control::image(FIX[7])?);
    assert_eq!(packed.len(), 5);
    assert!(
        packed
            .iter()
            .all(|(.., r)| r.starts_with("norn.cell.payload-storage/1:"))
    );
    let (mut s8, r8) = upgrade_cp(&d.join("v8.sqlite"), 8, &m7, &fresh7, false, None);
    for (cseq, hash, _) in &packed {
        assert_eq!(&s8.export_record(*cseq)?.ok_or("r")?.hash()?, hash);
    }
    for (idx, qty) in [11_i64, i64::from(delta).saturating_add(11)]
        .into_iter()
        .enumerate()
    {
        let mut batch = ef::batches()[1].clone();
        batch.idempotency_key = Some(format!("after-v8-{idx}"));
        batch.logical_time = 6_000 + u64::try_from(idx)?;
        if let Some(norn_cell::FactWriteRow::Put { values, .. }) = batch.writes.first_mut() {
            values.insert("qty".into(), qty.into());
        }
        assert!(matches!(s8.commit(&batch)?, CommitOutcome::Committed(_)));
    }
    let (h8, rp8, rs8) = exp_restore(&s8, d, "v8", &m7).await;
    let all_r8 = [r8, s8.read().receipts()?.split_off(5)].concat();
    drop(s8);
    let mixed = jrows(&ef::image_of(&d.join("v8.sqlite")));
    assert_eq!(&mixed[..5], packed.as_slice());
    assert!(
        mixed[5..]
            .iter()
            .all(|(.., r)| r.starts_with("norn.cell.export-residue/1:"))
    );
    assert_eq!(h8, 7);
    assert_eq!(rs8.read().receipts()?, all_r8);
    let hs = |v: Vec<(u64, String, String)>| {
        v.into_iter()
            .map(|(cseq, hash, _)| (cseq, hash))
            .collect::<Vec<_>>()
    };
    assert_eq!(hs(jrows(&ef::image_of(&rp8))), hs(mixed));
    Ok(())
}

fn is_ddl(s: &str) -> bool {
    ["CREATE", "ALTER ", "DROP T", "DROP I"].iter().any(|v| {
        s.trim_start()
            .get(..6)
            .unwrap_or_default()
            .eq_ignore_ascii_case(v)
    })
}
struct Racing {
    inner: NativeEngine,
    path: PathBuf,
    stamp: RefCell<Option<String>>,
    raced: Rc<RefCell<Option<Vec<u8>>>>,
    ddl: Rc<Cell<usize>>,
}
impl SqlEngine for Racing {
    delegate_sql_engine!(inner => read_isolation, definition_writes, query);
    fn execute(&self, s: &str, p: &[SqlValue]) -> Result<(), CellError> {
        if is_ddl(s) {
            self.ddl.set(self.ddl.get() + 1);
        }
        self.inner.execute(s, p)
    }
    fn execute_batch(&self, s: &str) -> Result<(), CellError> {
        if is_ddl(s) {
            self.ddl.set(self.ddl.get() + 1);
        }
        self.inner.execute_batch(s)
    }
    #[expect(clippy::unwrap_in_result, reason = "test fixture")]
    fn transaction<T, X: From<CellError>>(&self, f: impl FnOnce() -> Result<T, X>) -> Result<T, X> {
        if let Some(st) = self.stamp.borrow_mut().take() {
            set_stamp(&self.path, &st);
            self.raced
                .replace(Some(std::fs::read(&self.path).expect("r")));
        }
        self.inner.transaction(f)
    }
}
fn prov<E: SqlEngine>(e: E) -> Result<HostStore<E>, CellError> {
    HostStore::provision_definitions(
        e,
        Model::from_definitions(&[], &[])?,
        &install_input("[]".into(), "synthetic".into(), json!({}), 1),
        ef::SCOPE,
    )
}

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(3))]
    #[test]
    fn admission_stamps_rollbacks_races_and_verification_refusals(distance in 1u32..100_000) {
        let dir = tempfile::tempdir().expect("d");
        let newer = newer_stamp(distance);
        let every_refuse = |path: &Path, pfx: &str| {
            let (bef, file) = (ef::image_of(path), std::fs::read(path).expect("r"));
            let ro = || NativeEngine::open_read_only(path).expect("ro");
            #[rustfmt::skip]
            let rs = [
                NativeEngine::open(path, StoreOptions::default()).err(), NativeEngine::open(path, opts(true)).err(),
                open(path).err(), HostStore::<NativeEngine>::read_binding(&ro(), "scope").err(),
                HostStore::<NativeEngine>::read_active_definitions(&ro()).err(),
                HostStore::from_engine(ro(), ef::model()).err(), HostStore::diagnose_history(path).err(),
            ];
            for r in rs {
                assert!(r.expect("refuse").to_string().starts_with(pfx));
            }
            assert!(std::fs::read(path).expect("r") == file && ef::image_of(path) == bef);
        };

        let pn = dir.path().join("new.sqlite");
        drop(open(&pn).expect("new"));
        let StoredVersion::Stamped(stamp_txt) = er::stored_version(&raw(&pn)).expect("v") else {
            panic!("st")
        };
        assert_eq!(
            from_str::<EngineStamp>(&stamp_txt).expect("j"),
            EngineStamp::current()
        );

        let prb = v1_at(&dir, "rb");
        let bef = ef::image_of(&prb);
        let rb = HostStore::open(
            &prb,
            Model::from_definitions(&[], &[]).expect("m"),
            StoreOptions::default(),
        );
        assert!(
            matches!(rb, Err(CellError::SchemaMismatch { .. }))
                && ef::image_of(&prb) == bef
                && er::stored_version(&raw(&prb)).expect("v") == StoredVersion::Unstamped
        );

        let pup = v1_at(&dir, "up");
        drop(open(&pup).expect("up"));
        let old = EngineVersion {
            storage: 1,
            upgrades_from: 1,
        };
        assert!(matches!(
            er::admit(&er::stored_version(&raw(&pup)).expect("v"), old),
            Err(CellError::EngineDowngrade {
                cell: STORAGE_VERSION,
                engine: 1,
                ..
            })
        ));

        set_stamp(&pup, &newer);
        every_refuse(&pup, norn_checker::ENGINE_DOWNGRADE);
        assert!(jmode(&pup) == "delete" && !pup.with_extension("sqlite-wal").exists());

        #[rustfmt::skip]
        let bads = [r#"{"format":"norn.cell.engine/2","storage":7,"writer":"drop-120","layout":"columnar"}"#, r#"{"format":"norn.cell.engine/1","storage":99999999999,"writer":"drop-120"}"#, "not a stamp"];
        for bad in bads {
            set_stamp(&pup, bad);
            every_refuse(&pup, norn_checker::ENGINE_UNKNOWN_VERSION);
        }
        let cur = serde_json::to_string(&EngineStamp::current()).expect("s");
        exec_sql(
            &pup,
            "UPDATE \"_norn_meta\" SET \"value\"=?1 WHERE \"key\"=?2",
            rusqlite::params![cur.as_bytes(), STAMP_KEY],
        );
        every_refuse(&pup, norn_checker::ENGINE_UNKNOWN_VERSION);
    }
}

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(3))]
    #[test]
    fn verification_refusals_races_and_fork_guard(distance in 1u32..100_000) {
        let dir = tempfile::tempdir().expect("d");
        let newer = newer_stamp(distance);
        let v1: Value = control::image(FIX[0]).expect("v1");
        let mut bad_l = v1.clone();
        bad_l["tables"]["_norn_ledger"]["rows"][1][4] =
            json!(r#"{"key":"a3","type":"fixture.deleted"}"#);
        let mut bad_p = v1;
        let meta = bad_p["tables"]["_norn_meta"]["rows"]
            .as_array_mut()
            .expect("m");
        let rid = meta.iter().filter_map(|r| r[0].as_i64()).max().expect("m");
        let base = json!({"seq":99,"hash":"0".repeat(64),"commits":99}).to_string();
        #[rustfmt::skip]
        let fks = [(1, "fork:world", "what-if"), (2, "fork:parent", "main"), (3, "fork:base", base.as_str()), (4, "fork:main_horizon", "99")];
        for (off, key, val) in fks {
            meta.push(json!([rid + off, key, val]));
        }
        for (img, is_l) in [(bad_l, true), (bad_p, false)] {
            for opt in [StoreOptions::default(), opts(true)] {
                let tmp = tempfile::tempdir().expect("d");
                let path = tmp.path().join("cell.sqlite");
                ef::load(&img, &path);
                let bytes = std::fs::read(&path).expect("r");
                let err = HostStore::open(&path, ef::model(), opt).expect_err("r");
                assert!(if is_l {
                    matches!(err, CellError::LedgerCorrupt { .. })
                } else {
                    matches!(err, CellError::Encoding(reason) if reason.contains("past the store's head"))
                });
                assert!(
                    std::fs::read(&path).expect("r") == bytes
                        && jmode(&path) == "delete"
                        && !tmp.path().join("cell.sqlite-wal").exists()
                        && er::stored_version(&raw(&path)).expect("v") == StoredVersion::Unstamped
                );
            }
        }

        let tp = dir.path().join("tenant.sqlite");
        drop(prov(raw(&tp)).expect("1st"));
        let del_stamp = || {
            exec_sql(
                &tp,
                "DELETE FROM \"_norn_meta\" WHERE \"key\"=?1",
                rusqlite::params![STAMP_KEY],
            );
        };
        del_stamp();
        let (raced_b, ddl) = (Rc::new(RefCell::new(None)), Rc::new(Cell::new(0)));
        let eng = Racing {
            inner: raw(&tp),
            path: tp.clone(),
            stamp: RefCell::new(Some(newer.clone())),
            raced: Rc::clone(&raced_b),
            ddl: Rc::clone(&ddl),
        };
        assert!(
            matches!(prov(eng), Err(CellError::EngineDowngrade { cell, .. }) if cell == STORAGE_VERSION.saturating_add(distance))
        );
        assert!(
            std::fs::read(&tp).expect("r") == raced_b.borrow().clone().expect("r") && ddl.get() == 0
        );
        del_stamp();
        drop(prov(raw(&tp)).expect("re"));
        assert_eq!(er::admission(&raw(&tp)).expect("a"), Admission::Current);

        let fp = v1_at(&dir, "fk");
        let st = open(&fp).expect("up");
        let head = st.verified_head().expect("h");
        set_stamp(&fp, &newer);
        assert!(matches!(
            st.fork("what-if", &head),
            Err(CellError::EngineDowngrade { .. })
        ));
    }
}
