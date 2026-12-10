//! An action timer and the disposition of its exact incarnation share a receipt.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use norn_api::actions::{ActionAnswer, ActionQuery, call_action, decode_action_request};
use norn_api::host::DevHost;
use norn_api::timers::{STUCK_RETRY_MS, next_due, run_due};
use norn_cell::engine::NativeEngine;
use norn_cell::{CellStore, CommitBatch, Consumption, FactWriteRow, MAIN_WORLD, StoreOptions};
use norn_ir::{ArtifactEnvelope, RuntimeValue};
use norn_kernel::{ACTION_CALL_TYPE, LogicalTime};
use serde_json::{Value, json};

use super::action_cell::admitted_store_on;
use super::cursor_fault::{FaultEngine, TempDb};
use super::query_support::governed::commit_owned;
use super::v2_actions::{Floor, demo_scope, refused};

type Checked = Result<(), Box<dyn std::error::Error>>;

fn call(host: &DevHost<FaultEngine>, action: &str, ids: &Value, now: u64) -> Checked {
    let query = ActionQuery {
        org_id: Some("org_demo".into()),
        environment_id: Some("dev".into()),
        version: None,
    };
    let body = json!({"idempotencyKey":"k", "input":{"ids":ids}}).to_string();
    let request = decode_action_request(&body).map_err(refused)?;
    let result = call_action(
        host,
        &query,
        Some("clerk"),
        action,
        &request,
        &Floor,
        LogicalTime::from_millis(now),
    )
    .map_err(refused)?;
    assert!(matches!(result, ActionAnswer::Receipt(_)));
    Ok(())
}

#[test]
fn expiry_is_atomic_after_a_store_failure_or_prior_confirmation() -> Checked {
    for confirmed in [false, true] {
        assert_timer_disposition(confirmed)?;
    }
    Ok(())
}

fn assert_timer_disposition(confirm: bool) -> Checked {
    let documents: Vec<Value> = serde_json::from_str(include_str!("fixtures/action_timer.json"))?;
    let artifacts: Vec<ArtifactEnvelope> = serde_json::from_value(documents.clone().into())?;
    let db = TempDb::new("action-timer")?;
    let inject = Arc::new(AtomicBool::new(false));
    let failures = Arc::new(AtomicUsize::new(0));
    let engine = FaultEngine::one_shot(
        NativeEngine::open(db.path(), StoreOptions::default())?,
        Arc::clone(&inject),
        Arc::clone(&failures),
    );
    let store = admitted_store_on(engine, &documents, |model| {
        norn_api::action_admission::prepare_action_model_for(model, &artifacts)
    });
    let model = store.model().clone();
    let values: norn_ir::RuntimeObject =
        serde_json::from_value(json!({"confirmed":false, "status":"open"}))?;
    let batch = CommitBatch {
        world: MAIN_WORLD.into(),
        scope: demo_scope().key(),
        logical_time: 2,
        writes: ["o1", "o2"]
            .map(|id| FactWriteRow::Put {
                object_type: "till.Order".into(),
                key: id.into(),
                values: values.clone(),
            })
            .to_vec(),
        ..Default::default()
    };
    let (store, _) = commit_owned(store, &batch)?;
    let host = DevHost::from_store(store, demo_scope(), |cmd| cmd.payload.clone())
        .map_err(refused)?
        .with_authorizer(Floor);
    call(&host, "till.settle", &json!({"order":"o1","other":"o2"}), 3)?;
    let due = 3 + 3_600_000;
    assert_eq!(next_due(&host).map_err(refused)?, Some(due));
    if confirm {
        call(&host, "till.confirm", &json!({"order":"o1"}), 4)?;
    }
    let before = host.verified_head().map_err(refused)?;
    let wake = |ms| run_due(&host, LogicalTime::from_millis(ms)).map_err(refused);
    assert_eq!(wake(due - 1)?.timers, 0);
    let at = if confirm {
        due
    } else {
        inject.store(true, Ordering::Release);
        let work = wake(due)?;
        assert_eq!(
            (work.timers, work.failed.len(), work.next),
            (0, 1, Some(due + STUCK_RETRY_MS))
        );
        assert_eq!(failures.load(Ordering::Acquire), 1);
        assert_eq!(host.verified_head().map_err(refused)?, before);
        due + STUCK_RETRY_MS
    };
    let work = wake(at)?;
    assert!(work.failed.is_empty(), "{:?}", work.failed);
    assert_eq!((work.timers, work.next), (1, None));
    assert_eq!(wake(at)?.timers, 0);
    let after = host.verified_head().map_err(refused)?;
    assert_eq!(Some(after.commits), before.commits.checked_add(1));
    let order = host
        .host_object("till.Order", "o1")
        .map_err(refused)?
        .ok_or("order")?;
    assert_eq!(
        order.get("status").and_then(RuntimeValue::as_str),
        Some(if confirm { "settled" } else { "expired" })
    );
    drop(host);
    let store = CellStore::open(db.path(), model, StoreOptions::default())?;
    let receipt = store
        .read()
        .receipt_at(after.commits)?
        .ok_or("timer receipt")?;
    let Some(Consumption::Timer {
        timer_id,
        incarnation,
    }) = receipt.body.consumed
    else {
        return Err("missing timer consumption".into());
    };
    assert_eq!(timer_id, "till.settle/k/timer/auto_expire");
    if confirm {
        assert_eq!(receipt.body.written, []);
        let events = store.read().ledger_page(before.seq, 2)?;
        let [entry] = events.as_slice() else {
            return Err("expected one refusal".into());
        };
        assert_eq!(entry.commit_seq, after.commits);
        assert_eq!(
            entry.event.get("code").and_then(RuntimeValue::as_str),
            Some("till.already_confirmed")
        );
    } else {
        let digest = norn_ir::canonical::domain_hash_hex(
            b"norn.action.timer/v1\0",
            &(timer_id, incarnation),
        )?;
        let key = format!("till.expire/norn.timer/{digest}");
        assert!(
            receipt
                .body
                .written
                .iter()
                .any(|r| r.object_type == ACTION_CALL_TYPE && r.key == key)
        );
        let call = store
            .read()
            .object(MAIN_WORLD, ACTION_CALL_TYPE, &key)?
            .ok_or("call")?;
        assert_eq!(
            call.values.get("actor").and_then(RuntimeValue::as_str),
            Some(norn_api::timers::TIMER_PRINCIPAL)
        );
        assert!(
            receipt
                .body
                .written
                .iter()
                .any(|r| r.object_type == "till.Order" && r.key == "o1")
        );
    }
    Ok(())
}
