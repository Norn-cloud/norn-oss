#![allow(
    clippy::expect_used,
    reason = "assertion helpers for generated test histories"
)]

use crate::hegel_support::{TestCase, cases, draw, gs};
use std::path::Path;

use norn_cell::engine::{NativeEngine, SqlEngine};
use norn_cell::store::QuantityBatch;
use norn_cell::test_door::TestCommit as _;
use norn_cell::{
    CellError, CommitBatch, CommitOutcome, HostStore, Model, SqliteCell, StoreOptions,
};
use norn_ir::quantity_ledger::{
    LedgerFundingPolicy::Net, LedgerPackIr, QuantityOperation as Op, QuantityRequest as Request,
    QuantityResolution as Resolution, QuantitySlice,
};
use norn_kernel::quantity::{
    QuantityError as Refusal, QuantityKey,
    ReservationStatus::{Expired, Open, Posted},
};
use norn_kernel::{Command, LogicalTime};
use norn_testkit::hegel::{Hegel, Settings};
use serde_json::Value;

use super::quantity_support::{self, define, post, request, reserve};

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
    let item = cell
        .owner()
        .read()
        .quantity_balance(WORLD, "stock", &key(account))?;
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

const SNAP_TABLES: &str = "meta|clock|quantity_ledger|quantity_balance|quantity_history|quantity_reservation|quantity_posting|ledger|receipt|export_journal";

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
                    ("norn.cell.store/4", "norn.cell.store/8")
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
    let mut store = open(&src)?;
    store.bind("scope", SCOPE)?;
    store.commit(&CommitBatch {
        world: WORLD.into(),
        scope: SCOPE.into(),
        idempotency_key: Some("grp-def".into()),
        quantity: Some(QuantityBatch(vec![define()])),
        ..CommitBatch::default()
    })?;
    store.commit(&CommitBatch {
        world: WORLD.into(),
        scope: SCOPE.into(),
        idempotency_key: Some("grp-post".into()),
        quantity: Some(QuantityBatch(vec![post(0, "p1", "fund", 25)])),
        ..CommitBatch::default()
    })?;
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    rt.block_on(async {
        let mut exp = norn_cell::export::Exporter::local(&dir.path().join("exp"))?;
        super::common::export_all(&store, &mut exp).await;
        super::common::restore_with_source_identity(&mut exp, &dst, model(), SCOPE).await?;
        let restored = host(open(&dst)?)?;
        assert_eq!(balance(&restored, "lot")?, (25, 0));
        Ok::<(), Box<dyn std::error::Error>>(())
    })
}
