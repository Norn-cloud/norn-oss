//! HOST-READ-2 correspondences: per-row authorization before data quality, so
//! no page, count or cursor discloses rows the principal cannot read.
#![cfg(not(target_arch = "wasm32"))]
#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::indexing_slicing,
    missing_docs,
    reason = "object read correspondence"
)]
use super::query_support;

use super::hosted_read::Mapping;
use super::query_support::governed::GovernedCommit as _;
use super::query_support::{TYPE, capture_quality, fixture, fixture_writes, put};
use norn_api::ManualClock;
use norn_api::authz::{AccessRequest, Authorizer, ReadCapability, ReadRequest};
use norn_api::host::DevHost;
use norn_api::object_query::ObjectQueryParams;
use norn_api::object_routes::{
    ObjectAccess, get_object, get_object_page, get_object_query, uniform_gate,
};
use norn_api::privacy::DisclosedObjectPage;
use norn_api::refusal::Refusal;
use norn_api::scope::{CellScope, ScopeQuery};
use norn_api::source_acl::SourceAclMirror;
use norn_cell::engine::{NativeEngine, SqlValue};
use norn_cell::{CellError, HostStore, Model, ObjectRecord, StoreOptions};
use norn_kernel::authz::AccessRequest as PdpRequest;
use serde_json::json;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::Ordering::SeqCst;

const HIDDEN: &str = "SYN-MELT-15-0";
const QUARANTINED: &str = "SYN-MELT-15-1";

use crate::cell_fixture::demo_query as scope;
use crate::cell_fixture::demo_scope as physical;

/// `reader` reads every row; `partial` is denied Values on one row.
struct Policy;
impl Authorizer for Policy {
    fn authorize(&self, _: &AccessRequest<'_>) -> Result<(), Refusal> {
        Ok(())
    }
    fn read(&self, request: &ReadRequest<'_>) -> Result<(), Refusal> {
        let actor = request.access.principal().subject_id.as_str();
        let resource = request.access.resource().id.as_str();
        let deny = || Err(Refusal::invalid("private policy diagnostic"));
        let allowed = match actor {
            "reader" => true,
            "partial" => !(request.capability == ReadCapability::Values && resource == HIDDEN),
            _ => false,
        };
        if allowed { Ok(()) } else { deny() }
    }
}

/// The conversions' model with the recovery-bound law, and its object type.
fn quality_model() -> (Model, norn_ir::ObjectTypeDef) {
    let (base, _, _) = fixture();
    let mut object = base.model().object_types().next().unwrap().clone();
    object.invariants =
        serde_json::from_str(include_str!("../../../fixtures/law-ir/recovery-bound.json"))
            .expect("typed recovery bound");
    (
        Model::from_definitions(std::slice::from_ref(&object), &[]).unwrap(),
        object,
    )
}

/// The scrap-yield conversions with a recovery-bound law; one record arrives
/// from a source that breaks it and is quarantined by a real finding.
fn host() -> (DevHost<NativeEngine>, tempfile::TempDir) {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("cell.sqlite");
    let (model, object) = quality_model();
    let artifact = crate::cell_fixture::conversion_entity(&object);
    let key = physical().key();
    {
        let mut store = HostStore::open(&path, model.clone(), StoreOptions::default()).unwrap();
        crate::cell_fixture::install_fixture(
            &mut store,
            &model,
            &key,
            serde_json::to_string(&vec![artifact]).unwrap(),
            "synthetic-quality-v1",
            query_support::CLOCK,
        )
        .unwrap();
        let rows = fixture_writes();
        let batch = crate::cell_fixture::writes(key.clone(), query_support::CLOCK, rows);
        store.commit(&batch).unwrap();
        let mut cell = norn_cell::SqliteCell::new(store, &key, |_| BTreeMap::new()).unwrap();
        capture_quality(&mut cell, 80_000, "bad-source");
    }
    let store = HostStore::open(&path, model, StoreOptions::default()).unwrap();
    let host = DevHost::from_store(store, physical(), |command| command.payload.clone())
        .unwrap()
        .with_authorizer(Policy);
    (host, directory)
}

fn all_pages(host: &DevHost<NativeEngine>, actor: &str, limit: usize) -> Vec<DisclosedObjectPage> {
    let (mut pages, mut after) = (Vec::new(), None::<String>);
    loop {
        let page = get_object_page(
            host,
            &scope(),
            Some(actor),
            TYPE,
            after.as_deref(),
            limit,
            &Mapping,
        )
        .unwrap();
        after.clone_from(&page.scanned_through);
        pages.push(page);
        if after.is_none() {
            return pages;
        }
    }
}

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(6))]
    #[test]
    fn an_unreadable_row_is_absent_from_records_counts_and_cursors(generated in 1_usize..=100) {
        let (host, _dir) = host();
        for limit in [1, generated] {
            let pages = all_pages(&host, "partial", limit);
            for page in &pages {
                assert!(page.records.iter().all(|r| r.id != HIDDEN), "limit {limit}");
                assert_ne!(page.scanned_through.as_deref(), Some(HIDDEN), "{limit}");
                let wire = serde_json::to_string(page).unwrap();
                assert!(!wire.contains(HIDDEN), "limit {limit}: {wire}");
            }
            let total: usize = pages.iter().map(|p| p.records.len()).sum();
            assert_eq!(total, fixture_writes().len().saturating_sub(2), "limit {limit}");
        }
    }
    #[test]
    fn live_object_routes_keep_refusals_opaque(generated in "law_[a-z]{4,10}") {
        let ((host, _dir), local) = (host(), scope());
        let get = |actor, kind, id| get_object(&host, &scope(), Some(actor), kind, id, &Mapping);
        assert_eq!(get("reader", TYPE, HIDDEN).unwrap().id, HIDDEN);
        let absent = get("reader", TYPE, "SYN-NOT-THERE").unwrap_err();
        assert_eq!(absent.status, 404);
        let absent = serde_json::to_value(absent).unwrap();
        for (actor, kind, id) in
        [("partial", TYPE, HIDDEN), ("reader", TYPE, QUARANTINED), ("reader", "demo.Other", HIDDEN)]
        {
            assert_eq!(serde_json::to_value(get(actor, kind, id).unwrap_err()).unwrap(), absent);
        }
        let page = |query, actor| get_object_page(&host, query, actor, TYPE, None, 10, &Mapping);
        let denied = serde_json::to_string(&page(&local, None).unwrap_err()).unwrap();
        let foreign = ScopeQuery { org_id: Some("org_other".into()), ..scope() };
        for (query, actor) in [(&local, generated.as_str()), (&foreign, "reader")] {
            for refused in [
                page(query, Some(actor)).unwrap_err(),
                get_object(&host, query, Some(actor), TYPE, HIDDEN, &Mapping).unwrap_err(),
            ] {
                assert_eq!(serde_json::to_string(&refused).unwrap(), denied);
            }
        }
        assert!(!denied.contains("org_demo") && !denied.contains("private policy"));
    }
}

/// Source ACLs narrow every read: a source-unauthorized, revoked, stale or
/// uncleared-marking row is absent from objects, pages and grids even where
/// Norn allows it, and Norn still denies what the source allows.
#[test]
fn oracle_source_acls_intersect_reads_pages_and_grids_strictest_wins() {
    let ((host, _dir), query) = (host(), ObjectQueryParams::default());
    let mirror = Arc::new(SourceAclMirror::new(Arc::new(ManualClock::at(10_000))));
    let host = host.with_source_acl(Arc::clone(&mirror));
    let bind = |id: &str, kind: &str, key: &str| json!({"externalId": id, "kind": kind, "nornKey": key, "evidence": "ok"});
    let mapping = serde_json::from_value(
        json!({"connectorId": "drive", "sourceSystem": "docs", "dataset": "rows",
        "freshnessTtlMs": 5000, "sourceObjectIdField": "id", "aclVersionField": "v", "syncedAtField": "at",
        "markings": [{"label": "Secret", "marking": "pii.contact"}], "bindings": [bind("u-reader", "principal", "reader"),
            bind("u-partial", "principal", "partial"), bind("g-team", "group", "team")]}),
    )
    .unwrap();
    mirror.govern(TYPE, &mapping).unwrap();
    let team = ["reader", "partial"].map(str::to_owned).into();
    mirror.set_group_members("team", &team).unwrap();
    mirror.revoke_membership("team", "partial").unwrap();
    let rows = [
        json!(["SYN-MELT-00-0", "u-reader", 9000, [], [2, 0]]),
        json!(["SYN-MELT-00-1", "g-team", 9000, [], [2, 0]]),
        json!(["SYN-MELT-00-2", "g-team", 1000, [], [0, 0]]),
        json!(["SYN-MELT-00-3", "g-team", 9000, ["Secret"], [0, 0]]),
        json!(["SYN-MELT-00-4", "u-partial", 9000, [], [0, 2]]),
        json!([HIDDEN, "u-partial", 9000, [], [0, 1]]),
        json!([":all", "u-reader", 9000, [], []]),
        json!([TYPE, "u-reader", 9000, [], []]),
    ];
    for row in &rows {
        let envelope = json!({"connectorId": "drive", "sourceSystem": "docs", "sourceObjectId": row[0], "aclVersion": "1",
            "syncedAtMs": row[2], "freshnessTtlMs": 5000, "readers": [row[1]], "sensitivityMarkings": row[3]});
        let (id, envelope) = (row[0].as_str().unwrap(), serde_json::from_value(envelope));
        let recorded = mirror.record(TYPE, id, envelope.unwrap());
        assert_eq!(recorded.is_err(), row[4] == json!([]), "{id}");
    }
    let rows = &rows[..6];
    let get = |actor, id| get_object(&host, &scope(), Some(actor), TYPE, id, &Mapping);
    for (at, actor, read, listed) in [(0_usize, "reader", 2, 2), (1, "partial", 1, 2)] {
        let pages = all_pages(&host, actor, 2);
        let grid = get_object_query(&host, &scope(), Some(actor), TYPE, &query, &Mapping).unwrap();
        let wire =
            [serde_json::to_string(&pages), serde_json::to_string(&grid)].map(Result::unwrap);
        let total: usize = pages.iter().map(|page| page.records.len()).sum();
        assert_eq!((total, grid.records.len()), (read, listed), "{actor}");
        for row in rows {
            let (id, level) = (row[0].as_str().unwrap(), row[4][at].as_u64().unwrap());
            let quoted = format!("\"{id}\"");
            assert_eq!(get(actor, id).is_ok(), level == 2, "{actor} {id}");
            let seen = wire.each_ref().map(|wire| wire.contains(&quoted));
            assert_eq!(seen, [level == 2, level >= 1], "{actor} {id}");
        }
        assert!(uniform_gate(&host, &scope(), Some(actor), TYPE, &Mapping).is_err());
    }
    mirror.invalidate("SYN-MELT-00-0", 9_500).unwrap();
    assert_eq!(get("reader", "SYN-MELT-00-0").unwrap_err().status, 404);
    mirror.govern(TYPE, &mapping).unwrap();
    assert_eq!(get("reader", "SYN-MELT-00-0").unwrap_err().status, 404);
}

/// Writes through a second connection between or inside read sections.
/// Exercise both ledger commits and receipt-less evidence intake.
struct SnapshotWrite {
    path: std::path::PathBuf,
    model: Model,
    inside: Option<usize>,
    sections: std::sync::atomic::AtomicUsize,
    effect: WriteEffect,
    heads: std::sync::Mutex<Option<(u64, u64)>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WriteEffect {
    Commit,
    Intake,
}

impl ObjectAccess for SnapshotWrite {
    fn access(
        &self,
        scope: &CellScope,
        actor: &str,
        capability: ReadCapability,
        object_type: &str,
        row: Option<&ObjectRecord>,
    ) -> Result<PdpRequest, Refusal> {
        if self.inside.is_none() && row.is_some() && self.sections.fetch_add(1, SeqCst) == 0 {
            self.inject();
        }
        Mapping.access(scope, actor, capability, object_type, row)
    }

    fn within_snapshot(&self) {
        if let Some(inside) = self.inside
            && self.sections.fetch_add(1, SeqCst) == inside
        {
            self.inject();
        }
    }
}

impl SnapshotWrite {
    fn inject(&self) {
        let mut store = HostStore::open(&self.path, self.model.clone(), StoreOptions::default())
            .expect("second connection");
        let before = store.read().head_commit_seq().expect("head");
        match self.effect {
            WriteEffect::Commit => {
                let row = put("SYN-INSIDE", 1_000, 900, "2026-07-10T12:00:00Z", "gold");
                let writes = crate::cell_fixture::writes(
                    physical().key(),
                    query_support::CLOCK + 20_000_000,
                    vec![row],
                );
                store.commit(&writes).expect("commit inside the section");
            }
            WriteEffect::Intake => store.bind("probe", "receipt-less").expect("intake"),
        }
        let after = store.read().head_commit_seq().expect("head");
        *self.heads.lock().expect("heads") = Some((before, after));
    }
}

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(6))]
    #[test]
    fn writes_between_or_inside_snapshot_reads_refuse_the_page(generated in 80_usize..=100) {
        for (inside, effect) in [
            (None, WriteEffect::Commit),
            (Some(0), WriteEffect::Commit),
            (Some(0), WriteEffect::Intake),
            (Some(1), WriteEffect::Commit),
            (Some(1), WriteEffect::Intake),
        ] {
            let (host, dir) = host();
            let writes = SnapshotWrite {
                path: dir.path().join("cell.sqlite"),
                model: quality_model().0,
                inside,
                sections: std::sync::atomic::AtomicUsize::new(0),
                effect,
                heads: std::sync::Mutex::new(None),
            };
            let page = |access: &dyn ObjectAccess| {
                get_object_page(&host, &scope(), Some("reader"), TYPE, None, generated, access)
            };
            let refused = page(&writes).unwrap_err();
            assert_eq!(
                (refused.status, refused.code.as_str(), refused.retryable),
                (409, "object.snapshot_moved", true),
                "{effect:?}, section {inside:?}"
            );
            let (before, after) = writes.heads.lock().expect("heads").expect("write happened");
            assert_eq!(before == after, effect == WriteEffect::Intake);
            if effect == WriteEffect::Commit {
                let read = page(&Mapping).unwrap();
                assert!(read.records.iter().any(|r| r.id == "SYN-INSIDE"));
            }
        }
    }
}

/// Forwarding wrapper declaring `Revisioned` without `read_cache_revision`.
struct NoRevision(NativeEngine);
impl norn_cell::engine::SqlEngine for NoRevision {
    fn definition_writes<T>(
        &self,
        f: impl FnOnce() -> Result<T, CellError>,
    ) -> Result<T, CellError> {
        self.0.definition_writes(f)
    }
    fn execute(&self, sql: &str, params: &[SqlValue]) -> Result<(), CellError> {
        self.0.execute(sql, params)
    }
    fn query(&self, sql: &str, params: &[SqlValue]) -> Result<Vec<Vec<SqlValue>>, CellError> {
        self.0.query(sql, params)
    }
    fn execute_batch(&self, sql: &str) -> Result<(), CellError> {
        self.0.execute_batch(sql)
    }
    fn transaction<T, X: From<CellError>>(&self, f: impl FnOnce() -> Result<T, X>) -> Result<T, X> {
        self.0.transaction(f)
    }
    norn_cell::forward_sql_read_isolation!(0);
}

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(6))]
    #[test]
    fn a_revisioned_engine_without_a_revision_refuses_the_page(generated in 80_usize..=100) {
        let (_native, dir) = host();
        let opts = norn_cell::StoreOptions::default();
        let engine = NoRevision(NativeEngine::open(&dir.path().join("cell.sqlite"), opts).unwrap());
        let store = HostStore::from_engine(engine, quality_model().0).unwrap();
        let host = DevHost::from_store(store, physical(), |cmd| cmd.payload.clone()).unwrap().with_authorizer(Policy);
        let r = get_object_page(&host, &scope(), Some("reader"), TYPE, None, generated, &Mapping).unwrap_err();
        assert_eq!((r.status, r.code.as_str()), (503, "object.snapshot_unavailable"));
    }
}
