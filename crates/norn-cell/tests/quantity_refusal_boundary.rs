#![allow(
    clippy::expect_used,
    missing_docs,
    reason = "quantity refusal boundary regression assertions"
)]

use super::quantity_support::{self, define, post, request, reserve};
use crate::hegel_support::{TestCase, cases, draw};
use norn_cell::test_door::TestCommit as _;
use norn_cell::{CellError, CommitBatch, CommitOutcome, HostStore, Model, StoreOptions};
use norn_ir::quantity_ledger::{
    QuantityOperation, QuantityRequest, QuantityResolution, QuantitySlice,
};
use norn_kernel::quantity::{
    QuantityError, QuantityState, prepare_quantity, quantity_balance_keys,
};

fn model() -> Model {
    Model::from_definitions(&[], &[]).expect("model")
}
fn commit(
    store: &mut HostStore,
    q: &QuantityRequest,
    key: &str,
    now: u64,
) -> Result<CommitOutcome, CellError> {
    store.commit(&CommitBatch {
        world: "main".into(),
        scope: "tenant/dev".into(),
        logical_time: now,
        idempotency_key: Some(key.into()),
        quantity: Some(q.clone().into()),
        ..CommitBatch::default()
    })
}
fn fenced(store: &mut HostStore, q: &QuantityRequest, key: &str, now: u64) -> CommitOutcome {
    let mut q = q.clone();
    q.balance_versions = store
        .read()
        .quantity_balance_versions("main", &q)
        .expect("deps");
    commit(store, &q, key, now).expect("commit")
}
fn subset(q: i128) -> QuantityResolution {
    QuantityResolution::Subset {
        legs: [("out", q.checked_neg().expect("neg")), ("in", q)]
            .into_iter()
            .map(|(id, n)| QuantitySlice {
                leg_id: id.into(),
                amount_unscaled: n.to_string(),
            })
            .collect(),
    }
}
fn assert_refusal(store: &mut HostStore, q: &QuantityRequest, now: u64, expected: &QuantityError) {
    let (res_id, post_id) = match &q.operation {
        QuantityOperation::PostReservation {
            reservation_id,
            posting_id,
            ..
        } => (reservation_id, Some(posting_id)),
        QuantityOperation::Void { reservation_id, .. }
        | QuantityOperation::Expire { reservation_id } => (reservation_id, None),
        QuantityOperation::Define { .. }
        | QuantityOperation::Post { .. }
        | QuantityOperation::Reserve { .. }
        | QuantityOperation::Reverse { .. } => unreachable!("resolution"),
    };
    let r = store.read();
    let state = QuantityState {
        version: r.quantity_version("main", "stock").expect("v"),
        pack: Some(quantity_support::pack()),
        reservation: r
            .quantity_reservation("main", "stock", res_id)
            .expect("res"),
        identity_exists: post_id
            .is_some_and(|p| r.quantity_posting("main", "stock", p).expect("p").is_some()),
        ..QuantityState::default()
    };
    assert_eq!(quantity_balance_keys(q, &state), Err(expected.clone()));
    assert_eq!(
        prepare_quantity(q, &state, now).expect_err("pure"),
        *expected
    );
    let before = store.read().dump().expect("before");
    assert!(
        matches!(commit(store, q, "refuse", now), Err(CellError::Quantity(e)) if &e == expected)
    );
    assert_eq!(store.read().dump().expect("after"), before);
}

#[hegel::test(cases(6))]
fn quantity_refusal_boundary_matrix_matches_discovery_and_admission(tc: TestCase) {
    let amt = draw(&tc, 2i128..10);
    let dir = tempfile::tempdir().expect("dir");
    let path = dir.path().join("cell.sqlite");
    let mut store = HostStore::open(&path, model(), StoreOptions::default()).expect("open");
    store.bind("scope", "tenant/dev").expect("scope");
    fenced(&mut store, &define(), "def", 0);
    fenced(&mut store, &post(0, "fund", "fund", 20), "fund", 0);

    // Missing reservation refuses as Terminal identically across discovery, prepare, and commit
    let missing = request(
        0,
        QuantityOperation::PostReservation {
            reservation_id: "missing".into(),
            posting_id: "p1".into(),
            resolution: QuantityResolution::All,
        },
    );
    assert_refusal(&mut store, &missing, 1, &QuantityError::Terminal);

    // Open reservation rejects invalid subset > remaining
    fenced(&mut store, &reserve(0, "r", amt, 50), "res", 1);
    let over = request(
        0,
        QuantityOperation::PostReservation {
            reservation_id: "r".into(),
            posting_id: "p-over".into(),
            resolution: subset(amt.saturating_add(1)),
        },
    );
    assert_refusal(&mut store, &over, 2, &QuantityError::InvalidContract);

    // Post all -> terminal; subsequent void/expire refuse as Terminal
    fenced(
        &mut store,
        &request(
            0,
            QuantityOperation::PostReservation {
                reservation_id: "r".into(),
                posting_id: "p-done".into(),
                resolution: QuantityResolution::All,
            },
        ),
        "done",
        3,
    );
    for op in [
        QuantityOperation::Void {
            reservation_id: "r".into(),
            resolution: QuantityResolution::All,
        },
        QuantityOperation::Expire {
            reservation_id: "r".into(),
        },
    ] {
        assert_refusal(&mut store, &request(0, op), 60, &QuantityError::Terminal);
    }
    store.read().verify_ledger().expect("ledger intact");
}
