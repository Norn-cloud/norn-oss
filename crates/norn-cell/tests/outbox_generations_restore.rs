//! D1 export/restore regression tests: restore fences, second-restore replay of
//! reconciled/compensated operations, and export/restore preservation of late
//! dispatch-proof evidence.

use std::collections::BTreeMap;
use std::path::Path;

use norn_cell::engine::{NativeEngine, SqlEngine, SqlValue};
use norn_cell::export::Exporter;
use norn_cell::outbox_outcome_digest as outcome_digest;
use norn_cell::{ClaimOutcome, HostStore, JournalMode, RestoreReport, StoreOptions};
use norn_kernel::cell_host::JsonObject;
use norn_kernel::world::outbox::{OutboxState, Queue};
use norn_kernel::world::outbox_ledger::{
    OutboxLedgerRefusal, OutboxRecordKind, ReconciliationDecision,
};
use norn_kernel::{Command, CommandId, FreshnessPolicy, Generation, IdempotencyKey};
use serde_json::json;

use super::outbox_generations::{
    Cell, SCOPE, TestResult, assert_ledger_refused, assert_reissue_refused, authorize_reissue,
    consume_result, downgrade_to_v10, enqueue_cmd, ledger_of, make_command, open_cell, proof_of,
    rv, test_model,
};

async fn export_cell(
    cell: &Cell,
    export_dir: &Path,
) -> Result<(Exporter, BTreeMap<String, String>), Box<dyn std::error::Error>> {
    let cell_id = String::from(cell.owner().cell_id()?.ok_or("missing cell_id")?);
    let mut exporter = Exporter::local(export_dir)?;
    for seq in 1..=cell.owner().export_commit_count()? {
        if let Some(record) = cell.owner().export_record(seq)? {
            exporter.append(&record).await?;
        }
    }
    let manifest = exporter.verify().await?;
    let bindings = BTreeMap::from([
        ("scope".to_owned(), SCOPE.to_owned()),
        (
            "cell_identity_format".to_owned(),
            norn_cell::cell_identity::FORMAT.to_owned(),
        ),
        ("cell_id".to_owned(), cell_id),
    ]);
    assert_eq!(manifest.bindings, bindings);
    Ok((exporter, bindings))
}

async fn restore_cell(
    exporter: &mut Exporter,
    target: &Path,
    bindings: &BTreeMap<String, String>,
    options: StoreOptions,
) -> Result<RestoreReport, Box<dyn std::error::Error>> {
    Ok(HostStore::restore_from(exporter, target, test_model()?, SCOPE, bindings, options).await?)
}

async fn export_claimed_pair(
    dir: &Path,
    amount: i64,
) -> Result<
    (
        Exporter,
        BTreeMap<String, String>,
        Command<JsonObject>,
        Command<JsonObject>,
    ),
    Box<dyn std::error::Error>,
> {
    let mut src = open_cell(&dir.join("src.sqlite"))?;
    let c1 = make_command(
        "fence-1",
        0,
        amount.saturating_add(100),
        Some("operationKeyIdempotent"),
    )?;
    let c2 = make_command("after-1", 0, amount.saturating_add(200), None)?;
    enqueue_cmd(&mut src, c1.clone())?;
    enqueue_cmd(&mut src, c2.clone())?;
    assert_eq!(src.claim_perform()?, ClaimOutcome::Fresh(c1.clone()));
    let (exporter, bindings) = export_cell(&src, &dir.join("export")).await?;
    Ok((exporter, bindings, c1, c2))
}

#[test]
fn restored_outbox_preserves_dispatch_fences_late_evidence_and_queue() -> TestResult {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    norn_testkit::check_property(
        &norn_testkit::Settings::new(file!()).cases(5),
        &(-100_000i64..100_000),
        |amount| {
            let run = || -> TestResult {
                runtime.block_on(
                    restore_fence_blocks_idempotent_reissue_and_confirmed_outcome_unmasks_head(
                        amount,
                    ),
                )?;
                runtime.block_on(
                    restore_fence_require_compensation_completes_terminal_and_unblocks_fifo(amount),
                )?;
                runtime.block_on(second_restore_replays_confirmed_outcome_and_compensation(
                    amount,
                ))?;
                runtime.block_on(export_restore_preserves_mixed_and_unconsumed_late_outcomes(
                    amount,
                ))?;
                runtime.block_on(
                    v10_in_place_upgrade_matches_export_restore_for_unclaimed_prior_enqueue(amount),
                )?;
                v11_refuses_queue_change_and_v10_upgrade_preserves_prior_epoch_queue(amount)?;
                Ok(())
            };
            run().map_err(|error| proptest::test_runner::TestCaseError::fail(error.to_string()))
        },
    );
    Ok(())
}

async fn restore_fence_blocks_idempotent_reissue_and_confirmed_outcome_unmasks_head(
    amount: i64,
) -> TestResult {
    let dir = tempfile::tempdir()?;
    let (mut exporter, bindings, c1, _c2) = export_claimed_pair(dir.path(), amount).await?;
    let target = dir.path().join("restored-confirmed.sqlite");
    let opts = StoreOptions {
        journal_mode: JournalMode::Delete,
        ..StoreOptions::default()
    };
    let report = restore_cell(&mut exporter, &target, &bindings, opts).await?;
    assert_eq!(report.fenced_commands, 2);

    let mut cell = open_cell(&target)?;
    assert_eq!(
        cell.claim_perform()?,
        ClaimOutcome::HeadFenced {
            command: c1.id.clone(),
            fenced_at: Generation(0),
        }
    );
    assert_reissue_refused(
        &enqueue_cmd(
            &mut cell,
            make_command(
                "fence-1",
                1,
                amount.saturating_add(100),
                Some("operationKeyIdempotent"),
            )?,
        ),
        1,
    );
    let confirmed_val = rv(json!({ "ok": true, "reconciled": "provider-lookup" }))?;
    let wrong_digest = outcome_digest(&rv(json!({ "ok": true, "reconciled": "other" }))?)?;
    assert_ledger_refused(
        &cell.reconcile_outbox(
            &c1.id,
            Generation(0),
            ReconciliationDecision::ConfirmedOutcome {
                ok: true,
                outcome_digest: wrong_digest,
            },
            Some(&confirmed_val),
        ),
        OutboxLedgerRefusal::OutcomeDiverged,
    );

    let good_digest = outcome_digest(&confirmed_val)?;
    cell.reconcile_outbox(
        &c1.id,
        Generation(0),
        ReconciliationDecision::ConfirmedOutcome {
            ok: true,
            outcome_digest: good_digest,
        },
        Some(&confirmed_val),
    )?;
    assert!(matches!(
        cell.claim_perform()?,
        ClaimOutcome::Recorded { ref command, ref performed }
            if command == &c1 && performed.input == confirmed_val
    ));
    consume_result(&mut cell, &c1.id, 0)?;
    Ok(())
}

async fn restore_fence_require_compensation_completes_terminal_and_unblocks_fifo(
    amount: i64,
) -> TestResult {
    let dir = tempfile::tempdir()?;
    let (mut exporter, bindings, c1, c2) = export_claimed_pair(dir.path(), amount).await?;
    let target = dir.path().join("restored-compensated.sqlite");
    restore_cell(&mut exporter, &target, &bindings, StoreOptions::default()).await?;

    let mut cell = open_cell(&target)?;
    cell.reconcile_outbox(
        &c1.id,
        Generation(0),
        ReconciliationDecision::RequireCompensation,
        None,
    )?;
    cell.record_outbox_compensation(&c1.id, Generation(0), false)?;
    assert_eq!(
        ledger_of(&cell, "fence-1")?.head_projection().state,
        OutboxState::CompensationPending { attempts: 1 }
    );
    cell.record_outbox_compensation(&c1.id, Generation(0), true)?;
    let done = ledger_of(&cell, "fence-1")?;
    assert_eq!(done.head_projection().state, OutboxState::Compensated);
    assert!(done.is_terminal());

    assert_reissue_refused(
        &enqueue_cmd(
            &mut cell,
            make_command("fence-1", 1, amount.saturating_add(100), None)?,
        ),
        1,
    );
    assert_eq!(
        cell.claim_perform()?,
        ClaimOutcome::HeadFenced {
            command: c2.id,
            fenced_at: Generation(0)
        }
    );
    Ok(())
}

async fn second_restore_replays_confirmed_outcome_and_compensation(amount: i64) -> TestResult {
    let dir = tempfile::tempdir()?;
    let (mut exp1, bindings, c1, c2) = export_claimed_pair(dir.path(), amount).await?;
    let first_path = dir.path().join("r1.sqlite");
    restore_cell(&mut exp1, &first_path, &bindings, StoreOptions::default()).await?;

    let mut cell = open_cell(&first_path)?;
    let confirmed_val = rv(json!({ "ok": true, "via": "lookup" }))?;
    let digest = outcome_digest(&confirmed_val)?;
    let decision = ReconciliationDecision::ConfirmedOutcome {
        ok: true,
        outcome_digest: digest,
    };
    assert_ledger_refused(
        &cell.reconcile_outbox(&c1.id, Generation(0), decision, None),
        OutboxLedgerRefusal::NotPending,
    );
    cell.reconcile_outbox(&c1.id, Generation(0), decision, Some(&confirmed_val))?;
    consume_result(&mut cell, &c1.id, 0)?;
    cell.reconcile_outbox(
        &c2.id,
        Generation(0),
        ReconciliationDecision::RequireCompensation,
        None,
    )?;
    cell.record_outbox_compensation(&c2.id, Generation(0), true)?;

    let (mut exp2, bindings2) = export_cell(&cell, &dir.path().join("export2")).await?;
    let second_path = dir.path().join("r2.sqlite");
    let report = restore_cell(&mut exp2, &second_path, &bindings2, StoreOptions::default()).await?;
    assert_eq!(report.fenced_commands, 0);
    let restored = open_cell(&second_path)?;
    assert!(ledger_of(&restored, &c1.id.0)?.is_terminal());
    assert_eq!(
        ledger_of(&restored, &c2.id.0)?.head_projection().state,
        OutboxState::Compensated
    );
    Ok(())
}

async fn export_restore_preserves_mixed_and_unconsumed_late_outcomes(amount: i64) -> TestResult {
    let dir = tempfile::tempdir()?;
    let mut cell = open_cell(&dir.path().join("late-src.sqlite"))?;
    let (m0, m1, m2) = (
        make_command("mixed-3", 0, amount.saturating_add(10), None)?,
        make_command("mixed-3", 1, amount.saturating_add(10), None)?,
        make_command("mixed-3", 2, amount.saturating_add(10), None)?,
    );
    enqueue_cmd(&mut cell, m0.clone())?;
    assert_eq!(cell.claim_perform()?, ClaimOutcome::Fresh(m0.clone()));
    authorize_reissue(&mut cell, &m0.id, 0, 1)?;
    enqueue_cmd(&mut cell, m1.clone())?;
    assert_eq!(cell.claim_perform()?, ClaimOutcome::Fresh(m1.clone()));
    let proof_m1 = proof_of(&cell, "mixed-3", 1)?;
    authorize_reissue(&mut cell, &m1.id, 1, 2)?;
    enqueue_cmd(&mut cell, m2.clone())?;
    assert!(
        cell.complete_perform(&m0, rv(json!({ "ok": true, "g": 0 }))?)?
            .is_none()
    );
    cell.record_late_outcome(&m1.id, proof_m1, true, &rv(json!({ "ok": true, "g": 1 }))?)?;
    assert_eq!(cell.claim_perform()?, ClaimOutcome::Fresh(m2.clone()));
    assert!(
        cell.complete_perform(&m2, rv(json!({ "ok": true, "g": 2 }))?)?
            .is_some()
    );
    consume_result(&mut cell, &m2.id, 2)?;

    let (p0, p1) = (
        make_command("pending-late", 0, amount.saturating_add(20), None)?,
        make_command("pending-late", 1, amount.saturating_add(20), None)?,
    );
    enqueue_cmd(&mut cell, p0.clone())?;
    assert_eq!(cell.claim_perform()?, ClaimOutcome::Fresh(p0.clone()));
    authorize_reissue(&mut cell, &p0.id, 0, 1)?;
    enqueue_cmd(&mut cell, p1)?;
    assert!(
        cell.complete_perform(&p0, rv(json!({ "ok": true, "p": 0 }))?)?
            .is_none()
    );

    let (mut exp, bindings) = export_cell(&cell, &dir.path().join("late-exp")).await?;
    let restored_path = dir.path().join("late-restored.sqlite");
    restore_cell(&mut exp, &restored_path, &bindings, StoreOptions::default()).await?;
    let restored = open_cell(&restored_path)?;
    assert_eq!(
        ledger_of(&restored, "mixed-3")?.prior_confirmed_successes(),
        vec![0, 1]
    );
    assert_eq!(
        ledger_of(&restored, "pending-late")?.prior_confirmed_successes(),
        vec![0]
    );
    Ok(())
}

async fn v10_in_place_upgrade_matches_export_restore_for_unclaimed_prior_enqueue(
    amount: i64,
) -> TestResult {
    let dir = tempfile::tempdir()?;
    let src_path = dir.path().join("unclaimed-src.sqlite");
    let mut src = open_cell(&src_path)?;
    let g0 = make_command("unclaimed-1", 0, amount.saturating_add(10), None)?;
    enqueue_cmd(&mut src, g0.clone())?;
    enqueue_cmd(
        &mut src,
        make_command("unclaimed-1", 2, amount.saturating_add(20), None)?,
    )?;
    enqueue_cmd(
        &mut src,
        make_command("unclaimed-1", 1, amount.saturating_add(15), None)?,
    )?;
    let (mut exp, bindings) = export_cell(&src, &dir.path().join("unclaimed-exp")).await?;
    drop(src);

    let restored_path = dir.path().join("unclaimed-restored.sqlite");
    restore_cell(&mut exp, &restored_path, &bindings, StoreOptions::default()).await?;
    let mut restored = open_cell(&restored_path)?;
    downgrade_to_v10(&src_path, None)?;
    let mut upgraded = open_cell(&src_path)?;

    let (rl, ul) = (
        ledger_of(&restored, "unclaimed-1")?,
        ledger_of(&upgraded, "unclaimed-1")?,
    );
    assert_eq!(
        ul.generation(0).map(|r| r.payload_digest),
        rl.generation(0).map(|r| r.payload_digest)
    );
    assert!(ul.generation(0).is_some() && ul.generation(1).is_none() && rl.generation(1).is_none());

    let diverged = make_command("unclaimed-1", 0, amount.saturating_add(999), None)?;
    assert_reissue_refused(&enqueue_cmd(&mut upgraded, diverged.clone()), 0);
    assert_reissue_refused(&enqueue_cmd(&mut restored, diverged), 0);
    let skipped = make_command("unclaimed-1", 1, amount.saturating_add(888), None)?;
    enqueue_cmd(&mut upgraded, skipped.clone())?;
    enqueue_cmd(&mut restored, skipped)?;
    enqueue_cmd(&mut upgraded, g0.clone())?;
    enqueue_cmd(&mut restored, g0)?;
    Ok(())
}

fn v11_refuses_queue_change_and_v10_upgrade_preserves_prior_epoch_queue(amount: i64) -> TestResult {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("queue-flip.sqlite");
    let mut cell = open_cell(&path)?;
    let fifo_g0 = make_command("qflip-1", 0, amount.saturating_add(10), None)?;
    enqueue_cmd(&mut cell, fifo_g0.clone())?;
    assert_eq!(cell.claim_perform()?, ClaimOutcome::Fresh(fifo_g0.clone()));
    assert!(
        cell.complete_perform(&fifo_g0, rv(json!({ "ok": true }))?)?
            .is_some()
    );
    consume_result(&mut cell, &fifo_g0.id, 0)?;

    let parked_g1 = Command {
        id: CommandId("qflip-1".to_owned()),
        generation: Generation(1),
        idempotency_key: IdempotencyKey("qflip-1/1".to_owned()),
        freshness: FreshnessPolicy::AppendOnly,
        deadline: None,
        payload: serde_json::from_value(json!({
            "kind": "perform", "function": "norn.decision", "functionVersion": "1", "step": "approve",
        }))?,
    };
    assert_reissue_refused(&enqueue_cmd(&mut cell, parked_g1.clone()), 1);
    drop(cell);

    downgrade_to_v10(&path, None)?;
    let raw = NativeEngine::open(&path, StoreOptions::default())?;
    raw.execute(
        "UPDATE \"_norn_outbox\" SET \"generation\" = 1, \"idempotency_key\" = 'qflip-1/1', \"command\" = ?1, \"result\" = NULL, \"consumed_commit_seq\" = NULL, \"queue\" = 'parked' WHERE \"command_id\" = 'qflip-1'",
        &[SqlValue::Text(serde_json::to_string(&parked_g1)?)],
    )?;
    drop(raw);

    let upgraded = open_cell(&path)?;
    let records = upgraded.owner().read().outbox_records("qflip-1")?;
    assert!(records.iter().any(|r| {
        r.generation == 0
            && matches!(
                r.kind,
                OutboxRecordKind::Requested {
                    queue: Queue::Fifo,
                    ..
                }
            )
    }));
    let ledger = ledger_of(&upgraded, "qflip-1")?;
    assert_eq!(
        (ledger.active_generation(), ledger.queue()),
        (1, Queue::Parked)
    );
    Ok(())
}
