use norn_ir::quantity_ledger::{
    QUANTITY_CELL_VERSION, QuantityOperation, QuantityRequest, QuantityResolution, QuantitySlice,
};
use norn_kernel::quantity::{QuantityError, ReservationStatus};

use super::{apply, balance_versions, expiry_timer_id, plan_batch};
use crate::engine::{SqlEngine, SqlRow};
use crate::store::{EffectRow, QuantityBatch, TimerEntry};
use crate::suites::quantity_support as fixture;
use crate::{CellError, CommitBatch, HostStore, MAIN_WORLD, Model, Receipt};

pub(super) type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

pub(super) const SCOPE: &str = "tenant/dev";

fn define(ledger: &str) -> QuantityRequest {
    QuantityRequest {
        ledger_id: ledger.into(),
        ..fixture::define()
    }
}

pub(super) fn post(ledger: &str, id: &str, template: &str, amount: i128) -> QuantityRequest {
    QuantityRequest {
        ledger_id: ledger.into(),
        ..fixture::post(0, id, template, amount)
    }
}

fn reserve(ledger: &str, id: &str, amount: i128, expires_at: u64) -> QuantityRequest {
    QuantityRequest {
        ledger_id: ledger.into(),
        ..fixture::reserve(0, id, amount, expires_at)
    }
}

fn partial_post(ledger: &str, reservation_id: &str, posting_id: &str) -> QuantityRequest {
    QuantityRequest {
        version: QUANTITY_CELL_VERSION.into(),
        ledger_id: ledger.into(),
        balance_versions: Vec::new(),
        operation: QuantityOperation::PostReservation {
            reservation_id: reservation_id.into(),
            posting_id: posting_id.into(),
            resolution: QuantityResolution::Subset {
                legs: vec![
                    QuantitySlice {
                        leg_id: "out".into(),
                        amount_unscaled: "-3".into(),
                    },
                    QuantitySlice {
                        leg_id: "in".into(),
                        amount_unscaled: "3".into(),
                    },
                ],
            },
        },
    }
}

fn void_all(ledger: &str, reservation_id: &str) -> QuantityRequest {
    QuantityRequest {
        version: QUANTITY_CELL_VERSION.into(),
        ledger_id: ledger.into(),
        balance_versions: Vec::new(),
        operation: QuantityOperation::Void {
            reservation_id: reservation_id.into(),
            resolution: QuantityResolution::All,
        },
    }
}

pub(super) fn fence_all(
    store: &HostStore,
    mut requests: Vec<QuantityRequest>,
) -> TestResult<Vec<QuantityRequest>> {
    for request in &mut requests {
        request.balance_versions = balance_versions(&store.conn, MAIN_WORLD, request)?;
    }
    Ok(requests)
}

pub(super) fn make_batch(
    key: &str,
    logical_time: u64,
    requests: Option<Vec<QuantityRequest>>,
    effects: Vec<EffectRow>,
) -> CommitBatch {
    CommitBatch {
        world: MAIN_WORLD.into(),
        scope: SCOPE.into(),
        logical_time,
        idempotency_key: Some(key.into()),
        quantity: requests.map(QuantityBatch),
        effects,
        ..CommitBatch::default()
    }
}

pub(super) fn commit(store: &mut HostStore, batch: &CommitBatch) -> TestResult<Receipt> {
    Ok(store
        .commit_probed_unchecked(batch, &mut |_| Ok(()))?
        .receipt()
        .clone())
}

pub(super) fn seeded_store(ledgers: &[&str]) -> TestResult<HostStore> {
    let mut store = HostStore::open_in_memory(Model::from_definitions(&[], &[])?)?;
    store.bind("scope", SCOPE)?;
    let defs = ledgers.iter().map(|ledger| define(ledger)).collect();
    commit(&mut store, &make_batch("def", 10, Some(defs), Vec::new()))?;
    let funds = fence_all(
        &store,
        ledgers
            .iter()
            .map(|ledger| post(ledger, &format!("fund-{ledger}"), "fund", 10))
            .collect(),
    )?;
    commit(&mut store, &make_batch("fund", 20, Some(funds), Vec::new()))?;
    Ok(store)
}

fn timer_ids(store: &HostStore) -> Result<Vec<String>, CellError> {
    store
        .conn
        .query(
            r#"SELECT "timer_id" FROM "_norn_timer" ORDER BY "timer_id""#,
            &[],
        )?
        .into_iter()
        .map(|row| SqlRow(row).get::<String>(0))
        .collect()
}

fn assert_quantity_error(err: &CellError, expected: &QuantityError) -> TestResult {
    let CellError::Quantity(actual) = err else {
        return Err(format!("expected {expected:?}, got {err:?}").into());
    };
    assert_eq!(actual, expected);
    Ok(())
}

#[test]
fn plan_batch_rejects_empty_duplicate_and_partial_failure_before_writes() -> TestResult {
    let store = seeded_store(&["alpha", "beta"])?;
    let snapshot = store.read().dump()?;

    let none_batch = make_batch("none", 30, None, Vec::new());
    assert!(plan_batch(&store.conn, &none_batch)?.is_none());

    let empty_batch = make_batch("empty", 30, Some(Vec::new()), Vec::new());
    let Err(err) = plan_batch(&store.conn, &empty_batch) else {
        return Err("expected InvalidContract for empty batch".into());
    };
    assert_quantity_error(&err, &QuantityError::InvalidContract)?;

    let dup_reqs = fence_all(
        &store,
        vec![
            post("alpha", "p1", "ship", 2),
            post("alpha", "p2", "ship", 3),
        ],
    )?;
    let dup_batch = make_batch("dup", 30, Some(dup_reqs), Vec::new());
    let Err(err) = plan_batch(&store.conn, &dup_batch) else {
        return Err("expected InvalidContract for duplicate ledger".into());
    };
    assert_quantity_error(&err, &QuantityError::InvalidContract)?;

    let failing_second = fence_all(
        &store,
        vec![
            post("alpha", "p-ok", "ship", 2),
            post("beta", "p-over", "ship", 50),
        ],
    )?;
    let partial_batch = make_batch("partial", 30, Some(failing_second), Vec::new());
    let Err(err) = plan_batch(&store.conn, &partial_batch) else {
        return Err("expected InsufficientAvailable for second ledger".into());
    };
    assert_quantity_error(
        &err,
        &QuantityError::InsufficientAvailable {
            account: "lot".into(),
        },
    )?;

    assert_eq!(store.read().dump()?, snapshot);
    Ok(())
}

#[test]
fn multi_ledger_commit_preserves_ordered_results_and_exact_emitted_timer_order() -> TestResult {
    let mut store = seeded_store(&["alpha", "beta", "gamma"])?;
    let app_timer = EffectRow::Schedule {
        timer: TimerEntry {
            timer_id: "app.timer/1".into(),
            due: 900,
            timer: norn_ir::runtime::encode(&serde_json::json!({"kind": "app"}))?,
        },
    };
    let mixed = fence_all(
        &store,
        vec![
            reserve("alpha", "r-alpha", 5, 500),
            post("beta", "p-beta", "ship", 4),
            reserve("gamma", "r-gamma", 6, 600),
        ],
    )?;
    let receipt = commit(
        &mut store,
        &make_batch("mix", 30, Some(mixed), vec![app_timer]),
    )?;

    let alpha_timer = expiry_timer_id(MAIN_WORLD, "alpha", "r-alpha")?;
    let gamma_timer = expiry_timer_id(MAIN_WORLD, "gamma", "r-gamma")?;
    assert_eq!(
        receipt.body.scheduled,
        vec![
            "app.timer/1".to_owned(),
            alpha_timer.clone(),
            gamma_timer.clone(),
        ]
    );

    let results = receipt
        .body
        .quantity_result
        .as_ref()
        .ok_or("missing quantity_result")?;
    assert_eq!(results.len(), 3);
    assert_eq!(
        results
            .first()
            .and_then(|r| r.reservation.as_ref())
            .map(|(id, res)| (id.as_str(), res.status)),
        Some(("r-alpha", ReservationStatus::Open))
    );
    assert_eq!(
        results
            .get(1)
            .and_then(|r| r.posting.as_ref())
            .map(|(id, _)| id.as_str()),
        Some("p-beta")
    );
    assert!(results.get(1).is_some_and(|r| r.reservation.is_none()));
    assert_eq!(
        results
            .get(2)
            .and_then(|r| r.reservation.as_ref())
            .map(|(id, res)| (id.as_str(), res.status)),
        Some(("r-gamma", ReservationStatus::Open))
    );

    let mut expected_db_timers = vec!["app.timer/1".to_owned(), alpha_timer.clone(), gamma_timer];
    expected_db_timers.sort();
    assert_eq!(timer_ids(&store)?, expected_db_timers);

    let follow_up = fence_all(
        &store,
        vec![
            partial_post("alpha", "r-alpha", "p-alpha-part"),
            void_all("gamma", "r-gamma"),
        ],
    )?;
    let resolve_receipt = commit(
        &mut store,
        &make_batch("resolve", 40, Some(follow_up), Vec::new()),
    )?;
    assert_eq!(resolve_receipt.body.scheduled, vec![alpha_timer.clone()]);

    let mut remaining_db_timers = vec!["app.timer/1".to_owned(), alpha_timer];
    remaining_db_timers.sort();
    assert_eq!(timer_ids(&store)?, remaining_db_timers);
    Ok(())
}

#[test]
fn apply_batch_returns_ordered_results_and_exact_emitted_timers() -> TestResult {
    let store = seeded_store(&["alpha", "beta"])?;
    let reqs = fence_all(
        &store,
        vec![
            reserve("alpha", "r-direct", 4, 500),
            post("beta", "p-direct", "ship", 2),
        ],
    )?;
    let batch = make_batch("direct", 30, Some(reqs), Vec::new());
    let planned = plan_batch(&store.conn, &batch)?.ok_or("expected planned batch")?;
    let (results, expiry_timers) = apply(planned, 99)?.into_parts();

    let expected_timer = expiry_timer_id(MAIN_WORLD, "alpha", "r-direct")?;
    assert_eq!(expiry_timers, vec![expected_timer.clone()]);
    assert_eq!(timer_ids(&store)?, vec![expected_timer]);
    assert_eq!(results.len(), 2);
    assert_eq!(
        results
            .first()
            .and_then(|r| r.reservation.as_ref())
            .map(|(id, res)| (id.as_str(), res.status)),
        Some(("r-direct", ReservationStatus::Open))
    );
    assert_eq!(
        results
            .get(1)
            .and_then(|r| r.posting.as_ref())
            .map(|(id, _)| id.as_str()),
        Some("p-direct")
    );
    Ok(())
}

#[test]
fn checked_receipt_pairs_reject_incomplete_or_ambiguous_ledgers() -> TestResult {
    let mut store = seeded_store(&["alpha", "beta", "gamma"])?;
    let requests = fence_all(
        &store,
        vec![
            post("alpha", "first", "ship", 1),
            post("beta", "second", "ship", 2),
            post("gamma", "third", "ship", 3),
        ],
    )?;
    let receipt = commit(
        &mut store,
        &make_batch("postings", 30, Some(requests), Vec::new()),
    )?;
    assert_eq!(
        receipt
            .body
            .quantity_result("alpha")
            .and_then(|v| v.posting.as_ref())
            .map(|(id, _)| id.as_str()),
        Some("first")
    );
    let mut duplicate = receipt.clone();
    let crate::ReceiptQuantityRequests::Recorded(reqs) = &mut duplicate.body.quantity else {
        return Err("missing requests".into());
    };
    reqs.0.last_mut().ok_or("missing last request")?.ledger_id = "beta".into();
    let mut truncated = receipt.clone();
    let crate::ReceiptQuantityResults::Recorded(results) = &mut truncated.body.quantity_result
    else {
        return Err("missing results".into());
    };
    results.0.pop().ok_or("missing last result")?;
    let mut detached = receipt;
    detached.body.quantity = crate::ReceiptQuantityRequests::None;
    for invalid in [duplicate, truncated, detached] {
        assert!(invalid.body.quantity_result("alpha").is_none());
        assert!(invalid.body.quantity_result("beta").is_none());
        assert!(matches!(
            super::QuantityReplay::default().step_receipt(&invalid),
            Err(CellError::Quantity(QuantityError::Corrupt))
        ));
    }
    Ok(())
}
