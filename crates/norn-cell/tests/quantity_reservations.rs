#![allow(
    clippy::expect_used,
    reason = "assertion helpers for generated test histories"
)]

use crate::hegel_support::{TestCase, cases, draw, gs};
use std::path::Path;

use norn_cell::engine::{NativeEngine, SqlEngine};
use norn_cell::{CellError, CommitOutcome, HostStore, Model, SqliteCell, StoreOptions};
use norn_ir::quantity_ledger::{
    LedgerFundingPolicy::Net, LedgerPackIr, QuantityOperation as Op, QuantityRequest as Request,
    QuantityResolution as Resolution, QuantitySlice,
};
use norn_kernel::quantity::{
    QuantityError as Refusal, QuantityKey,
    ReservationStatus::{Expired, Open, Posted},
};
use norn_kernel::{
    CellCommit, CellHost, Command, CommitError, FactKey, FactMutation, FactVersion, FactWrite,
    LogicalTime,
};
use norn_testkit::hegel::{Hegel, Settings};
use serde_json::Value;

use super::quantity_support::{self, define, post, request, reserve};
use super::recovery::opens_like_a_full_check;

type Host = SqliteCell<Value, String, String>;
type Result<T = (), E = Box<dyn std::error::Error>> = std::result::Result<T, E>;
const WORLD: &str = "main";
const SCOPE: &str = "tenant/dev";
const MODEL_DEF: &str =
    r#"{"name":"fixture.Marker","properties":[{"id":"label","type":{"kind":"text"}}]}"#;

fn model() -> Model {
    let def = serde_json::from_str(MODEL_DEF).expect("definition");
    Model::from_definitions(&[def], &[]).expect("model")
}
fn open(path: &Path) -> Result<HostStore, CellError> {
    HostStore::open(path, model(), StoreOptions::default())
}
fn host(store: HostStore) -> Result<Host, CellError> {
    SqliteCell::new(store, SCOPE, |cmd: &Command<String>| cmd.payload.clone())
}
fn fenced(store: &HostStore, mut req: Request) -> Request {
    if req.balance_versions.is_empty()
        && let Ok(fences) = store.read().quantity_balance_versions(WORLD, &req)
    {
        req.balance_versions = fences;
    }
    req
}
fn commit(cell: &mut Host, req: Request, id: &str) -> Result<CommitOutcome, CellError> {
    cell.commit_quantity(&fenced(cell.owner(), req), id)
}
fn fund(cell: &mut Host, def: Request, amount: i128) -> Result {
    commit(cell, def, "define")?;
    commit(cell, post(0, "fund", "fund", amount), "fund")?;
    Ok(())
}
#[hegel::test(cases(12))]
fn a_kept_history_checks_the_quantities_of_the_last_save(tc: TestCase) {
    let (amount, later) = draw(&tc, (11_i64..500, 0_u64..3));
    let run = || -> Result {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("cell.sqlite");
        let mut cell = host(open(&path)?)?;
        fund(&mut cell, define(), i128::from(amount))?;
        for at in 0..later {
            let id = format!("again-{at}");
            commit(&mut cell, post(0, &id, "fund", 1), &id)?;
        }
        let history = cell.owner().checked_history()?.ok_or("no history")?;
        drop(cell);
        assert!(opens_like_a_full_check(&path, &model(), history.clone()));
        let last = later.saturating_add(2);
        let edits = [
            format!("DELETE FROM _norn_quantity_posting WHERE commit_seq = {last}"),
            "UPDATE _norn_quantity_ledger SET version = version + 1".to_owned(),
            format!(
                "UPDATE _norn_receipt_quantity SET first_event_seq = first_event_seq + 1 WHERE commit_seq = {last}"
            ),
        ];
        for (at, edit) in edits.iter().enumerate() {
            let edited = dir.path().join(format!("edited-{at}.sqlite"));
            std::fs::copy(&path, &edited)?;
            let raw = rusqlite::Connection::open(&edited)?;
            assert!(raw.execute(edit, [])? > 0);
            drop(raw);
            assert!(open(&edited).is_err(), "{edit}");
            let given = history.clone();
            assert!(opens_like_a_full_check(&edited, &model(), given), "{edit}");
        }
        Ok(())
    };
    run().expect("quantities");
}
fn reject(cell: &mut Host, req: Request, id: &str) -> Result<CellError> {
    let before = cell.owner().read().dump()?;
    let error = commit(cell, req, id).expect_err(id);
    assert_eq!(cell.owner().read().dump()?, before, "{id}");
    Ok(error)
}
fn reason(error: CellError) -> Refusal {
    let CellError::Quantity(error) = error else {
        unreachable!("unexpected refusal: {error:?}")
    };
    error
}
fn original(outcome: &CommitOutcome) -> &Request {
    outcome
        .receipt()
        .body
        .quantity
        .as_ref()
        .expect("quantity")
        .first()
        .expect("first")
}
fn replay(cell: &mut Host, id: &str, prior: &CommitOutcome) -> Result {
    let before = cell.owner().read().dump()?;
    let got = cell.commit_quantity(original(prior), id)?;
    assert_eq!(got, CommitOutcome::Replayed(prior.receipt().clone()));
    assert_eq!(cell.owner().read().dump()?, before);
    Ok(())
}
fn key(account: &str) -> QuantityKey {
    QuantityKey {
        account: account.into(),
        unit: "item".into(),
        layer: "physical".into(),
    }
}
fn balance(cell: &Host, account: &str) -> Result<(i128, i128)> {
    keyed_balance(cell, &key(account))
}
fn instrument_balance(cell: &Host, account: &str) -> Result<(i128, i128)> {
    let quantity = QuantityKey {
        unit: "instrument_session".into(),
        ..key(account)
    };
    keyed_balance(cell, &quantity)
}
fn keyed_balance(cell: &Host, quantity: &QuantityKey) -> Result<(i128, i128)> {
    let item = cell
        .owner()
        .read()
        .quantity_balance(WORLD, "stock", quantity)?;
    Ok((item.posted.parse()?, item.held.parse()?))
}
fn pack(definition: &mut Request) -> &mut LedgerPackIr {
    let Op::Define { pack, .. } = &mut definition.operation else {
        unreachable!("definition")
    };
    pack
}
fn hold(id: &str, template: &str, amount: i128, due: u64) -> Request {
    let mut req = reserve(0, id, amount, due);
    let Op::Reserve { template_id, .. } = &mut req.operation else {
        unreachable!("reserve")
    };
    *template_id = template.into();
    req
}
fn instrument_definition() -> Request {
    let mut definition = define();
    let instrument = pack(&mut definition);
    instrument.pack_id = "fixture.instrument-sessions".into();
    let names = [
        ("issuance", "commissioning"),
        ("lot", "available"),
        ("transit", "booked"),
        ("received", "in_use"),
        ("loss", "maintenance"),
    ];
    for account in &mut instrument.accounts {
        account.allowed_unit_ids = vec!["instrument_session".into()];
        let (_, target) = names
            .iter()
            .find(|(source, _)| *source == account.account_id)
            .expect("account mapping");
        account.account_id = (*target).into();
    }
    for template in &mut instrument.templates {
        template.template_id = match template.template_id.as_str() {
            "fund" => "commission",
            "ship" => "book",
            "receive" => "check_out",
            "loss" => "send_to_maintenance",
            _ => unreachable!("template mapping"),
        }
        .into();
        for leg in &mut template.legs {
            let (_, target) = names
                .iter()
                .find(|(source, _)| *source == leg.account_id)
                .expect("leg mapping");
            leg.account_id = (*target).into();
        }
    }
    let unit = instrument.units.first_mut().expect("instrument unit");
    unit.unit_id = "instrument_session".into();
    unit.unit_term_id = "unit.instrument_session".into();
    unit.quantity_kind_term_id = "kind.session".into();
    for template in &mut instrument.templates {
        for leg in &mut template.legs {
            leg.unit_id = "instrument_session".into();
        }
    }
    if let Op::Define {
        unrestricted_accounts,
        ..
    } = &mut definition.operation
    {
        *unrestricted_accounts = vec!["commissioning".into()];
    }
    definition
}

fn instrument_booking(id: &str, sessions: i128, expires_at: u64) -> Request {
    request(
        0,
        Op::Reserve {
            reservation_id: id.into(),
            template_id: "book".into(),
            parameters: quantity_support::parameters(sessions),
            expires_at,
        },
    )
}

fn cancel_instrument_booking(id: &str) -> Request {
    request(
        0,
        Op::Void {
            reservation_id: id.into(),
            resolution: Resolution::All,
        },
    )
}

fn settle(id: &str, posting: Option<&str>, amount: Option<i128>) -> Request {
    let resolution = amount.map_or(Resolution::All, |amount| Resolution::Subset {
        legs: [("out", amount.saturating_neg()), ("in", amount)]
            .map(|(id, amount)| QuantitySlice {
                leg_id: id.into(),
                amount_unscaled: amount.to_string(),
            })
            .into(),
    });
    let reservation_id = String::from(id);
    let op = match posting {
        Some(posting) => Op::PostReservation {
            reservation_id,
            posting_id: posting.into(),
            resolution,
        },
        None => Op::Void {
            reservation_id,
            resolution,
        },
    };
    request(0, op)
}
fn reverse(source: &str, id: &str) -> Request {
    request(
        0,
        Op::Reverse {
            original_id: source.into(),
            posting_id: id.into(),
        },
    )
}
fn two_lots(shared: bool) -> Request {
    let mut def = define();
    let pack = pack(&mut def);
    let acct = pack.accounts.get(1).expect("lot").clone();
    for id in ["lot2", "transit2"] {
        let mut a = acct.clone();
        a.account_id = id.into();
        pack.accounts.push(a);
    }
    let dst = if shared { "transit" } else { "transit2" };
    for (index, id, source, target) in [(0, "fund2", "issuance", "lot2"), (1, "ship2", "lot2", dst)]
    {
        let mut t = pack.templates.get(index).expect("base").clone();
        t.template_id = id.into();
        let [out, inc] = t.legs.as_mut_slice() else {
            unreachable!("two legs")
        };
        (out.account_id, inc.account_id) = (source.into(), target.into());
        pack.templates.push(t);
    }
    def
}

#[test]
fn interleaved_lots_refine_a_scalar_reservation_model() {
    let cfg = Settings::new()
        .test_cases(20)
        .derandomize(true)
        .database(None);
    Hegel::new(|tc| reservation_history(&tc).expect("history"))
        .settings(cfg)
        .run();
}

type Lot<'a> = (&'a str, &'a str, &'a str, i128, i128, i128);

fn verify_lots(cell: &Host, lots: &[Lot<'_>; 2]) -> Result {
    let rd = cell.owner().read();
    for ((id, src, dst, init, rem, shipped), due) in lots.iter().zip([20, 30]) {
        assert_eq!(balance(cell, src)?, (init.saturating_sub(*shipped), *rem));
        assert_eq!(balance(cell, dst)?, (*shipped, 0));
        let rec = rd.quantity_reservation(WORLD, "stock", id)?.expect("hold");
        assert_eq!((rec.status, rec.expires_at), (Open, due));
        assert_eq!(
            rec.remaining.first().expect("out").amount_unscaled,
            rem.saturating_neg().to_string()
        );
    }
    Ok(())
}

fn reservation_history(tc: &TestCase) -> Result {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("cell");
    let mut cell = host(open(&path)?)?;
    let funding = || tc.draw(gs::integers::<i128>().min_value(4).max_value(100_000));
    let [first, second] = [funding(), funding()];
    fund(&mut cell, two_lots(false), first)?;
    commit(&mut cell, post(0, "fund2", "fund2", second), "fund2")?;
    let held = |funded| tc.draw(gs::integers::<i128>().min_value(2).max_value(funded));
    let [held_a, held_b] = [held(first), held(second)];
    let a = fenced(cell.owner(), hold("a", "ship", held_a, 20));
    let b = fenced(cell.owner(), hold("b", "ship2", held_b, 30));
    let mut stale = a.clone();
    stale.operation = reserve(0, "stale", 1, 100).operation;
    let mut sibling = host(open(&path)?)?;
    cell.commit_quantity(&a, "a")?;
    sibling.commit_quantity(&b, "b")?;
    assert!(matches!(
        reason(reject(&mut sibling, stale, "stale")?),
        Refusal::StaleVersion { .. }
    ));
    let mut lots = [
        ("a", "lot", "transit", first, held_a, 0_i128),
        ("b", "lot2", "transit2", second, held_b, 0_i128),
    ];
    let mut receipts = Vec::new();
    let f = tc.draw(gs::booleans());
    let tail = tc.draw(gs::vecs(gs::booleans()).max_size(8));
    for (step, second) in [f, !f].into_iter().chain(tail).enumerate() {
        let [left, right] = &mut lots;
        let (id, _, _, _, rem, shipped) = if second { right } else { left };
        if *rem == 1 {
            continue;
        }
        let qty = tc.draw(
            gs::integers::<i128>()
                .min_value(1)
                .max_value(rem.saturating_sub(1)),
        );
        let delivery = format!("settle-{step}");
        let posted = step == 0 || (step > 1 && tc.draw(gs::booleans()));
        receipts.push((
            delivery.clone(),
            commit(
                &mut cell,
                settle(id, posted.then_some(&delivery), Some(qty)),
                &delivery,
            )?,
        ));
        *rem = rem.saturating_sub(qty);
        if posted {
            *shipped = shipped.saturating_add(qty);
        }
        verify_lots(&cell, &lots)?;
    }
    let before = cell.owner().read().dump()?;
    drop(cell);
    let mut cell = host(open(&path)?)?;
    assert_eq!(cell.owner().read().dump()?, before);
    for ((id, src, dst, init, rem, mut shipped), due) in lots.into_iter().zip([20, 30]) {
        let posted = tc.draw(gs::booleans());
        if posted {
            let finish = format!("finish-{id}");
            commit(&mut cell, settle(id, Some(&finish), None), &finish)?;
            shipped = shipped.saturating_add(rem);
        } else {
            cell.advance_to(LogicalTime::from_millis(due));
            assert_eq!(
                reason(reject(&mut cell, settle(id, Some("late"), None), "late")?),
                Refusal::Expired
            );
            assert!(cell.expire_quantity_due()?);
            assert!(!cell.expire_quantity_due()?);
        }
        assert_eq!(balance(&cell, src)?, (init.saturating_sub(shipped), 0));
        assert_eq!(balance(&cell, dst)?, (shipped, 0));
        assert_eq!(
            cell.owner()
                .read()
                .quantity_reservation(WORLD, "stock", id)?
                .expect("final")
                .status,
            if posted { Posted } else { Expired }
        );
    }
    for (id, prior) in receipts {
        replay(&mut cell, &id, &prior)?;
    }
    let sum: i128 = ["issuance", "lot", "lot2", "transit", "transit2"]
        .into_iter()
        .try_fold(0_i128, |acc, a| -> Result<i128> {
            Ok(acc.saturating_add(balance(&cell, a)?.0))
        })?;
    assert_eq!(sum, 0);
    cell.owner().read().verify_ledger()?;
    Ok(())
}

#[rustfmt::skip]
const PROJECTION_DAMAGE: &[(&str, &str)] = &[
    ("boundary moved", r#"UPDATE "_norn_meta" SET value='{"seq":2,"commitSeq":1}' WHERE key='quantity:boundary'"#),
    ("boundary absent", r#"DELETE FROM "_norn_meta" WHERE key='quantity:boundary'"#),
    ("format downgraded", r#"UPDATE "_norn_meta" SET value='norn.cell.store/4' WHERE key='format'"#),
    ("coordinated downgrade", r#"UPDATE "_norn_meta" SET value='norn.cell.store/4' WHERE key='format'; DELETE FROM "_norn_meta" WHERE key='quantity:boundary'; DELETE FROM "_norn_quantity_ledger""#),
    ("ledger absent", r#"DELETE FROM "_norn_quantity_ledger""#),
    ("ledger revision", r#"UPDATE "_norn_quantity_ledger" SET version=99"#),
    ("clock lowered", r#"UPDATE "_norn_clock" SET logical_time=0"#),
    ("balances absent", r#"DELETE FROM "_norn_quantity_balance"; DELETE FROM "_norn_quantity_history""#),
    ("unearned funding", r#"UPDATE "_norn_quantity_balance" SET posted='200'; UPDATE "_norn_quantity_history" SET posted='200'"#),
    ("balance head", r#"UPDATE "_norn_quantity_balance" SET posted='500' WHERE account='lot'"#),
    ("snapshot value", r#"UPDATE "_norn_quantity_history" SET posted='200' WHERE version=2"#),
    ("hold absent", r#"DELETE FROM "_norn_quantity_reservation""#),
    ("hold status", r#"UPDATE "_norn_quantity_reservation" SET record=json_set(record,'$.status','void')"#),
    ("hold status object", r#"UPDATE "_norn_quantity_reservation" SET record=json_set(record,'$.status',json('{"open":null}'))"#),
    ("hold deadline", r#"UPDATE "_norn_quantity_reservation" SET record=json_set(record,'$.expiresAt',101)"#),
    ("posting absent", r#"DELETE FROM "_norn_quantity_posting" WHERE id='u'"#),
    ("reversal wrong link", r#"UPDATE "_norn_quantity_posting" SET reverses='b' WHERE id='u'"#),
];

const SNAP_TABLES: &str = "meta|clock|quantity_ledger|quantity_balance|quantity_history|quantity_reservation|quantity_posting|ledger|commit_log|receipt_key|receipt_quantity";

#[hegel::test(cases(3))]
fn projection_damage_refuses_without_repairing_the_file(tc: TestCase) {
    let amount = draw(&tc, 2i128..=20);
    let run = || -> Result {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("original");
        let mut cell = host(open(&path)?)?;
        fund(&mut cell, define(), 100)?;
        let _res = commit(&mut cell, reserve(0, "r", 10, 100), "reserve")?;
        commit(&mut cell, post(0, "a", "ship", 20), "a")?;
        let reversal = commit(&mut cell, reverse("a", "u"), "undo")?;
        commit(&mut cell, post(0, "b", "ship", 20), "b")?;
        cell.advance_to(LogicalTime::from_millis(120));
        let later = commit(&mut cell, post(0, "later", "fund", amount), "later")?;
        assert_eq!(
            reason(reject(&mut cell, settle("r", Some("late"), None), "late")?),
            Refusal::Expired
        );
        drop(cell);
        let mut changed_pack = quantity_support::pack();
        changed_pack.ontology_artifact.artifact_version = "2".into();
        let replace_pack = format!(
            r#"UPDATE "_norn_quantity_ledger" SET pack='{}'"#,
            serde_json::to_string(&changed_pack)?
        );
        let mut formats = Vec::new();
        for (name, damage) in PROJECTION_DAMAGE
            .iter()
            .copied()
            .chain([("pack pin", replace_pack.as_str())])
        {
            let copy = dir.path().join(name);
            std::fs::copy(&path, &copy)?;
            let mut cell = host(open(&copy)?)?;
            replay(&mut cell, "undo", &reversal)?;
            replay(&mut cell, "later", &later)?;
            let engine = NativeEngine::open(&copy, StoreOptions::default())?;
            engine.execute_batch(damage)?;
            let snapshot = || -> Vec<_> {
                SNAP_TABLES
                    .split('|')
                    .map(|t| {
                        engine
                            .query(&format!("SELECT * FROM _norn_{t}"), &[])
                            .expect(t)
                    })
                    .collect()
            };
            let before = snapshot();
            let Err(err) = open(&copy) else {
                unreachable!("{name}: damaged file reopened")
            };
            if let CellError::StoreFormat { found, expected } = &err {
                assert_eq!(
                    (found.as_str(), expected.as_str()),
                    ("norn.cell.store/4", "norn.cell.store/9")
                );
                formats.push(name);
            } else {
                assert!(
                    matches!(
                        err,
                        CellError::Quantity(Refusal::Corrupt) | CellError::Json(_)
                    ),
                    "{name}: {err:?}"
                );
            }
            assert_eq!(snapshot(), before, "{name}");
        }
        assert_eq!(formats, ["format downgraded", "coordinated downgrade"]);
        Ok(())
    };
    run().unwrap_or_else(|error| panic!("{error}"));
}

fn expire_instrument_booking_at_deadline(scheduler: &mut Host, requester: &mut Host) -> Result {
    scheduler.advance_to(LogicalTime::from_millis(100));
    requester.advance_to(LogicalTime::from_millis(100));
    assert!(scheduler.expire_quantity_due()?);
    assert!(!scheduler.expire_quantity_due()?);
    assert!(matches!(
        reason(reject(
            requester,
            cancel_instrument_booking("beamline-slot-1"),
            "cancel-expired-slot",
        )?),
        Refusal::Terminal
    ));
    assert_eq!(instrument_balance(scheduler, "available")?, (2, 0));
    assert_eq!(instrument_balance(scheduler, "booked")?, (0, 0));
    assert_eq!(
        scheduler
            .owner()
            .read()
            .quantity_reservation(WORLD, "stock", "beamline-slot-1")?
            .expect("expired booking")
            .status,
        Expired
    );
    Ok(())
}

fn cancel_instrument_booking_before_deadline(path: &Path, scheduler: &mut Host) -> Result {
    commit(
        scheduler,
        instrument_booking("beamline-slot-2", 1, 200),
        "book-beamline-slot-2",
    )?;
    let mut requester = host(open(path)?)?;
    requester.advance_to(LogicalTime::from_millis(199));
    let cancelled = commit(
        &mut requester,
        cancel_instrument_booking("beamline-slot-2"),
        "cancel-beamline-slot-2",
    )?;
    replay(&mut requester, "cancel-beamline-slot-2", &cancelled)?;
    assert_eq!(instrument_balance(&requester, "available")?, (2, 0));
    assert_eq!(instrument_balance(&requester, "booked")?, (0, 0));
    let mut scheduler = host(open(path)?)?;
    scheduler.advance_to(LogicalTime::from_millis(200));
    assert!(!scheduler.expire_quantity_due()?);
    assert!(matches!(
        reason(reject(
            &mut scheduler,
            cancel_instrument_booking("beamline-slot-2"),
            "post-cancelled-slot",
        )?),
        Refusal::Terminal
    ));
    scheduler.owner().read().verify_ledger()?;
    Ok(())
}

#[test]
fn shared_instrument_booking_races_expiry_and_cancel_across_reopen_and_restore() -> Result {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("instrument.sqlite");
    let mut scheduler = host(open(&path)?)?;
    commit(
        &mut scheduler,
        instrument_definition(),
        "define-instruments",
    )?;
    commit(
        &mut scheduler,
        post(0, "commission", "commission", 2),
        "commission",
    )?;
    let booking = commit(
        &mut scheduler,
        instrument_booking("beamline-slot-1", 2, 100),
        "book-beamline-slot-1",
    )?;
    assert_eq!(instrument_balance(&scheduler, "available")?, (2, 2));
    let before_replay = scheduler.owner().read().dump()?;
    drop(scheduler);

    let mut requester = host(open(&path)?)?;
    replay(&mut requester, "book-beamline-slot-1", &booking)?;
    assert_eq!(requester.owner().read().dump()?, before_replay);
    let mut requester = host(open(&path)?)?;
    replay(&mut requester, "book-beamline-slot-1", &booking)?;
    assert_eq!(requester.owner().read().dump()?, before_replay);
    let mut scheduler = host(open(&path)?)?;
    expire_instrument_booking_at_deadline(&mut scheduler, &mut requester)?;
    cancel_instrument_booking_before_deadline(&path, &mut scheduler)?;
    let scheduler = host(open(&path)?)?;
    scheduler.owner().read().verify_ledger()?;

    let restored_path = dir.path().join("restored.sqlite");
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        let mut exporter = norn_cell::export::Exporter::local(&dir.path().join("export"))?;
        super::common::export_all(scheduler.owner(), &mut exporter).await;
        super::common::restore_with_source_identity(&mut exporter, &restored_path, model(), SCOPE)
            .await?;
        let restored = host(open(&restored_path)?)?;
        assert_eq!(instrument_balance(&restored, "available")?, (2, 0));
        assert_eq!(instrument_balance(&restored, "booked")?, (0, 0));
        assert_eq!(
            restored
                .owner()
                .read()
                .quantity_reservation(WORLD, "stock", "beamline-slot-1")?
                .expect("restored expired booking")
                .status,
            Expired
        );
        assert_eq!(
            restored
                .owner()
                .read()
                .quantity_reservation(WORLD, "stock", "beamline-slot-2")?
                .expect("restored cancelled booking")
                .status,
            norn_kernel::quantity::ReservationStatus::Void
        );
        restored.owner().read().verify_ledger()?;
        Ok::<(), Box<dyn std::error::Error>>(())
    })?;
    Ok(())
}

#[test]
fn prepared_partial_reservations_reject_stale_double_consumption_after_reopen() -> Result {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("quantity.sqlite");
    let mut first = host(open(&path)?)?;
    fund(&mut first, define(), 10)?;
    commit(&mut first, reserve(0, "shared", 4, 100), "reserve-shared")?;
    let mut second = host(open(&path)?)?;

    let winner_request = fenced(first.owner(), settle("shared", Some("race-a"), Some(2)));
    let stale_request = fenced(second.owner(), settle("shared", Some("race-b"), Some(2)));
    assert_eq!(
        winner_request.balance_versions,
        stale_request.balance_versions
    );
    assert_eq!(winner_request.balance_versions.len(), 2);
    let winner = commit(&mut first, winner_request.clone(), "race-a-key")?;
    assert!(matches!(winner, CommitOutcome::Committed(_)));
    assert_eq!(original(&winner), &winner_request);
    let failure = reason(reject(&mut second, stale_request.clone(), "race-b-key")?);
    let Refusal::StaleVersion { expected, current } = failure else {
        unreachable!("expected a balance fence refusal, got {failure:?}")
    };
    assert!(current > expected);
    let current_fences = second
        .owner()
        .read()
        .quantity_balance_versions(WORLD, &stale_request)?;
    assert!(current_fences.iter().any(|fence| fence.version == current));

    let check = |cell: &Host| -> Result {
        assert_eq!(balance(cell, "lot")?, (8, 2));
        assert_eq!(balance(cell, "transit")?, (2, 0));
        assert_eq!(balance(cell, "issuance")?, (-10, 0));
        let read = cell.owner().read();
        let posting = read
            .quantity_posting(WORLD, "stock", "race-a")?
            .expect("winning posting");
        assert_eq!(posting.legs.len(), 2);
        assert!(read.quantity_posting(WORLD, "stock", "race-b")?.is_none());
        let remaining = read
            .quantity_reservation(WORLD, "stock", "shared")?
            .expect("shared reservation");
        assert_eq!(remaining.status, Open);
        let amounts = remaining
            .remaining
            .iter()
            .map(|leg| leg.amount_unscaled.as_str())
            .collect::<Vec<_>>();
        assert_eq!(amounts, ["-2", "2"]);
        read.verify_ledger()?;
        Ok(())
    };
    check(&second)?;
    drop(first);
    drop(second);
    let mut reopened = host(open(&path)?)?;
    replay(&mut reopened, "race-a-key", &winner)?;
    check(&reopened)
}

#[test]
fn quantity_boundaries_netting_and_restore_replay_hold() -> Result {
    let mut cell = host(HostStore::open_in_memory(model())?)?;
    fund(&mut cell, define(), 50)?;
    for (id, req) in [
        ("overflow", post(0, "ov", "fund", i128::MAX)),
        ("excess", reserve(0, "ex", 51, 100)),
        ("unicode", reserve(0, "e\u{301}", 1, 100)),
    ] {
        assert!(reject(&mut cell, req, id).is_ok());
    }
    let mut net_def = define();
    for acct in &mut pack(&mut net_def).accounts {
        if acct.account_id == "lot" {
            acct.funding = Net;
        }
    }
    let mut net_cell = host(HostStore::open_in_memory(model())?)?;
    fund(&mut net_cell, net_def, 10)?;
    let r = commit(&mut net_cell, reserve(0, "h1", 5, 100), "h1")?;
    replay(&mut net_cell, "h1", &r)?;

    let dir = tempfile::tempdir()?;
    let src = dir.path().join("src.sqlite");
    let dst = dir.path().join("dst.sqlite");
    let mut src_cell = host(open(&src)?)?;
    fund(&mut src_cell, define(), 25)?;
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    rt.block_on(async {
        let mut exp = norn_cell::export::Exporter::local(&dir.path().join("exp"))?;
        super::common::export_all(src_cell.owner(), &mut exp).await;
        super::common::restore_with_source_identity(&mut exp, &dst, model(), SCOPE).await?;
        let restored = host(open(&dst)?)?;
        assert_eq!(balance(&restored, "lot")?, (25, 0));
        Ok::<(), Box<dyn std::error::Error>>(())
    })
}

fn labelled(label: &str) -> std::collections::BTreeMap<String, norn_ir::RuntimeValue> {
    let value = norn_ir::RuntimeValue::String(label.to_owned());
    [("label".to_owned(), value)].into_iter().collect()
}

fn marker_pair(version: u64, label: &str) -> CellCommit<Value, String, String> {
    let mut batch = CellCommit::empty();
    for key in ["left", "right"] {
        batch.writes.push(FactWrite {
            key: FactKey::new("fixture.Marker", key),
            expected: FactVersion(version),
            mutation: FactMutation::Put {
                values: labelled(label),
            },
        });
    }
    batch
}

fn assert_pair(cell: &Host, version: u64, label: &str) -> Result {
    for key in ["left", "right"] {
        let row = cell
            .owner()
            .read()
            .object(WORLD, "fixture.Marker", key)?
            .ok_or("missing marker")?;
        assert_eq!(row.version, version);
        assert_eq!(
            row.values
                .get("label")
                .and_then(norn_ir::RuntimeValue::as_str),
            Some(label)
        );
    }
    Ok(())
}

#[test]
fn checked_batch_multi_write() -> Result {
    let mut cell = host(HostStore::open_in_memory(model())?)?;
    let before = cell.owner().read().head_commit_seq()?;
    let receipt =
        cell.commit_with_partition_postings(marker_pair(0, "one"), &[define()], "first")?;
    assert_eq!(before.checked_add(1), Some(receipt.seq.0));
    assert_eq!(receipt.written.len(), 2);
    assert_pair(&cell, 1, "one")
}

#[test]
fn checked_batch_retry() -> Result {
    let mut cell = host(HostStore::open_in_memory(model())?)?;
    let first = cell.commit_with_partition_postings(marker_pair(0, "one"), &[define()], "first")?;
    let recorded = cell
        .owner()
        .read()
        .receipt_by_idempotency_key(WORLD, "first")?
        .ok_or("receipt")?;
    cell.commit(marker_pair(1, "two"))?;
    let before = cell.owner().read().dump()?;
    let retry = cell.commit_with_partition_postings(marker_pair(0, "one"), &[define()], "first")?;
    assert_eq!(first, retry);
    assert_eq!(cell.owner().read().dump()?, before, "retry changed store");
    assert_eq!(
        cell.owner()
            .read()
            .receipt_by_idempotency_key(WORLD, "first")?,
        Some(recorded)
    );
    assert_pair(&cell, 2, "two")
}

#[test]
fn checked_batch_chain() -> Result {
    let mut cell = host(HostStore::open_in_memory(model())?)?;
    let first = cell.commit_with_partition_postings(marker_pair(0, "one"), &[define()], "first")?;
    let second = fenced(cell.owner(), post(0, "credit", "fund", 10));
    let next = cell.commit_with_partition_postings(marker_pair(1, "two"), &[second], "second")?;
    assert_eq!(first.seq.0.checked_add(1), Some(next.seq.0));
    assert_eq!(cell.owner().read().head_commit_seq()?, next.seq.0);
    assert_eq!(balance(&cell, "lot")?, (10, 0));
    assert_pair(&cell, 2, "two")
}

#[test]
fn checked_batch_conflict() -> Result {
    let mut cell = host(HostStore::open_in_memory(model())?)?;
    cell.commit_with_partition_postings(marker_pair(0, "one"), &[define()], "first")?;
    let before = cell.owner().read().dump()?;
    let changed =
        cell.commit_with_partition_postings(marker_pair(0, "other"), &[define()], "first");
    assert!(
        matches!(
            changed,
            Err(CommitError::Host(CellError::IdempotencyConflict(_)))
        ),
        "wrong digest accepted"
    );
    assert_eq!(cell.owner().read().dump()?, before);
    Ok(())
}

#[test]
fn checked_batch_stale() -> Result {
    let mut cell = host(HostStore::open_in_memory(model())?)?;
    cell.commit(marker_pair(0, "one"))?;
    let before = cell.owner().read().dump()?;
    let stale = cell.commit(marker_pair(0, "other"));
    assert!(
        matches!(stale, Err(CommitError::Conflict { .. })),
        "stale overwrite accepted"
    );
    assert_eq!(cell.owner().read().dump()?, before);
    Ok(())
}

#[test]
fn checked_batch_rollback() -> Result {
    use crate::test_door::TestCommit;
    let mut store = HostStore::open_in_memory(model())?;
    let before = store.read().dump()?;
    let writes = ["left", "right"]
        .map(|key| crate::FactWriteRow::Put {
            object_type: "fixture.Marker".into(),
            key: key.into(),
            values: labelled("one"),
        })
        .to_vec();
    let batch = crate::CommitBatch {
        scope: SCOPE.into(),
        world: WORLD.into(),
        writes,
        ..Default::default()
    };
    let failed = store.commit_probed(&batch, &mut |point| {
        if matches!(point, crate::CommitPoint::FactsApplied) {
            return Err(CellError::Engine("write fault".into()));
        }
        Ok(())
    });
    let Err(CellError::Engine(message)) = failed else {
        return Err("write fault accepted".into());
    };
    assert_eq!(message, "write fault");
    assert_eq!(
        store.read().version(WORLD, "fixture.Marker", "left")?,
        0,
        "partial write escaped"
    );
    assert_eq!(store.read().dump()?, before);
    Ok(())
}

fn event_submission(
    store: &HostStore,
) -> Result<(crate::CommitBatch, crate::host::VerifiedSubmission, u64)> {
    let reader = store.read();
    let base = reader.head_commit_seq()?;
    let mut event = CellCommit::<norn_ir::RuntimeValue, (), ()>::empty();
    event
        .events
        .push(norn_ir::RuntimeValue::String("entry".into()));
    let batch = crate::CommitBatch {
        scope: SCOPE.into(),
        world: WORLD.into(),
        events: event.events.clone(),
        ..Default::default()
    };
    let catalog = reader.model().type_catalog();
    let checked = norn_kernel::Proposed::new(&event)
        .authorize::<CellError>(None, None)?
        .check(
            &norn_kernel::CommitModel::new(&catalog),
            &crate::host::GuardView(&reader),
        )?;
    let proof = crate::host::VerifiedSubmission::event(checked, &batch, base)?;
    Ok((batch, proof, base))
}

fn extra_write() -> crate::FactWriteRow {
    crate::FactWriteRow::Put {
        object_type: "fixture.Marker".into(),
        key: "extra".into(),
        values: labelled("extra"),
    }
}

#[test]
fn checked_batch_submission() -> Result {
    let store = HostStore::open_in_memory(model())?;
    let (mut batch, proof, base) = event_submission(&store)?;
    batch.events.clear();
    let denied = crate::store::probe_batch_admission(&batch, batch.clone(), Some(proof), base);
    assert!(
        matches!(denied, Err(CellError::DefinitionSnapshotConflict)),
        "unbound submission accepted"
    );
    Ok(())
}

#[test]
fn checked_batch_operations() -> Result {
    let store = HostStore::open_in_memory(model())?;
    let (batch, proof, base) = event_submission(&store)?;
    let mut ops = batch.clone();
    ops.writes.push(extra_write());
    let denied = crate::store::probe_batch_admission(&batch, ops, Some(proof), base);
    assert!(
        matches!(denied, Err(CellError::DefinitionSnapshotConflict)),
        "substituted writes accepted"
    );
    Ok(())
}

#[test]
fn checked_batch_internal() {
    let batch = crate::CommitBatch {
        scope: SCOPE.into(),
        world: WORLD.into(),
        writes: vec![extra_write()],
        ..Default::default()
    };
    let denied = crate::store::probe_batch_admission(&batch, batch.clone(), None, 0);
    assert!(
        matches!(denied, Err(CellError::DefinitionSnapshotConflict)),
        "internal writes accepted"
    );
}

fn assert_submission_refused(
    store: &mut HostStore,
    batch: &crate::CommitBatch,
    proof: crate::host::VerifiedSubmission,
    message: &str,
) -> Result {
    let before = store.read().dump()?;
    let outcome = store.commit_guarded_submitted(
        batch,
        None,
        None,
        |_| Ok::<_, CellError>(proof),
        &mut |_| Ok(()),
    );
    assert!(
        matches!(
            outcome,
            Err(crate::store::GuardedError::Store(
                CellError::DefinitionSnapshotConflict
            ))
        ),
        "{message}"
    );
    assert_eq!(before, store.read().dump()?);
    Ok(())
}

#[test]
fn checked_batch_receipt() -> Result {
    let mut store = HostStore::open_in_memory(model())?;
    let (batch, mut proof, _) = event_submission(&store)?;
    proof.inject_written_version(norn_kernel::WrittenVersion {
        key: FactKey::new("fixture.Marker", "extra"),
        version: FactVersion(1),
    });
    assert_submission_refused(&mut store, &batch, proof, "wrong receipt accepted")
}

#[test]
fn checked_batch_snapshot() -> Result {
    let mut cell = host(HostStore::open_in_memory(model())?)?;
    let (batch, proof, base) = event_submission(cell.owner())?;
    cell.commit(marker_pair(0, "intervening"))?;
    assert_eq!(
        base.checked_add(1),
        Some(cell.owner().read().head_commit_seq()?)
    );
    assert_pair(&cell, 1, "intervening")?;
    assert_submission_refused(
        &mut cell.into_store(),
        &batch,
        proof,
        "intervening commit ignored",
    )
}

type TxHook = std::rc::Rc<std::cell::RefCell<Option<Box<dyn FnOnce()>>>>;

struct InterleavingEngine {
    inner: NativeEngine,
    before_tx: TxHook,
}

impl SqlEngine for InterleavingEngine {
    fn execute(&self, sql: &str, params: &[crate::engine::SqlValue]) -> Result<(), CellError> {
        self.inner.execute(sql, params)
    }

    fn query(
        &self,
        sql: &str,
        params: &[crate::engine::SqlValue],
    ) -> Result<Vec<Vec<crate::engine::SqlValue>>, CellError> {
        self.inner.query(sql, params)
    }

    fn execute_batch(&self, sql: &str) -> Result<(), CellError> {
        self.inner.execute_batch(sql)
    }

    fn transaction<T, X: From<CellError>>(&self, f: impl FnOnce() -> Result<T, X>) -> Result<T, X> {
        if let Some(hook) = self.before_tx.borrow_mut().take() {
            hook();
        }
        self.inner.transaction(f)
    }

    fn read_isolation(&self) -> crate::engine::ReadIsolation {
        self.inner.read_isolation()
    }

    fn refuse_writes(&self, refuse: bool) {
        self.inner.refuse_writes(refuse);
    }

    fn read_snapshot<T>(&self, f: impl FnOnce() -> Result<T, CellError>) -> Result<T, CellError> {
        self.inner.read_snapshot(f)
    }

    fn read_cache_revision(&self) -> Result<Option<(u64, u64)>, CellError> {
        self.inner.read_cache_revision()
    }

    fn external_data_version(&self) -> Result<Option<u64>, CellError> {
        self.inner.external_data_version()
    }

    fn admitted(&self) -> Result<(), CellError> {
        self.inner.admitted()
    }

    fn checkpoint_key(&self) -> Option<crate::open_checkpoint::CheckpointKey> {
        self.inner.checkpoint_key()
    }

    fn payload_limit(&self) -> crate::PayloadLimit {
        self.inner.payload_limit()
    }

    fn definition_writes<T>(
        &self,
        f: impl FnOnce() -> Result<T, CellError>,
    ) -> Result<T, CellError> {
        self.inner.definition_writes(f)
    }
}

fn single_marker(key: &str, version: u64, label: &str) -> CellCommit<Value, String, String> {
    let mut batch = CellCommit::empty();
    batch.writes.push(FactWrite {
        key: FactKey::new("fixture.Marker", key),
        expected: FactVersion(version),
        mutation: FactMutation::Put {
            values: labelled(label),
        },
    });
    batch
}

#[test]
fn two_connections_commit_unrelated_and_conflicting_records() -> Result {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("two-connections.sqlite");
    let before_tx: TxHook = std::rc::Rc::new(std::cell::RefCell::new(None));
    let engine = InterleavingEngine {
        inner: NativeEngine::open(&path, StoreOptions::default())?,
        before_tx: std::rc::Rc::clone(&before_tx),
    };
    let mut cell = SqliteCell::new(
        HostStore::from_engine(engine, model())?,
        SCOPE,
        |cmd: &Command<String>| cmd.payload.clone(),
    )?;

    let before = cell.owner().read().head_commit_seq()?;
    let peer_path = path.clone();
    *before_tx.borrow_mut() = Some(Box::new(move || {
        let mut peer = host(open(&peer_path).expect("open peer")).expect("peer host");
        peer.commit(single_marker("peer", 0, "from-peer"))
            .expect("unrelated peer commit");
    }));
    let receipt = cell.commit(single_marker("mine", 0, "from-a"))?;
    assert_eq!(before.checked_add(2), Some(receipt.seq.0));

    let reader = cell.owner().read();
    let peer_row = reader
        .object(WORLD, "fixture.Marker", "peer")?
        .ok_or("missing peer marker")?;
    let mine_row = reader
        .object(WORLD, "fixture.Marker", "mine")?
        .ok_or("missing mine marker")?;
    assert_eq!(peer_row.version, 1);
    assert_eq!(mine_row.version, 1);
    assert_eq!(
        peer_row
            .values
            .get("label")
            .and_then(norn_ir::RuntimeValue::as_str),
        Some("from-peer")
    );
    assert_eq!(
        mine_row
            .values
            .get("label")
            .and_then(norn_ir::RuntimeValue::as_str),
        Some("from-a")
    );

    let peer_path = path;
    *before_tx.borrow_mut() = Some(Box::new(move || {
        let mut peer = host(open(&peer_path).expect("open peer")).expect("peer host");
        peer.commit(single_marker("shared", 0, "peer-wins"))
            .expect("competing peer commit");
    }));
    let conflict = cell.commit(single_marker("shared", 0, "a-loses"));
    assert!(matches!(
        conflict,
        Err(CommitError::Conflict {
            ref key,
            expected: FactVersion(0),
            current: FactVersion(1),
        }) if key == &FactKey::new("fixture.Marker", "shared")
    ));
    let shared_row = cell
        .owner()
        .read()
        .object(WORLD, "fixture.Marker", "shared")?
        .ok_or("missing shared marker")?;
    assert_eq!(shared_row.version, 1);
    assert_eq!(
        shared_row
            .values
            .get("label")
            .and_then(norn_ir::RuntimeValue::as_str),
        Some("peer-wins")
    );
    Ok(())
}
