//! OPEN-CHECKPOINT-1: authenticated fast open, bounded scrub and durable fencing.
#![cfg(feature = "native")]
use super::builders::put_row;
use super::common::delegate_sql_engine;
use super::engine_fixture::{self, SCOPE};
use super::quantity_support::{define, post, reserve};
use norn_cell::analytics::TenantId;
use norn_cell::engine::{NativeEngine, SqlEngine, SqlValue};
use norn_cell::reactive::{DecodeBudget, ReactiveLimits};
use norn_cell::test_door::TestCommit as _;
use norn_cell::{
    CellError, CommitBatch, HostStore, KnowledgeCutoff, MAIN_WORLD as WORLD, ScrubStatus,
    StoreOptions,
};
use norn_ir::{RuntimeValue, quantity_ledger::QuantityRequest, runtime_object};
use norn_testkit::{hegel, insta};
use std::path::{Path, PathBuf};
use std::{cell::Cell, collections::BTreeMap, fmt::Write as _, rc::Rc};
const EVERY: u64 = 128;
const ITEM: &str = "fixture.Item";
const DROP_CHECKPOINT: &str = "DELETE FROM _norn_open_checkpoint";
const MISSING_VERSION: &str = "DELETE FROM _norn_fact_values WHERE commit_seq = 10";
const PAST_END: &str =
    "INSERT INTO _norn_open_checkpoint VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)";
fn keyed() -> StoreOptions {
    let key = norn_cell::CheckpointKey::from_bytes([7; 32]);
    StoreOptions {
        checkpoint_key: Some(key),
        ..StoreOptions::default()
    }
}
fn open(path: &Path) -> Result<HostStore, CellError> {
    HostStore::open(path, engine_fixture::model(), keyed())
}
fn genesis(path: &Path) -> Result<HostStore, CellError> {
    HostStore::open(path, engine_fixture::model(), StoreOptions::default())
}
fn raw(path: &Path) -> NativeEngine {
    NativeEngine::open(path, StoreOptions::default()).expect("SQLite")
}
fn execute(path: &Path, sql: &str) {
    raw(path).execute_batch(sql).expect(sql);
}
fn checkpoint(path: &Path) -> Option<u64> {
    let rows = raw(path)
        .query("SELECT commits FROM _norn_open_checkpoint", &[])
        .expect("cp");
    rows.first().map(|row| match row.as_slice() {
        [SqlValue::Integer(commits)] => u64::try_from(*commits).expect("commit count"),
        other => panic!("checkpoint: {other:?}"),
    })
}
fn batch(n: u64, width: u64) -> CommitBatch {
    let value = i64::try_from(n).expect("quantity");
    let writes = (0..width)
        .map(|slot| {
            let key = if width == 1 {
                format!("c{}", n % 7)
            } else {
                format!("m-{n}-{slot}")
            };
            put_row(
                ITEM,
                key,
                BTreeMap::from([("qty".into(), RuntimeValue::from(value))]),
            )
        })
        .collect();
    CommitBatch {
        world: WORLD.into(),
        scope: SCOPE.into(),
        logical_time: 10_000_u64.saturating_add(n),
        idempotency_key: Some(format!("put-{n}")),
        writes,
        events: vec![runtime_object! {"type" => "fixture.put", "n" => value}],
        ..CommitBatch::default()
    }
}
fn append(store: &mut HostStore, from: u64, to: u64) {
    for n in from..to {
        store.commit(&batch(n, 1)).expect("append");
    }
}
fn quantity<E: SqlEngine>(store: &mut HostStore<E>, n: u64, mut request: QuantityRequest) {
    request.balance_versions = store
        .read()
        .quantity_balance_versions(WORLD, &request)
        .expect("v");
    let b = CommitBatch {
        writes: vec![],
        events: vec![],
        quantity: Some(request.into()),
        ..batch(n, 1)
    };
    store.commit(&b).expect("quantity transition");
}
struct Fixture(tempfile::TempDir);
impl Fixture {
    fn new(total: u64, with_quantity: bool) -> Self {
        let fixture = Self(tempfile::tempdir().expect("directory"));
        let path = fixture.path();
        engine_fixture::write_cell(&path);
        let mut store = open(&path).expect("initial fixture");
        let mut n = engine_fixture::COMMITS;
        if with_quantity {
            let qs = [
                define(),
                post(0, "fund", "fund", 10),
                reserve(0, "hold", 3, 1_000_000),
            ];
            for request in qs {
                quantity(&mut store, n, request);
                n = n.saturating_add(1);
            }
        }
        append(&mut store, n, total);
        assert_eq!(store.verified_head().expect("verified head").commits, total);
        fixture
    }
    fn path(&self) -> PathBuf {
        self.0.path().join("cell.sqlite")
    }
    fn copy(&self, name: &str) -> PathBuf {
        let path = self.0.path().join(format!("{name}.sqlite"));
        std::fs::copy(self.path(), &path).expect("closed SQLite image");
        path
    }
}
fn status<T>(result: Result<T, CellError>) -> &'static str {
    match result {
        Ok(_) => "served",
        Err(CellError::Verifying(_)) => "verifying",
        Err(CellError::Fenced(_)) => "fenced",
        Err(CellError::BindingMismatch { .. }) => "binding",
        Err(CellError::LedgerCorrupt { .. }) => "corrupt",
        Err(CellError::HistoricalValueUnproven(_)) => "unproven",
        Err(error) => panic!("unexpected refusal: {error:?}"),
    }
}
fn until<E: SqlEngine>(store: &HostStore<E>, ready: impl Fn(&ScrubStatus) -> bool) {
    for _ in 0..128 {
        let phase = store.scrub_step();
        if ready(&phase) {
            return;
        }
        assert!(matches!(phase, ScrubStatus::Verifying { .. }), "{phase:?}");
    }
    panic!("scrub failed to reach phase");
}
fn at_phase(status: &ScrubStatus, name: &str) -> bool {
    matches!(status, ScrubStatus::Verifying { phase, .. } if *phase == name)
}
fn history(phase: &ScrubStatus) -> bool {
    matches!(phase, ScrubStatus::Verifying { phase: "history", verified, .. } if *verified >= 64)
}
#[test]
fn checkpoint_history_model() {
    let fixture = Fixture::new(EVERY.saturating_sub(1), false);
    assert_eq!(checkpoint(&fixture.path()), None);
    hegel::Hegel::new(|tc| {
        use hegel::generators as gs;
        let path = fixture.copy("history");
        let extra = tc.draw(gs::integers::<u64>().max_value(12));
        let next_interval = tc.draw(gs::booleans());
        let boundary = if next_interval { EVERY.saturating_mul(2) } else { EVERY };
        let mut head = boundary.saturating_add(extra);
        let mut store = open(&path).expect("before checkpoint");
        append(&mut store, EVERY.saturating_sub(1), head);
        drop(store);
        assert_eq!(checkpoint(&path), Some(boundary));
        let mut store = open(&path).expect("checkpointed open");
        let anchored = genesis(&path).expect("genesis oracle").verified_head().expect("head");
        assert_eq!(store.verified_head().expect("head"), anchored);
        assert!(store.scrub_pending());
        for _ in 0..tc.draw(gs::integers::<u8>().max_value(4)) {
            match tc.draw(gs::integers::<u8>().max_value(2)) {
                0 => { let _progress = store.scrub_step(); }
                1 => {
                    until(&store, history);
                    append(&mut store, head, head.saturating_add(1));
                    head = head.saturating_add(1);
                }
                _ => {}
            }
            drop(store);
            store = open(&path).expect("restart");
            assert_eq!(store.verified_head().expect("head").commits, head);
        }
        let damages = [None, Some(MISSING_VERSION), Some("UPDATE _norn_ledger SET event = replace(event, 'fixture.put', 'fixture.pux') WHERE commit_seq = 10")];
        if let Some(sql) = tc.draw(gs::sampled_from(&damages)) {
            execute(&path, sql);
            if tc.draw(gs::booleans()) {
                drop(store);
                store = open(&path).expect("restart before scrub finds covered damage");
            }
            assert!(matches!(store.scrub_to_end(), ScrubStatus::Fenced { .. }));
            assert_eq!(checkpoint(&path), None);
            assert_eq!(status(open(&path)), "fenced");
            assert_eq!(status(genesis(&path)), "fenced");
        } else {
            assert_eq!(store.scrub_to_end(), ScrubStatus::Idle);
            assert_eq!(checkpoint(&path), Some(head));
            let verify = store.read().verify_ledger().expect("verified ledger");
            assert_eq!(verify.commits, head);
            let hash: String = raw(&path).query_row(
                "SELECT hash FROM _norn_open_checkpoint", &[], |row| row.get(0),
            ).expect("anchor hash");
            assert_eq!(hash, verify.hash);
        }
    })
    .settings(hegel::Settings::new().test_cases(12).derandomize(true).database(None))
    .run();
}
#[test]
fn checkpoint_and_suffix_refusals() {
    let fixture = Fixture::new(138, false);
    let mut report = String::new();
    #[rustfmt::skip]
    let malformed = [
        ("text", "commits = 'invalid'"),
        ("upper integer", "commits = 9223372036854775807"),
        ("lower integer", "commits = -9223372036854775808"),
        ("float", "commits = 1.5"),
        ("infinite", "commits = 9e999"),
        ("invalid UTF-8", "hash = CAST(X'fffe' AS TEXT)"),
        ("blob", "commits = X'deadbeef'"),
        ("partial export", "export_seq = 1, export_hash = NULL"),
        ("invalid MAC", "mac = 'not-hex-zz'"),
        ("unsigned change", "hash = '0000000000000000000000000000000000000000000000000000000000000000'"),
    ];
    for (name, change) in malformed {
        let path = fixture.copy(name);
        execute(&path, &format!("UPDATE _norn_open_checkpoint SET {change}"));
        let store = open(&path).expect("genesis fallback");
        writeln!(report, "{name} {}", status(store.read().ledger(0))).expect("report");
        drop(store);
        execute(&path, MISSING_VERSION);
        assert!(
            open(&path).is_err(),
            "{name}: genesis missed covered corruption"
        );
    }
    #[rustfmt::skip]
    let damaged = [
        ("tampered frontier", "UPDATE _norn_merkle_frontier SET peaks_json = '[]'; UPDATE _norn_receipt SET receipt_hash = 'bad' WHERE commit_seq = 7"),
        ("suffix receipt digest", "UPDATE _norn_receipt SET receipt_hash = 'bad' WHERE commit_seq = 133"),
        ("suffix ledger digest", "UPDATE _norn_ledger SET hash = 'bad' WHERE commit_seq = 133"),
        ("suffix fact digest", "UPDATE _norn_fact_values SET hash = 'bad' WHERE commit_seq = 133"),
        ("cell binding", "UPDATE _norn_meta SET value = '0123456789abcdef0123456789abcdef' WHERE key = 'binding:cell_id'"),
    ];
    for (name, sql) in damaged {
        let path = fixture.copy(name);
        execute(&path, sql);
        writeln!(
            report,
            "{name} {} {}",
            status(open(&path)),
            status(genesis(&path))
        )
        .expect("report");
    }
    insta::assert_snapshot!(report, @r"
        text served
        upper integer served
        lower integer served
        float served
        infinite served
        invalid UTF-8 served
        blob served
        partial export served
        invalid MAC served
        unsigned change served
        tampered frontier corrupt corrupt
        suffix receipt digest corrupt corrupt
        suffix ledger digest corrupt corrupt
        suffix fact digest unproven unproven
        cell binding binding binding
    ");
}
proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(3))]
    #[test]
    fn history_and_sibling_reader_gates(branch in "branch-[a-z]{1,20}") {
        let fixture = Fixture::new(138, false);
        let path = fixture.path();
        let mut sibling = open(&path).expect("checkpointed open");
        let head = sibling.verified_head().expect("open head");
        let sql = "SELECT seq FROM _norn_open_checkpoint";
        let seq: i64 = raw(&path)
            .query_row(sql, &[], |r| r.get(0))
            .expect("covered head");
        let after = u64::try_from(seq).expect("sequence");
        let suffix = sibling.read().ledger_page(after, 1).expect("suffix page");
        assert_eq!(suffix.len(), 1);
        let tenant = TenantId::of_scope(SCOPE);
        let cutoff = KnowledgeCutoff {
            recorded_at: norn_kernel::LogicalTime::from_millis(10_000_000),
            frontier: 10,
        };
        let limits = ReactiveLimits::from_profile(&norn_ir::ResourceLimitProfile::norn_limits_v1());
        let current = sibling.read().object(WORLD, ITEM, "c0").expect("live read");
        let record = current.expect("c0");
        for state in ["verifying", "served", "fenced"] {
            let driver = open(&path).expect("sibling driver");
            if state == "served" {
                assert_eq!(sibling.scrub_to_end(), ScrubStatus::Idle);
            }
            let reader = sibling.read();
            if state == "fenced" {
                execute(&path, MISSING_VERSION);
                assert!(matches!(driver.scrub_to_end(), ScrubStatus::Fenced { .. }));
            }
            macro_rules! reads {
                ($($read:expr),+ $(,)?) => {
                    for (name, result) in [$( (stringify!($read), status($read)), )+] {
                        assert_eq!(result, state, "{name}");
                    }
                };
            }
            #[rustfmt::skip]
            reads![
                reader.ledger(0),
                reader.ledger_page(0, 1),
                sibling.export_commit_count(),
                sibling.export_record(1),
                sibling.transparency_checkpoint(),
                sibling.transparency_inclusion(0),
                sibling.transparency_consistency(1),
                reader.historical_revision_with_budget(cutoff, &mut DecodeBudget::new(&limits)),
                reader.fact_evidence_known_at_with_budget(WORLD, ITEM, "c0", cutoff, &mut DecodeBudget::new(&limits)),
                reader.version_as_of(WORLD, ITEM, "c0", 10),
                sibling.analytics_delta(&tenant, WORLD, 0, 100),
                sibling.dataset_manifest(WORLD, ITEM),
                sibling.analytics_source(WORLD, SCOPE, ITEM),
                reader.observation_is_quarantined(WORLD, &record),
                reader.observation_findings(WORLD, ITEM, "c0"),
                reader.dump(),
                reader.dump_filtered(|_| true),
                sibling.fork(&branch, &head),
            ];
            let live = if state == "fenced" {
                "fenced"
            } else {
                "served"
            };
            let live_checks = [
                status(reader.object(WORLD, ITEM, "c0")),
                status(reader.version(WORLD, ITEM, "c0")),
                status(reader.list(WORLD, ITEM, 10)),
                status(reader.head_commit_seq()),
                status(reader.database_revision()),
                status(reader.flow_run(WORLD, "run-1")),
                status(reader.flow_runs(WORLD, &norn_cell::flow_run::RunFilter::default())),
                status(reader.live_runs(WORLD, "flow.one")),
                status(reader.source_event_mapping_bundles("conn", "p0", "src", "s1", "e1")),
                status(sibling.cell_id()),
                status(sibling.verified_head()),
            ];
            assert!(live_checks.into_iter().all(|result| result == live));
        }
        assert_eq!(status(sibling.commit(&batch(138, 1))), "fenced");
        assert_eq!(
            status(sibling.inject("hold", &RuntimeValue::Null)),
            "fenced"
        );
        assert!(!sibling.scrub_pending());
        assert!(matches!(sibling.scrub_step(), ScrubStatus::Fenced { .. }));
        assert_eq!(checkpoint(&path), None);
        assert_eq!(
            (status(open(&path)), status(genesis(&path))),
            ("fenced", "fenced")
        );
    }
}
proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(3))]
    #[test]
    fn receipt_gates_and_dirty_history(suffix_id in 128u64..138) {
        let fixture = Fixture::new(138, false);
        let store = open(&fixture.path()).expect("checkpointed open");
        let miss = || store.read().receipt_by_idempotency_key(WORLD, "missing");
        assert_eq!(status(miss()), "verifying");
        let suffix = store.read().receipt_by_idempotency_key(WORLD, &format!("put-{suffix_id}"));
        assert!(suffix.expect("suffix lookup").is_some());
        until(&store, |s| at_phase(s, "history"));
        assert!(miss().expect("miss after receipts").is_none());
        drop(store);
        #[rustfmt::skip]
        let covered = [
            ("hidden key", "UPDATE _norn_receipt SET idempotency_key = 'hidden' WHERE commit_seq = 109"),
            ("covered receipt digest", "UPDATE _norn_receipt SET receipt_hash = 'bad' WHERE commit_seq = 7"),
            ("changed selector", "UPDATE _norn_receipt SET world = 'shadow' WHERE commit_seq = 7"),
            ("changed receipt", "UPDATE _norn_receipt SET receipt = json_set(receipt, '$.logicalTime', 1) WHERE commit_seq = 7"),
            ("changed fact", "UPDATE _norn_fact_values SET hash = 'bad' WHERE commit_seq = 7"),
            ("changed event", "UPDATE _norn_ledger SET event = replace(event, 'fixture.put', 'fixture.pux') WHERE commit_seq = 7"),
        ];
        for (name, sql) in covered {
            let path = fixture.copy(name);
            execute(&path, sql);
            let mut store = open(&path).expect("covered damage waits for scrub");
            let reader = store.read();
            let at_seven = matches!(
                name,
                "covered receipt digest" | "changed selector" | "changed receipt"
            );
            let damaged = at_seven || name == "hidden key";
            assert_eq!(reader.receipts().is_err(), damaged, "{name}");
            assert_eq!(reader.receipts_after(6, 1).is_err(), at_seven, "{name}");
            assert_eq!(reader.receipt_at(7).is_err(), at_seven, "{name}");
            let shadow = reader.receipt_by_idempotency_key("shadow", "put-6");
            assert!(!matches!(shadow, Ok(Some(_))));
            let retry_of = if name == "hidden key" { 108 } else { 138 };
            let retry = CommitBatch {
                logical_time: 10_200,
                ..batch(retry_of, 1)
            };
            assert_eq!(status(store.commit(&retry)), "verifying");
            assert!(genesis(&path).is_err(), "{name}");
            assert!(
                matches!(store.scrub_to_end(), ScrubStatus::Fenced { .. }),
                "{name}"
            );
            assert_eq!(
                (status(store.commit(&retry)), checkpoint(&path)),
                ("fenced", None)
            );
        }
    }
}
proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(3))]
    #[test]
    fn restore_and_sibling_seed_model(gap in 1u64..56) {
        for (cut, next) in [128_u64,256,384].map(|next|(next.saturating_sub(gap),next)) {
            let fixture = Fixture::new(cut, false);
            let restored = fixture.copy("restored");
            let mut writer = open(&fixture.path()).expect("writer");
            assert_eq!(writer.scrub_to_end(), ScrubStatus::Idle);
            append(&mut writer, cut, 514);
            drop(writer);
            let sql = "SELECT * FROM _norn_open_checkpoint";
            let later = raw(&fixture.path())
                .query(sql, &[])
                .expect("later checkpoint");
            execute(&restored, DROP_CHECKPOINT);
            raw(&restored)
                .execute(PAST_END, later.first().expect("row"))
                .expect("stale");
            let mut store = open(&restored).expect("trimmed restore");
            assert_eq!(status(store.read().ledger(0)), "served");
            if cut > 256 {
                assert_eq!(store.scrub_to_end(), ScrubStatus::Idle);
                assert_eq!(checkpoint(&restored), Some(cut));
            } else {
                assert_eq!(checkpoint(&restored), None);
            }
            append(&mut store, cut, next.saturating_add(1));
            assert_eq!(checkpoint(&restored), Some(next));
        }
        let fixture = Fixture::new(138, false);
        let path = fixture.path();
        let older = open(&path).expect("older scrub");
        let mut newer = open(&path).expect("newer scrub");
        assert_eq!(newer.scrub_to_end(), ScrubStatus::Idle);
        append(&mut newer, 138, 256);
        assert_eq!(checkpoint(&path), Some(256));
        assert_eq!(older.scrub_to_end(), ScrubStatus::Idle);
        assert_eq!(checkpoint(&path), Some(256));
    }
}
#[derive(Default)]
struct Probe {
    rollback_after: Cell<Option<u32>>,
    rolled_back: Cell<u32>,
    rows: Cell<usize>,
    fence_on_begin: Cell<bool>,
}
struct ObservedEngine {
    inner: NativeEngine,
    path: PathBuf,
    probe: Rc<Probe>,
}
impl SqlEngine for ObservedEngine {
    delegate_sql_engine!(inner => read_isolation, checkpoint_key, external_data_version, definition_writes, execute, execute_batch);
    fn query(&self, sql: &str, params: &[SqlValue]) -> Result<Vec<Vec<SqlValue>>, CellError> {
        let rows = self.inner.query(sql, params)?;
        self.probe
            .rows
            .set(self.probe.rows.get().saturating_add(rows.len()));
        Ok(rows)
    }
    fn transaction<T, X: From<CellError>>(&self, f: impl FnOnce() -> Result<T, X>) -> Result<T, X> {
        if self.probe.fence_on_begin.replace(false) {
            let sql =
                "INSERT INTO _norn_meta (key,value) VALUES ('open_checkpoint:fenced','begin race')";
            execute(&self.path, sql);
        }
        match self.probe.rollback_after.get() {
            None => self.inner.transaction(f),
            Some(0) => {
                self.probe.rollback_after.set(None);
                self.inner.transaction(|| {
                    let _outcome = f()?;
                    let n = self.probe.rolled_back.get().saturating_add(1);
                    self.probe.rolled_back.set(n);
                    Err(CellError::Engine("transient commit rollback".into()).into())
                })
            }
            Some(skip) => {
                self.probe.rollback_after.set(Some(skip.saturating_sub(1)));
                self.inner.transaction(f)
            }
        }
    }
}
fn observe(path: &Path) -> (HostStore<ObservedEngine>, Rc<Probe>) {
    let probe = Rc::new(Probe::default());
    let inner = NativeEngine::open(path, keyed()).expect("SQLite");
    let engine = ObservedEngine {
        inner,
        path: path.into(),
        probe: Rc::clone(&probe),
    };
    let store = HostStore::from_engine(engine, engine_fixture::model()).expect("observed open");
    (store, probe)
}
proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(3))]
    #[test]
    fn scrub_transactions_retry_and_bind_rechecks_the_fence(count in 137u64..140) {
        let fixture = Fixture::new(count, false);
        let path = fixture.path();
        let (store, probe) = observe(&path);
        assert!(
            probe.rows.get() < 240,
            "checkpoint open scanned {} rows",
            probe.rows.get()
        );
        for (phase, next, rollbacks) in [
            ("receipts", "history", 1),
            ("history", "seed", 2),
            ("seed", "", 3),
        ] {
            let before = store.scrub_status();
            probe.rollback_after.set(Some(0));
            let after = store.scrub_step();
            assert_eq!(after, before, "{phase}");
            assert_eq!(probe.rolled_back.get(), rollbacks);
            if !next.is_empty() {
                until(
                    &store,
                    |s| matches!(s, ScrubStatus::Verifying { phase, .. } if *phase == next),
                );
            }
        }
        assert_eq!(checkpoint(&path), Some(EVERY));
        assert_eq!(store.scrub_to_end(), ScrubStatus::Idle);
        assert!(
            store.transparency_inclusion(0).expect("inc").is_some()
                && store.transparency_consistency(10).expect("cons").is_some()
        );
        assert_eq!(checkpoint(&path), Some(count));
        drop(store);
        execute(&path, MISSING_VERSION);
        let (store, probe) = observe(&path);
        until(&store, |s| at_phase(s, "history"));
        probe.rollback_after.set(Some(1));
        assert!(matches!(store.scrub_step(), ScrubStatus::Fenced { .. }));
        assert_eq!((probe.rolled_back.get(), checkpoint(&path)), (1, Some(count)));
        assert!(matches!(store.scrub_step(), ScrubStatus::Fenced { .. }));
        assert_eq!((checkpoint(&path), status(open(&path))), (None, "fenced"));
        let early = Fixture::new(10, false);
        let (mut binder, probe) = observe(&early.path());
        probe.fence_on_begin.set(true);
        assert_eq!(status(binder.bind("late", "forbidden")), "fenced");
        let sql = "SELECT value FROM _norn_meta WHERE key = 'binding:late'";
        assert_eq!(
            raw(&early.path()).query(sql, &[]).expect("bindings").len(),
            0
        );
    }
}
fn bounded_scrub(store: &HostStore<ObservedEngine>, probe: &Probe) {
    for _ in 0..128 {
        probe.rows.set(0);
        let phase = store.scrub_step();
        assert!(
            probe.rows.get() <= 512,
            "{phase:?} fetched {} rows",
            probe.rows.get()
        );
        if !matches!(phase, ScrubStatus::Verifying { .. }) {
            assert_eq!(phase, ScrubStatus::Idle);
            return;
        }
    }
    panic!("bounded scrub did not finish");
}
proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(3))]
    #[test]
    fn scrub_restart_covers_large_and_corrupted_appends(large in 300u64..360) {
        for (with_quantity, width, end) in [(false, 1, 728), (true, 1, 398), (false, large, 130)] {
            let fixture = Fixture::new(EVERY, with_quantity);
            let path = fixture.path();
            let (measured, probe) = observe(&path);
            assert!(matches!(
                measured.scrub_step(),
                ScrubStatus::Verifying { .. }
            ));
            let mut sibling = open(&path).expect("sibling");
            until(&sibling, |s| at_phase(s, "history"));
            for n in EVERY..end {
                if with_quantity {
                    quantity(&mut sibling, n, post(0, &format!("sib-{n}"), "fund", 1));
                } else {
                    sibling.commit(&batch(n, width)).expect("sibling append");
                }
            }
            bounded_scrub(&measured, &probe);
            assert_eq!(checkpoint(&path), Some(end));
            if end == 728 {
                let (_, reopen_probe) = observe(&path);
                assert!(
                    reopen_probe.rows.get() < 150,
                    "728-commit open scanned {} rows",
                    reopen_probe.rows.get()
                );
            }
        }
        #[rustfmt::skip]
        let corruptions = [
            (false, MISSING_VERSION),
            (false, "DELETE FROM _norn_fact_values WHERE commit_seq = 129"),
            (true, "UPDATE _norn_quantity_history SET posted = '999999' WHERE commit_seq = 129"),
        ];
        for (with_quantity, sql) in corruptions {
            let fixture = Fixture::new(EVERY, with_quantity);
            let path = fixture.path();
            let mut store = open(&path).expect("checkpointed open");
            until(&store, history);
            if with_quantity {
                quantity(&mut store, EVERY, post(0, "tail", "fund", 1));
            } else {
                append(&mut store, EVERY, 129);
            }
            execute(&path, sql);
            assert!(
                matches!(store.scrub_to_end(), ScrubStatus::Fenced { .. }),
                "{sql}"
            );
            assert_eq!(checkpoint(&path), None);
        }
    }
}
proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(3))]
    #[test]
    fn quantity_projection_matches_verified_history(funding in 1i128..100) {
        let fixture = Fixture::new(EVERY, true);
        #[rustfmt::skip]
        let cases = [
            ("balance", "UPDATE _norn_quantity_balance SET posted = '11' WHERE account = 'lot'"),
            ("balance and history", "UPDATE _norn_quantity_balance SET posted = '11' WHERE account = 'lot'; UPDATE _norn_quantity_history SET posted = '11' WHERE account = 'lot'"),
            ("hold", "UPDATE _norn_quantity_balance SET held = '0'; UPDATE _norn_quantity_history SET held = '0'"),
            ("timer", "DELETE FROM _norn_timer WHERE timer_id LIKE 'norn.quantity.expiry/%'"),
        ];
        for (name, sql) in cases {
            let path = fixture.copy(name);
            execute(&path, sql);
            assert!(open(&path).is_err() && genesis(&path).is_err(), "{name}");
        }
        let path = fixture.path();
        let mut store = open(&path).expect("quantity tail");
        until(
            &store,
            |s| matches!(s, ScrubStatus::Verifying { phase: "history", verified, target, .. } if verified == target),
        );
        for (n, id) in [(128, "tail-one"), (129, "tail-two")] {
            quantity(&mut store, n, post(0, id, "fund", funding));
            assert!(matches!(store.scrub_step(), ScrubStatus::Verifying { .. }));
        }
        assert_eq!(store.scrub_to_end(), ScrubStatus::Idle);
        assert_eq!(store.verified_head().expect("verified tail").commits, 130);
    }
}
