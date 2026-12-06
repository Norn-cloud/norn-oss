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
use norn_api::authz::{AccessRequest, Authorizer, ReadCapability, ReadRequest};
use norn_api::host::DevHost;
use norn_api::object_routes::{ObjectAccess, get_object, get_object_page};
use norn_api::refusal::Refusal;
use norn_api::scope::{CellScope, ScopeQuery};
use norn_cell::engine::NativeEngine;
use norn_cell::{CellStore, CommitBatch, MAIN_WORLD, Model, ObjectRecord, StoreOptions};
use norn_kernel::authz::AccessRequest as PdpRequest;
use serde_json::json;
use std::collections::BTreeMap;

const HIDDEN: &str = "SYN-MELT-15-0";
const QUARANTINED: &str = "SYN-MELT-15-1";
/// The only rows `few` may read.
const FEW: [&str; 3] = ["SYN-MELT-00-0", "SYN-MELT-05-0", "SYN-MELT-10-0"];

fn physical() -> CellScope {
    CellScope {
        org_id: "org_demo".into(),
        environment_id: "dev".into(),
    }
}
fn scope() -> ScopeQuery {
    ScopeQuery {
        org_id: Some("org_demo".into()),
        environment_id: Some("dev".into()),
    }
}

/// `reader` reads every row; `partial` is denied Values on one row; `few`
/// reads the collection and only the rows in [`FEW`].
struct Policy;
impl Authorizer for Policy {
    fn authorize(&self, _: &AccessRequest<'_>) -> Result<(), Refusal> {
        Ok(())
    }
    fn read(&self, request: &ReadRequest<'_>) -> Result<(), Refusal> {
        let actor = request.access.principal().subject_id.as_str();
        let hidden = actor == "partial"
            && request.capability == ReadCapability::Values
            && request.access.resource().id == HIDDEN;
        let resource = request.access.resource().id.as_str();
        let withheld = match actor {
            "nopop" => request.capability == ReadCapability::Population && resource == HIDDEN,
            "noq" => request.capability == ReadCapability::Values && resource == QUARANTINED,
            _ => false,
        };
        if ["nopop", "noq"].contains(&actor) {
            return if withheld {
                Err(Refusal::invalid("private policy diagnostic"))
            } else {
                Ok(())
            };
        }
        if actor == "few" {
            return if resource == TYPE || FEW.contains(&resource) {
                Ok(())
            } else {
                Err(Refusal::invalid("private policy diagnostic"))
            };
        }
        if ["reader", "partial"].contains(&actor) && !hidden {
            Ok(())
        } else {
            Err(Refusal::invalid("private policy diagnostic"))
        }
    }
}

/// The scrap-yield conversions with a recovery-bound law; one record arrives
/// from a source that breaks it and is quarantined by a real finding.
fn host() -> (DevHost<NativeEngine>, tempfile::TempDir) {
    host_with(0)
}

/// The conversions' model with the recovery-bound law, and its object type.
fn quality_model() -> (Model, norn_ir::ObjectTypeDef) {
    let (base, _, _) = fixture();
    let mut object = base.model().object_types().next().unwrap().clone();
    let mut encoded = serde_json::to_value(&object).unwrap();
    encoded["invariants"] = json!([{"id":"recovery_bound","expression":"self.recovered <= self.input","message":"Recovered mass exceeds source input"}]);
    object = serde_json::from_value(encoded).unwrap();
    (
        Model::from_definitions(std::slice::from_ref(&object), &[]).unwrap(),
        object,
    )
}

/// [`host`] with `hidden` extra conversions no fixture principal but `reader`
/// and `partial` may read; their ids sort before every fixture row.
fn host_with(hidden: usize) -> (DevHost<NativeEngine>, tempfile::TempDir) {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("cell.sqlite");
    let (model, object) = quality_model();
    let artifact = json!({"irVersion":"0.1","artifactId":"demo.Conversion.entity","kind":"entity","namespace":"demo","name":"Conversion","version":"0.1.0","lifecycle":"draft","scope":{"orgId":"org_demo","environmentId":"dev"},"dependencies":[],"provenance":{"source":"authoring_sdk"},"payload":{"entityVersion":"2.0","objectType":object}});
    let key = physical().key();
    {
        let mut store =
            CellStore::open(&path, model.clone(), norn_cell::StoreOptions::default()).unwrap();
        store
            .install_definitions(
                model.clone(),
                crate::cell_fixture::retained(
                    serde_json::to_string(&vec![artifact]).unwrap(),
                    "synthetic-quality-v1",
                    query_support::CLOCK,
                ),
                Some(0),
                &key,
            )
            .unwrap();
        store
            .commit(&CommitBatch {
                world: MAIN_WORLD.into(),
                scope: key.clone(),
                logical_time: query_support::CLOCK,
                writes: fixture_writes()
                    .into_iter()
                    .chain((0..hidden).map(|index| {
                        put(
                            &format!("SYN-HIDDEN-{index:05}"),
                            1_000,
                            900,
                            "2026-07-10T12:00:00Z",
                            "gold",
                        )
                    }))
                    .collect(),
                ..CommitBatch::default()
            })
            .unwrap();
        let mut cell = norn_cell::SqliteCell::new(store, &key, |_| BTreeMap::new()).unwrap();
        capture_quality(&mut cell, 80_000, "bad-source");
    }
    let store = CellStore::open(&path, model, norn_cell::StoreOptions::default()).unwrap();
    let host = DevHost::from_store(store, physical(), |command| command.payload.clone())
        .unwrap()
        .with_authorizer(Policy);
    (host, directory)
}

fn all_pages(
    host: &DevHost<NativeEngine>,
    actor: &str,
    limit: usize,
) -> Vec<norn_api::privacy::DisclosedObjectPage> {
    let mut pages = Vec::new();
    let mut after: Option<String> = None;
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

#[test]
fn an_unreadable_row_is_absent_from_records_counts_and_cursors() {
    let (host, _dir) = host();
    for limit in [1, 3, 7, 100] {
        let pages = all_pages(&host, "partial", limit);
        for page in &pages {
            assert!(page.records.iter().all(|r| r.id != HIDDEN), "limit {limit}");
            assert_ne!(
                page.scanned_through.as_deref(),
                Some(HIDDEN),
                "limit {limit}"
            );
            let wire = serde_json::to_string(page).unwrap();
            assert!(!wire.contains(HIDDEN), "limit {limit}: {wire}");
        }
        let total: usize = pages.iter().map(|p| p.records.len()).sum();
        assert_eq!(total, fixture_writes().len() - 2, "limit {limit}");
    }
}

#[test]
fn live_object_routes_keep_refusals_opaque() {
    let ((host, _dir), local) = (host(), scope());
    let get = |actor, kind, id| get_object(&host, &scope(), Some(actor), kind, id, &Mapping);
    assert_eq!(get("reader", TYPE, HIDDEN).unwrap().id, HIDDEN);
    let absent = get("reader", TYPE, "SYN-NOT-THERE").unwrap_err();
    assert_eq!(absent.status, 404);
    let absent = serde_json::to_value(absent).unwrap();
    for (actor, kind, id) in [
        ("partial", TYPE, HIDDEN),
        ("reader", TYPE, QUARANTINED),
        ("reader", "demo.Other", HIDDEN),
    ] {
        let refused = get(actor, kind, id).unwrap_err();
        assert_eq!(serde_json::to_value(refused).unwrap(), absent);
    }
    let page = |query, actor| get_object_page(&host, query, actor, TYPE, None, 10, &Mapping);
    let denied = serde_json::to_string(&page(&local, None).unwrap_err()).unwrap();
    let foreign = ScopeQuery {
        org_id: Some("org_other".into()),
        ..scope()
    };
    for (query, actor) in [(&local, "stranger"), (&foreign, "reader")] {
        let listed = page(query, Some(actor)).unwrap_err();
        let one = get_object(&host, query, Some(actor), TYPE, HIDDEN, &Mapping).unwrap_err();
        for refused in [listed, one] {
            assert_eq!(serde_json::to_string(&refused).unwrap(), denied);
        }
    }
    assert!(!denied.contains("org_demo") && !denied.contains("private policy"));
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
        if self.inside.is_none()
            && row.is_some()
            && self
                .sections
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
                == 0
        {
            self.inject();
        }
        Mapping.access(scope, actor, capability, object_type, row)
    }

    fn within_snapshot(&self) {
        if let Some(inside) = self.inside
            && self
                .sections
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
                == inside
        {
            self.inject();
        }
    }
}

impl SnapshotWrite {
    fn inject(&self) {
        let mut store = CellStore::open(&self.path, self.model.clone(), StoreOptions::default())
            .expect("second connection");
        let before = store.read().head_commit_seq().expect("head");
        match self.effect {
            WriteEffect::Commit => {
                let writes = crate::cell_fixture::writes(
                    physical().key(),
                    query_support::CLOCK + 20_000_000,
                    vec![put(
                        "SYN-INSIDE",
                        1_000,
                        900,
                        "2026-07-10T12:00:00Z",
                        "gold",
                    )],
                );
                store.commit(&writes).expect("commit inside the section");
            }
            WriteEffect::Intake => store.bind("probe", "receipt-less").expect("intake"),
        }
        let after = store.read().head_commit_seq().expect("head");
        *self.heads.lock().expect("heads") = Some((before, after));
    }
}

#[test]
fn writes_between_or_inside_snapshot_reads_refuse_the_page() {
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
            get_object_page(&host, &scope(), Some("reader"), TYPE, None, 100, access)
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
            assert!(
                page(&Mapping)
                    .unwrap()
                    .records
                    .iter()
                    .any(|row| row.id == "SYN-INSIDE")
            );
        }
    }
}

/// A forwarding wrapper that declares `Revisioned` but inherits the default
/// `read_cache_revision` (`None`): the declared guarantee is missing.
struct NoRevision(NativeEngine);
impl norn_cell::engine::SqlEngine for NoRevision {
    fn definition_writes<T>(
        &self,
        f: impl FnOnce() -> Result<T, norn_cell::CellError>,
    ) -> Result<T, norn_cell::CellError> {
        self.0.definition_writes(f)
    }

    fn execute(
        &self,
        sql: &str,
        params: &[norn_cell::engine::SqlValue],
    ) -> Result<(), norn_cell::CellError> {
        self.0.execute(sql, params)
    }
    fn query(
        &self,
        sql: &str,
        params: &[norn_cell::engine::SqlValue],
    ) -> Result<Vec<Vec<norn_cell::engine::SqlValue>>, norn_cell::CellError> {
        self.0.query(sql, params)
    }
    fn execute_batch(&self, sql: &str) -> Result<(), norn_cell::CellError> {
        self.0.execute_batch(sql)
    }
    fn transaction<T, X: From<norn_cell::CellError>>(
        &self,
        f: impl FnOnce() -> Result<T, X>,
    ) -> Result<T, X> {
        self.0.transaction(f)
    }
    norn_cell::forward_sql_read_isolation!(0);
}

/// An engine that declares revisions but returns none refuses the page: a
/// missing revision is never read as a stable snapshot.
#[test]
fn a_revisioned_engine_without_a_revision_refuses_the_page() {
    let (_native, dir) = host();
    let engine = NoRevision(
        NativeEngine::open(
            &dir.path().join("cell.sqlite"),
            norn_cell::StoreOptions::default(),
        )
        .unwrap(),
    );
    let store = CellStore::from_engine(engine, quality_model().0).unwrap();
    let host = DevHost::from_store(store, physical(), |command| command.payload.clone())
        .unwrap()
        .with_authorizer(Policy);
    let refused =
        get_object_page(&host, &scope(), Some("reader"), TYPE, None, 100, &Mapping).unwrap_err();
    assert_eq!(
        (refused.status, refused.code.as_str()),
        (503, "object.snapshot_unavailable")
    );
}
