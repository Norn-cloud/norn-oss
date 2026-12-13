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
use hegel::generators as gs;

use super::hosted_read::Mapping;
use super::query_support::governed::GovernedCommit as _;
use super::query_support::{TYPE, capture_quality, fixture, fixture_writes, put};
use norn_api::authz::{AccessRequest, Authorizer, ReadCapability, ReadRequest};
use norn_api::host::DevHost;
use norn_api::object_routes::{ObjectAccess, get_object, get_object_page};
use norn_api::privacy::DisclosedObjectPage;
use norn_api::refusal::Refusal;
use norn_api::scope::{CellScope, ScopeQuery};
use norn_cell::engine::NativeEngine;
use norn_cell::{HostStore, Model, ObjectRecord, StoreOptions};
use norn_kernel::authz::AccessRequest as PdpRequest;
use std::collections::BTreeMap;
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

#[hegel::test(crate::hegel_cases(6))]
fn an_unreadable_row_is_absent_from_records_counts_and_cursors(tc: hegel::TestCase) {
    let generated = tc.draw(crate::ints::<usize>(1, 100));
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
        assert_eq!(
            total,
            fixture_writes().len().saturating_sub(2),
            "limit {limit}"
        );
    }
}

#[hegel::test(crate::hegel_cases(8))]
fn object_reads_disclose_only_readable_rows_and_refuse_indistinguishably(tc: hegel::TestCase) {
    let actor = [None, Some("reader"), Some("partial"), Some("stranger")]
        [tc.draw(crate::ints::<usize>(0, 3))];
    let id = [HIDDEN, QUARANTINED, "SYN-NOT-THERE"][tc.draw(crate::ints::<usize>(0, 2))];
    let (kind_ok, scope_ok) = (tc.draw(gs::booleans()), tc.draw(gs::booleans()));
    let (host, _dir) = host();
    let query = ScopeQuery {
        org_id: Some(if scope_ok { "org_demo" } else { "org_other" }.into()),
        ..scope()
    };
    let kind = if kind_ok { TYPE } else { "demo.Other" };
    let wire = |r: Refusal| serde_json::to_string(&r).unwrap();
    let denied =
        wire(get_object_page(&host, &scope(), None, TYPE, None, 10, &Mapping).unwrap_err());
    let absent = get_object(
        &host,
        &scope(),
        Some("reader"),
        TYPE,
        "SYN-NOT-THERE",
        &Mapping,
    );
    let absent = wire(absent.unwrap_err());
    assert!(!denied.contains("org_demo") && !denied.contains("private policy"));
    let known = matches!(actor, Some("reader" | "partial"));
    let visible = scope_ok && kind_ok && id == HIDDEN && actor == Some("reader");
    let page = get_object_page(&host, &query, actor, TYPE, None, 10, &Mapping);
    assert_eq!(
        page.map_err(wire).err(),
        (!(scope_ok && known)).then(|| denied.clone())
    );
    match get_object(&host, &query, actor, kind, id, &Mapping) {
        Ok(record) => assert!(visible && record.id == HIDDEN),
        Err(r) if scope_ok && known => assert!(!visible && wire(r) == absent),
        Err(r) => assert_eq!(wire(r), denied),
    }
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

#[hegel::test(crate::hegel_cases(6))]
fn writes_between_or_inside_snapshot_reads_refuse_the_page(tc: hegel::TestCase) {
    let inside = [None, Some(0), Some(1)][tc.draw(crate::ints::<usize>(0, 2))];
    let intake = inside.is_some() && tc.draw(gs::booleans());
    let effect = if intake {
        WriteEffect::Intake
    } else {
        WriteEffect::Commit
    };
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
        let read = page(&Mapping).unwrap();
        assert!(read.records.iter().any(|r| r.id == "SYN-INSIDE"));
    }
}
