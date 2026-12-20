use norn_kernel::quantity::QuantityError;

use super::tests::{SCOPE, TestResult, commit, fence_all, make_batch, post, seeded_store};
use super::{
    QuantityReplay, expiry_timer_id, transition_request, transition_requests, verify_replay,
};
use crate::codec::{canonical_json, hash_json};
use crate::engine::{SqlEngine, params};
use crate::store::{EffectRow, QuantityBatch, TimerEntry};
use crate::{
    CellError, CommitBatch, HostStore, MAIN_WORLD, Model, QuantityIntentPin, ReceiptBody,
    ReceiptQuantityRequests, ReceiptQuantityResults,
};

fn app_batch(
    key: &str,
    time: u64,
    event: norn_ir::RuntimeValue,
    effects: Vec<EffectRow>,
) -> CommitBatch {
    CommitBatch {
        events: vec![event],
        ..make_batch(key, time, None, effects)
    }
}

fn rewrite_receipt(store: &HostStore, body: &ReceiptBody) -> TestResult {
    let encoded = canonical_json(body)?;
    let hash = hash_json(body)?;
    let seq = i64::try_from(body.commit_seq)?;
    store.conn.execute(
        r#"UPDATE "_norn_receipt" SET "receipt"=?1, "receipt_hash"=?2 WHERE "commit_seq"=?3"#,
        params![encoded, hash, seq],
    )?;
    store.conn.execute(
        r#"UPDATE "_norn_clock" SET "receipt_hash"=?1 WHERE "id"=1 AND "commit_seq"=?2"#,
        params![hash, seq],
    )?;
    Ok(())
}

fn assert_corrupt<T: std::fmt::Debug>(result: Result<T, CellError>) -> TestResult {
    match result {
        Err(CellError::Quantity(QuantityError::Corrupt)) => Ok(()),
        Ok(value) => Err(format!("expected QuantityError::Corrupt, got Ok({value:?})").into()),
        Err(error) => Err(format!("expected QuantityError::Corrupt, got Err({error:?})").into()),
    }
}

#[test]
fn single_item_receipt_passes_transition_replay_and_checkpoint_checks() -> TestResult {
    let mut store = seeded_store(&["alpha"])?;
    let checkpoint = store.read().verify_ledger()?;
    let requests = fence_all(&store, vec![post("alpha", "p-one", "ship", 1)])?;
    let batch = make_batch("single-key", 30, Some(requests.clone()), Vec::new());
    let receipt = commit(&mut store, &batch)?;
    let commit_seq = i64::try_from(receipt.body.commit_seq)?;

    let raw = canonical_json(&receipt.body)?;
    let decoded: ReceiptBody = serde_json::from_str(&raw)?;
    assert_eq!(decoded, receipt.body);
    assert_eq!(decoded.require_quantity_pairs()?.requests().len(), 1);
    assert_eq!(
        transition_request(&store.conn, MAIN_WORLD, commit_seq, "alpha")?.ledger_id,
        "alpha"
    );
    verify_replay(&store.conn, &batch, &QuantityBatch(requests))?;
    assert_eq!(
        store.read().verify_ledger_from(&checkpoint)?,
        store.read().verify_ledger()?
    );
    Ok(())
}

#[test]
fn transition_lookup_rejects_duplicate_and_missing_results() -> TestResult {
    let mut store = seeded_store(&["alpha", "beta"])?;
    let requests = fence_all(
        &store,
        vec![
            post("alpha", "p-alpha", "ship", 1),
            post("beta", "p-beta", "ship", 2),
        ],
    )?;
    let receipt = commit(
        &mut store,
        &make_batch("post-pair", 30, Some(requests), Vec::new()),
    )?;
    let commit_seq = i64::try_from(receipt.body.commit_seq)?;

    assert_eq!(
        transition_requests(&store.conn, MAIN_WORLD, commit_seq)?.len(),
        2
    );
    assert_eq!(
        transition_request(&store.conn, MAIN_WORLD, commit_seq, "alpha")?.ledger_id,
        "alpha"
    );
    assert_eq!(
        transition_request(&store.conn, MAIN_WORLD, commit_seq, "beta")?.ledger_id,
        "beta"
    );

    let mut missing = receipt.body.clone();
    missing.quantity_result = ReceiptQuantityResults::None;
    rewrite_receipt(&store, &missing)?;
    assert_corrupt(transition_requests(&store.conn, MAIN_WORLD, commit_seq))?;
    assert_corrupt(transition_request(
        &store.conn,
        MAIN_WORLD,
        commit_seq,
        "alpha",
    ))?;

    let mut truncated = receipt.body.clone();
    let ReceiptQuantityResults::Recorded(results) = &mut truncated.quantity_result else {
        return Err("missing quantity_result".into());
    };
    results.0.pop().ok_or("missing trailing result")?;
    rewrite_receipt(&store, &truncated)?;
    assert_corrupt(transition_requests(&store.conn, MAIN_WORLD, commit_seq))?;
    assert_corrupt(transition_request(
        &store.conn,
        MAIN_WORLD,
        commit_seq,
        "alpha",
    ))?;

    let mut duplicate = receipt.body;
    let ReceiptQuantityRequests::Recorded(reqs) = &mut duplicate.quantity else {
        return Err("missing quantity requests".into());
    };
    reqs.0
        .last_mut()
        .ok_or("missing trailing request")?
        .ledger_id = "alpha".into();
    rewrite_receipt(&store, &duplicate)?;
    assert_corrupt(transition_requests(&store.conn, MAIN_WORLD, commit_seq))?;
    assert_corrupt(transition_request(
        &store.conn,
        MAIN_WORLD,
        commit_seq,
        "alpha",
    ))?;
    Ok(())
}

#[test]
fn checkpointed_verify_ledger_rejects_duplicate_ledgers_and_fabricated_expiry() -> TestResult {
    let mut store = seeded_store(&["alpha", "beta"])?;
    let checkpoint = store.read().verify_ledger()?;
    let requests = fence_all(
        &store,
        vec![
            post("alpha", "p-a", "ship", 1),
            post("beta", "p-b", "ship", 2),
        ],
    )?;
    let qty_receipt = commit(
        &mut store,
        &make_batch("qty-suffix", 30, Some(requests), Vec::new()),
    )?;
    let app_timer = EffectRow::Schedule {
        timer: TimerEntry {
            timer_id: "app.timer/suffix".into(),
            due: 900,
            timer: norn_ir::runtime::encode(&serde_json::json!({"kind": "app"}))?,
        },
    };
    let app_event = norn_ir::runtime::encode(&serde_json::json!({"type": "app.note"}))?;
    let non_qty_receipt = commit(
        &mut store,
        &app_batch("app-suffix", 40, app_event, vec![app_timer]),
    )?;

    let full = store.read().verify_ledger()?;
    assert_eq!(store.read().verify_ledger_from(&checkpoint)?, full);

    let mut duplicate = qty_receipt.body.clone();
    let ReceiptQuantityRequests::Recorded(reqs) = &mut duplicate.quantity else {
        return Err("missing quantity requests".into());
    };
    reqs.0
        .last_mut()
        .ok_or("missing trailing request")?
        .ledger_id = "alpha".into();
    rewrite_receipt(&store, &duplicate)?;
    let dup_err = store.read().verify_ledger_from(&checkpoint);
    let Err(CellError::LedgerCorrupt { seq, reason }) = dup_err else {
        return Err(format!("expected LedgerCorrupt, got {dup_err:?}").into());
    };
    assert_eq!(seq, qty_receipt.body.commit_seq);
    assert_eq!(reason, "quantity receipt provenance is incomplete");

    rewrite_receipt(&store, &qty_receipt.body)?;
    assert_eq!(store.read().verify_ledger_from(&checkpoint)?, full);

    let mut fabricated = non_qty_receipt.body;
    fabricated
        .scheduled
        .push(expiry_timer_id(MAIN_WORLD, "alpha", "fake-res")?);
    rewrite_receipt(&store, &fabricated)?;
    assert_corrupt(store.read().verify_ledger_from(&checkpoint))?;
    Ok(())
}

#[test]
fn verify_replay_rejects_empty_duplicate_and_detached_requests() -> TestResult {
    let mut store = seeded_store(&["alpha", "beta"])?;
    let requests = fence_all(
        &store,
        vec![
            post("alpha", "p-a", "ship", 1),
            post("beta", "p-b", "ship", 2),
        ],
    )?;
    let batch = make_batch("replay-key", 30, Some(requests.clone()), Vec::new());
    let receipt = commit(&mut store, &batch)?;

    verify_replay(&store.conn, &batch, &QuantityBatch(requests.clone()))?;

    let empty_batch = make_batch("replay-key", 30, Some(Vec::new()), Vec::new());
    assert_corrupt(verify_replay(
        &store.conn,
        &empty_batch,
        &QuantityBatch(Vec::new()),
    ))?;

    let first = requests.first().cloned().ok_or("missing first request")?;
    let dup_reqs = vec![first.clone(), first];
    let dup_batch = make_batch("replay-key", 30, Some(dup_reqs.clone()), Vec::new());
    assert_corrupt(verify_replay(
        &store.conn,
        &dup_batch,
        &QuantityBatch(dup_reqs),
    ))?;

    let mut empty_stored = receipt.body.clone();
    empty_stored.quantity = ReceiptQuantityRequests::Recorded(QuantityBatch(Vec::new()));
    empty_stored.quantity_result = ReceiptQuantityResults::Recorded(QuantityBatch(Vec::new()));
    rewrite_receipt(&store, &empty_stored)?;
    assert_corrupt(verify_replay(
        &store.conn,
        &empty_batch,
        &QuantityBatch(Vec::new()),
    ))?;

    let mut detached = receipt.body;
    detached.quantity_result = ReceiptQuantityResults::None;
    rewrite_receipt(&store, &detached)?;
    assert_corrupt(verify_replay(&store.conn, &batch, &QuantityBatch(requests)))?;
    Ok(())
}

#[test]
fn replay_step_receipt_rejects_fabricated_expiry_and_preserves_nonquantity_schedules() -> TestResult
{
    let mut store = HostStore::open_in_memory(Model::from_definitions(&[], &[])?)?;
    store.bind("scope", SCOPE)?;
    let plain_event = norn_ir::runtime::encode(&serde_json::json!({"type": "app.plain"}))?;
    let plain_receipt = commit(&mut store, &app_batch("plain", 10, plain_event, Vec::new()))?;
    let sched_event = norn_ir::runtime::encode(&serde_json::json!({"type": "app.sched"}))?;
    let app_timer = EffectRow::Schedule {
        timer: TimerEntry {
            timer_id: "app.timer/nonqty".into(),
            due: 500,
            timer: norn_ir::runtime::encode(&serde_json::json!({"kind": "app"}))?,
        },
    };
    let scheduled_receipt = commit(
        &mut store,
        &app_batch("sched", 20, sched_event, vec![app_timer]),
    )?;

    let mut replay = QuantityReplay::default();
    replay.step_receipt(&plain_receipt)?;
    replay.step_receipt(&scheduled_receipt)?;

    let mut fabricated_plain = plain_receipt.clone();
    fabricated_plain
        .body
        .scheduled
        .push(expiry_timer_id(MAIN_WORLD, "alpha", "r-fake")?);
    assert_corrupt(QuantityReplay::default().step_receipt(&fabricated_plain))?;

    let mut fabricated_mixed = scheduled_receipt;
    fabricated_mixed
        .body
        .scheduled
        .push(expiry_timer_id(MAIN_WORLD, "alpha", "r-fake")?);
    assert_corrupt(QuantityReplay::default().step_receipt(&fabricated_mixed))?;

    let mut stray_intent = plain_receipt;
    stray_intent.body.quantity_intent = QuantityIntentPin::Pinned("stray".into());
    assert_corrupt(QuantityReplay::default().step_receipt(&stray_intent))?;
    Ok(())
}
