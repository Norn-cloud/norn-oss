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
use crate::hegel_support::{TestCase, assert_hegel, cases, draw};
use norn_cell::engine::{NativeEngine, SqlEngine, SqlValue};
use norn_cell::engine_release::{
    self as er, Admission, EngineStamp, EngineVersion, STAMP_FORMAT, STAMP_KEY, STORAGE_VERSION,
    StoredVersion, UPGRADES_FROM,
};
use norn_cell::export::Exporter;
use norn_cell::test_door::TestCommit as _;
use norn_cell::{
    CellError, CommitOutcome, HostStore, JournalMode, Model, RestoreError, ScrubStatus,
    StoreOptions,
};
use serde_json::{Value, from_str, json};
use std::cell::{Cell, RefCell};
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
    pub fn raw(p: &Path) -> NativeEngine { NativeEngine::open(p, StoreOptions::default()).expect("e") }
    pub fn open(p: &Path) -> Result<HostStore<NativeEngine>, CellError> { HostStore::open(p, ef::model(), opts(false)) }
    pub fn opts(wal: bool) -> StoreOptions { StoreOptions { checkpoint_key: Some(norn_cell::CheckpointKey::from_bytes([7; 32])), journal_mode: if wal { JournalMode::Wal } else { JournalMode::Delete }, ..StoreOptions::default() } }
    pub fn exec_sql(p: &Path, sql: &str, params: impl rusqlite::Params) { rusqlite::Connection::open(p).expect("s").execute(sql, params).expect("m"); }
    pub fn set_stamp(p: &Path, s: &str) { exec_sql(p, "INSERT INTO \"_norn_meta\" (\"key\",\"value\") VALUES (?2,?1) ON CONFLICT (\"key\") DO UPDATE SET \"value\"=excluded.\"value\"", rusqlite::params![s, STAMP_KEY]); }
    pub fn jmode(p: &Path) -> String { let SqlValue::Text(m) = &NativeEngine::open_read_only(p).expect("ro").query("PRAGMA journal_mode", &[]).expect("j")[0][0] else { panic!("j") }; m.to_ascii_lowercase() }
}
use h::*;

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

#[hegel::test(cases(3))]
fn pre_floor_storage_cells_are_refused_without_modification(tc: TestCase) {
    let below = draw(&tc, 1u32..UPGRADES_FROM);
    for (idx, raw_fixture) in FIX.iter().enumerate() {
        let ver = u32::try_from(idx + 1).expect("ver");
        let img: Value = control::image(raw_fixture).expect("fixture");
        let dir = tempfile::tempdir().expect("d");
        let p = dir.path().join(format!("v{ver}.sqlite"));
        ef::load(&img, &p);
        let bytes = std::fs::read(&p).expect("bytes");
        assert!(matches!(
            open(&p),
            Err(CellError::EngineUpgradeUnsupported { cell, engine, .. })
                if cell == ver && engine == STORAGE_VERSION
        ));
        assert_eq!(std::fs::read(&p).expect("unchanged"), bytes);
    }
    let dir = tempfile::tempdir().expect("d");
    let p = dir.path().join("below.sqlite");
    ef::write_cell(&p);
    let stamp = serde_json::to_string(&EngineStamp {
        format: STAMP_FORMAT.into(),
        storage: below,
        writer: "older".into(),
    })
    .expect("stamp");
    set_stamp(&p, &stamp);
    let bytes = std::fs::read(&p).expect("bytes");
    assert!(matches!(
        open(&p),
        Err(CellError::EngineUpgradeUnsupported { cell, engine, .. })
            if cell == below && engine == STORAGE_VERSION
    ));
    assert_eq!(std::fs::read(&p).expect("unchanged"), bytes);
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

#[test]
fn current_exports_preserve_commitments_and_reject_future_formats()
-> Result<(), Box<dyn std::error::Error>> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    assert_hegel(3, |tc| {
        let delta = draw(&tc, 1u32..100_000);
        let run = || -> Result<(), Box<dyn std::error::Error>> {
            runtime.block_on(export_version_contracts(delta))
        };
        run().unwrap_or_else(|error| panic!("{error}"));
    });
    Ok(())
}

async fn export_version_contracts(delta: u32) -> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let d = dir.path();
    let p = d.join("current.sqlite");
    ef::write_cell(&p);
    let mut st = open(&p)?;
    assert_eq!(er::admission(&raw(&p))?, Admission::Current);
    let recs = st.read().receipts()?;
    let (h, rp, restored) = exp_restore(&st, d, "cur", &ef::model()).await;
    assert_eq!(h, ef::COMMITS);
    assert_eq!(restored.read().receipts()?, recs);
    drop(restored);
    assert_eq!(er::admission(&raw(&rp))?, Admission::Current);

    post_commit(&mut st, "after-current", ef::COMMITS + 1, 6_000);
    let mut prev = norn_cell::system::GENESIS_HASH.to_owned();
    let mut nexp = Exporter::local(&d.join("newer"))?;
    for s in 1..=(ef::COMMITS + 1) {
        let mut r = st.export_record(s)?.expect("r");
        assert_eq!(r.storage_version, Some(STORAGE_VERSION));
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

#[hegel::test(cases(3))]
fn admission_stamps_rollbacks_races_and_verification_refusals(tc: TestCase) {
    let distance = draw(&tc, 1u32..100_000);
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

    let old = EngineVersion {
        storage: 1,
        upgrades_from: 1,
    };
    assert!(matches!(
        er::admit(&er::stored_version(&raw(&pn)).expect("v"), old),
        Err(CellError::EngineDowngrade {
            cell: STORAGE_VERSION,
            engine: 1,
            ..
        })
    ));

    set_stamp(&pn, &newer);
    every_refuse(&pn, norn_checker::ENGINE_DOWNGRADE);
    assert!(jmode(&pn) == "delete" && !pn.with_extension("sqlite-wal").exists());

    #[rustfmt::skip]
    let bads = [r#"{"format":"norn.cell.engine/2","storage":7,"writer":"drop-120","layout":"columnar"}"#, r#"{"format":"norn.cell.engine/1","storage":99999999999,"writer":"drop-120"}"#, "not a stamp"];
    for bad in bads {
        set_stamp(&pn, bad);
        every_refuse(&pn, norn_checker::ENGINE_UNKNOWN_VERSION);
    }
    let cur = serde_json::to_string(&EngineStamp::current()).expect("s");
    exec_sql(
        &pn,
        "UPDATE \"_norn_meta\" SET \"value\"=?1 WHERE \"key\"=?2",
        rusqlite::params![cur.as_bytes(), STAMP_KEY],
    );
    every_refuse(&pn, norn_checker::ENGINE_UNKNOWN_VERSION);
}

#[hegel::test(cases(3))]
fn verification_refusals_races_and_fork_guard(tc: TestCase) {
    let distance = draw(&tc, 1u32..100_000);
    let dir = tempfile::tempdir().expect("d");
    let newer = newer_stamp(distance);

    let tp = dir.path().join("tenant.sqlite");
    drop(prov(raw(&tp)).expect("1st"));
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

    let fp = dir.path().join("fk.sqlite");
    ef::write_cell(&fp);
    let st = open(&fp).expect("open");
    let head = st.verified_head().expect("h");
    set_stamp(&fp, &newer);
    assert!(matches!(
        st.fork("what-if", &head),
        Err(CellError::EngineDowngrade { .. })
    ));
}
