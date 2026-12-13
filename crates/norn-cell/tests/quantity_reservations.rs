//! Quantity admission, per-lot conservation and immutable replay.
#![allow(
    clippy::expect_used,
    reason = "assertion helpers for generated test histories"
)]

use std::path::Path;

use norn_cell::engine::{NativeEngine, SqlEngine};
use norn_cell::store::QuantityBatch;
use norn_cell::test_door::TestCommit as _;
use norn_cell::{
    CellError, CommitBatch, CommitOutcome, CommitPoint, HostStore, Model, SqliteCell, StoreOptions,
};
use norn_ir::quantity_ledger::{
    LedgerFundingPolicy::{self, Gross, Net},
    LedgerPackIr, QuantityOperation as Op, QuantityRequest as Request,
    QuantityResolution as Resolution, QuantitySlice,
};
use norn_kernel::quantity::{
    QuantityError as Refusal, QuantityKey,
    ReservationStatus::{Expired, Open, Posted},
};
use norn_kernel::{
    CellCommit, CellHost, Command, CommitError, FactExpectation, FactKey, FactMutation,
    FactVersion, FactWrite, LogicalTime,
};
use norn_testkit::{
    hegel::{Hegel, Settings, TestCase, generators as gs},
    insta,
};
use serde_json::{Value, json};

use super::quantity_support::{self, define, parameters, post, request, reserve};

type Host = SqliteCell<Value, String, String>;
type Result<T = (), E = Box<dyn std::error::Error>> = std::result::Result<T, E>;
type Dump = std::collections::BTreeMap<String, Vec<String>>;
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

fn memory() -> Result<Host> {
    Ok(host(HostStore::open_in_memory(model())?)?)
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
    let qs = outcome.receipt().body.quantity.as_ref().expect("quantity");
    qs.first().expect("first request")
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
    let rd = cell.owner().read();
    let item = rd.quantity_balance(WORLD, "stock", &key(account))?;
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
    let operation = match posting {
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
    request(0, operation)
}

fn expire(id: &str) -> Request {
    let reservation_id = id.into();
    request(0, Op::Expire { reservation_id })
}

fn reverse(source: &str, id: &str) -> Request {
    let op = Op::Reverse {
        original_id: source.into(),
        posting_id: id.into(),
    };
    request(0, op)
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
    let specs = [(0, "fund2", "issuance", "lot2"), (1, "ship2", "lot2", dst)];
    for (index, id, source, target) in specs {
        let mut t = pack.templates.get(index).expect("base template").clone();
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
        let out = rec.remaining.first().expect("outgoing");
        assert_eq!(out.amount_unscaled, rem.saturating_neg().to_string());
    }
    Ok(())
}

fn verify_expiry(cell: &mut Host, due: u64) -> Result {
    assert!(cell.expire_quantity_due()?);
    assert!(!cell.expire_quantity_due()?);
    let last = cell.owner().read().receipts()?.pop().expect("expiry");
    assert!(matches!(
        last.body.consumed,
        Some(norn_cell::Consumption::Timer { .. })
    ));
    assert_eq!(last.body.logical_time, due);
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
    let result = reason(reject(&mut sibling, stale, "stale")?);
    assert!(matches!(result, Refusal::StaleVersion { .. }));
    let mut lots = [
        ("a", "lot", "transit", first, held_a, 0_i128),
        ("b", "lot2", "transit2", second, held_b, 0_i128),
    ];
    let mut receipts = Vec::new();
    let first = tc.draw(gs::booleans());
    let tail = tc.draw(gs::vecs(gs::booleans()).max_size(8));
    for (step, second) in [first, !first].into_iter().chain(tail).enumerate() {
        let [left, right] = &mut lots;
        let (id, _, _, _, remaining, shipped) = if second { right } else { left };
        if *remaining == 1 {
            continue;
        }
        let max = remaining.saturating_sub(1);
        let qty = tc.draw(gs::integers::<i128>().min_value(1).max_value(max));
        let delivery = format!("settle-{step}");
        let posted = step == 0 || (step > 1 && tc.draw(gs::booleans()));
        let action = settle(id, posted.then_some(&delivery), Some(qty));
        receipts.push((delivery.clone(), commit(&mut cell, action, &delivery)?));
        *remaining = remaining.saturating_sub(qty);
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
            let late = reject(&mut cell, settle(id, Some("late"), None), "late")?;
            assert_eq!(reason(late), Refusal::Expired);
            verify_expiry(&mut cell, due)?;
        }
        assert_eq!(balance(&cell, src)?, (init.saturating_sub(shipped), 0));
        assert_eq!(balance(&cell, dst)?, (shipped, 0));
        let rd = cell.owner().read();
        let rec = rd.quantity_reservation(WORLD, "stock", id)?.expect("final");
        let exp = if posted { Posted } else { Expired };
        assert_eq!(rec.status, exp);
    }
    for (id, prior) in receipts {
        replay(&mut cell, &id, &prior)?;
    }
    let mut sum = 0_i128;
    for acct in ["issuance", "lot", "lot2", "transit", "transit2"] {
        sum = sum.saturating_add(balance(&cell, acct)?.0);
    }
    assert_eq!(sum, 0);
    cell.owner().read().verify_ledger()?;
    Ok(())
}

const BAD_POST_RES: &str =
    r#"{"kind":"post_reservation","reservation_id":"hold","posting_id":"bad"}"#;

#[test]
fn admission_boundaries_and_posting_history() -> Result {
    norn_testkit::check_property(
        &norn_testkit::Settings::new(file!()).cases(6),
        &(1i128..70),
        |received| {
            let run = || -> Result {
                let loss = 70i128.checked_sub(received).ok_or("bounded loss")?;
                let mut cell = memory()?;
                fund(&mut cell, define(), 100)?;
                let held = commit(&mut cell, reserve(0, "hold", 70, 10), "hold")?;
                assert_eq!(balance(&cell, "lot")?, (100, 70));
                let mut refusals = Vec::new();
                for (id, req) in [
                    ("over", post(0, "over", "ship", 31)),
                    ("early", expire("hold")),
                    ("unreachable", reserve(0, "unreachable", 1, u64::MAX)),
                ] {
                    refusals.push(reason(reject(&mut cell, req, id)?));
                }
                commit(&mut cell, settle("hold", Some("ship"), None), "ship")?;
                refusals.push(reason(reject(
                    &mut cell,
                    settle("hold", None, None),
                    "terminal",
                )?));
                commit(
                    &mut cell,
                    post(0, "receive", "receive", received),
                    "received",
                )?;
                commit(&mut cell, post(0, "loss", "loss", loss), "loss")?;
                let mut balances = Vec::new();
                for account in ["issuance", "lot", "transit", "received", "loss"] {
                    balances.push(balance(&cell, account)?);
                }
                assert_eq!(
                    balances,
                    [(-100, 0), (30, 0), (0, 0), (received, 0), (loss, 0)]
                );
                let posting =
                    |cell: &Host, name| cell.owner().read().quantity_posting(WORLD, "stock", name);
                let original = posting(&cell, "receive")?;
                commit(&mut cell, reverse("receive", "undo"), "undo")?;
                assert_eq!(posting(&cell, "receive")?, original);
                assert_eq!(
                    posting(&cell, "undo")?.expect("row").reverses.as_deref(),
                    Some("receive")
                );
                for id in ["receive", "undo"] {
                    refusals.push(reason(reject(&mut cell, reverse(id, "again"), "again")?));
                }
                for id in ["void", "expire"] {
                    commit(&mut cell, reserve(0, id, 10, 10), id)?;
                }
                commit(&mut cell, settle("void", None, None), "release")?;
                cell.advance_to(LogicalTime::from_millis(10));
                for action in [Some("late"), None] {
                    refusals.push(reason(reject(
                        &mut cell,
                        settle("expire", action, None),
                        "late",
                    )?));
                }
                commit(&mut cell, expire("expire"), "expired")?;
                assert_eq!(balance(&cell, "lot")?, (30, 0));
                assert!(posting(&cell, "late")?.is_none());
                replay(&mut cell, "hold", &held)?;
                let conflict = reject(&mut cell, reserve(0, "hold", 71, 10), "hold")?;
                assert!(matches!(conflict, CellError::IdempotencyConflict(_)));
                let mut max = memory()?;
                fund(&mut max, define(), i128::MAX)?;
                commit(&mut max, reserve(0, "max", i128::MAX, 100), "max")?;
                for (id, req) in [
                    ("overflow", post(0, "overflow", "fund", 1)),
                    ("negative", post(0, "negative", "fund", i128::MIN)),
                    ("excess", reserve(0, "excess", 1, 100)),
                    ("unicode", reserve(0, "e\u{301}", 1, 100)),
                ] {
                    refusals.push(reason(reject(&mut max, req, id)?));
                }
                let short = || Refusal::InsufficientAvailable {
                    account: "lot".into(),
                };
                assert_eq!(
                    refusals,
                    [
                        short(),
                        Refusal::NotExpired,
                        Refusal::InvalidContract,
                        Refusal::Terminal,
                        Refusal::InvalidReversal,
                        Refusal::InvalidReversal,
                        Refusal::Expired,
                        Refusal::Expired,
                        Refusal::Overflow,
                        Refusal::InvalidContract,
                        short(),
                        Refusal::InvalidContract
                    ]
                );
                let mut bad: Value = serde_json::from_str(BAD_POST_RES)?;
                bad["parameters"] = json!(parameters(1));
                assert!(serde_json::from_value::<Op>(bad).is_err());
                Ok(())
            };
            let result = run();
            result.map_err(|error| proptest::test_runner::TestCaseError::fail(error.to_string()))
        },
    );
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
    ("ledger definition pin", r#"UPDATE "_norn_quantity_ledger" SET defined_at=2"#),
    ("ledger surplus", r#"INSERT INTO "_norn_quantity_ledger" SELECT 'other',ledger,version,pack,unrestricted,defined_at FROM "_norn_quantity_ledger""#),
    ("clock lowered", r#"UPDATE "_norn_clock" SET logical_time=0"#),
    ("clock advanced", r#"UPDATE "_norn_clock" SET logical_time=999"#),
    ("balances absent", r#"DELETE FROM "_norn_quantity_balance"; DELETE FROM "_norn_quantity_history""#),
    ("unearned funding", r#"UPDATE "_norn_quantity_balance" SET posted='200'; UPDATE "_norn_quantity_history" SET posted='200'"#),
    ("balance held", r#"UPDATE "_norn_quantity_balance" SET held='0'"#),
    ("balance head", r#"UPDATE "_norn_quantity_balance" SET posted='500' WHERE account='lot'"#),
    ("balance revision", r#"UPDATE "_norn_quantity_balance" SET version=1"#),
    ("balance surplus", r#"INSERT INTO "_norn_quantity_balance" SELECT world,ledger,'extra',unit,layer,posted,held,version FROM "_norn_quantity_balance" WHERE account='lot'"#),
    ("coordinated surplus", r#"INSERT INTO "_norn_quantity_balance" VALUES ('main','stock','loss','item','physical','20','0',1); INSERT INTO "_norn_quantity_history" VALUES ('main','stock','loss','item','physical','20','0',1,1)"#),
    ("snapshot absent", r#"DELETE FROM "_norn_quantity_history" WHERE version=2"#),
    ("snapshot value", r#"UPDATE "_norn_quantity_history" SET posted='200' WHERE version=2"#),
    ("snapshot commit", r#"UPDATE "_norn_quantity_history" SET commit_seq=99 WHERE version=2"#),
    ("snapshot surplus", r#"INSERT INTO "_norn_quantity_history" SELECT 'other',ledger,account,unit,layer,posted,held,version,commit_seq FROM "_norn_quantity_history""#),
    ("hold absent", r#"DELETE FROM "_norn_quantity_reservation""#),
    ("hold creation pin", r#"UPDATE "_norn_quantity_reservation" SET created_at=2"#),
    ("hold status", r#"UPDATE "_norn_quantity_reservation" SET record=json_set(record,'$.status','void')"#),
    ("hold status object", r#"UPDATE "_norn_quantity_reservation" SET record=json_set(record,'$.status',json('{"open":null}'))"#),
    ("hold deadline", r#"UPDATE "_norn_quantity_reservation" SET record=json_set(record,'$.expiresAt',101)"#),
    ("hold vector", r#"UPDATE "_norn_quantity_reservation" SET record=json_set(record,'$.legs[0].amountUnscaled','-1','$.legs[1].amountUnscaled','1')"#),
    ("hold surplus", r#"INSERT INTO "_norn_quantity_reservation" SELECT world,ledger,'extra',record,version,commit_seq,created_at FROM "_norn_quantity_reservation""#),
    ("posting absent", r#"DELETE FROM "_norn_quantity_posting" WHERE id='u'"#),
    ("original vector", r#"UPDATE "_norn_quantity_posting" SET record=json_set(record,'$.legs[0].amountUnscaled','-1','$.legs[1].amountUnscaled','1') WHERE id='a'"#),
    ("posting surplus", r#"INSERT INTO "_norn_quantity_posting" SELECT 'other',ledger,id,record,reverses,version,commit_seq FROM "_norn_quantity_posting""#),
    ("reversal null link", r#"UPDATE "_norn_quantity_posting" SET reverses=NULL WHERE id='u'"#),
    ("reversal wrong link", r#"UPDATE "_norn_quantity_posting" SET reverses='b' WHERE id='u'"#),
    ("reversal coordinated link", r#"UPDATE "_norn_quantity_posting" SET reverses='b',record=json_set(record,'$.reverses','b') WHERE id='u'"#),
];

const SNAP_TABLES: &str = r"meta|clock|quantity_ledger|quantity_balance|quantity_history|quantity_reservation|quantity_posting|ledger|receipt|export_journal";

#[test]
fn projection_damage_refuses_without_repairing_the_file() -> Result {
    norn_testkit::check_property(
        &norn_testkit::Settings::new(file!()).cases(3),
        &(2i128..=20),
        |amount| {
            let run = || -> Result {
                let dir = tempfile::tempdir()?;
                let path = dir.path().join("original");
                let mut cell = host(open(&path)?)?;
                fund(&mut cell, define(), 100)?;
                let reservation = commit(&mut cell, reserve(0, "r", 10, 100), "reserve")?;
                commit(&mut cell, post(0, "a", "ship", 20), "a")?;
                let reversal = commit(&mut cell, reverse("a", "u"), "undo")?;
                commit(&mut cell, post(0, "b", "ship", 20), "b")?;
                cell.advance_to(LogicalTime::from_millis(120));
                let later = commit(&mut cell, post(0, "later", "fund", amount), "later")?;
                let late = reject(&mut cell, settle("r", Some("late"), None), "late")?;
                assert_eq!(reason(late), Refusal::Expired);
                drop(cell);
                let mut changed_pack = quantity_support::pack();
                changed_pack.ontology_artifact.artifact_version = "2".into();
                let changed = serde_json::to_string(&changed_pack)?;
                let replace_pack =
                    format!(r#"UPDATE "_norn_quantity_ledger" SET pack='{changed}'"#);
                let extra = [("pack pin", replace_pack.as_str())];
                let mut formats = Vec::new();
                for (name, damage) in PROJECTION_DAMAGE.iter().copied().chain(extra) {
                    let copy = dir.path().join(name);
                    std::fs::copy(&path, &copy)?;
                    let mut cell = host(open(&copy)?)?;
                    replay(&mut cell, "undo", &reversal)?;
                    replay(&mut cell, "later", &later)?;
                    let engine = NativeEngine::open(&copy, StoreOptions::default())?;
                    engine.execute_batch(damage)?;
                    let snapshot = || -> Vec<_> {
                        let read = |t| {
                            engine
                                .query(&format!("SELECT * FROM _norn_{t}"), &[])
                                .expect(t)
                        };
                        SNAP_TABLES.split('|').map(read).collect()
                    };
                    let before = snapshot();
                    let Err(err) = open(&copy) else {
                        unreachable!("{name}: damaged file reopened")
                    };
                    if let CellError::StoreFormat { found, expected } = &err {
                        let pair = (found.as_str(), expected.as_str());
                        assert_eq!(pair, ("norn.cell.store/4", "norn.cell.store/8"));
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
                    verify_live_refusals(&mut cell, name, [&later, &reservation, &reversal])?;
                    assert_eq!(snapshot(), before, "{name}");
                }
                assert_eq!(formats, ["format downgraded", "coordinated downgrade"]);
                Ok(())
            };
            let result = run();
            result.map_err(|error| proptest::test_runner::TestCaseError::fail(error.to_string()))
        },
    );
    Ok(())
}

fn verify_live_refusals(cell: &mut Host, name: &str, outcomes: [&CommitOutcome; 3]) -> Result {
    let [later, reservation, reversal] = outcomes;
    let checks = match name {
        "boundary moved"
        | "boundary absent"
        | "format downgraded"
        | "coordinated downgrade"
        | "ledger absent" => {
            let mut replacement = define();
            pack(&mut replacement).pack_id = "replacement".into();
            vec![(replacement, "redefine")]
        }
        "pack pin" | "balance head" => vec![
            (original(later).clone(), "later"),
            (post(0, "fresh", "ship", 1), "fresh"),
        ],
        "clock lowered" => vec![
            (original(later).clone(), "later"),
            (settle("r", Some("late"), None), "late"),
        ],
        "hold deadline" | "hold status" | "hold vector" => vec![
            (settle("r", Some("new"), None), "new"),
            (original(reservation).clone(), "reserve"),
        ],
        "hold status object" => {
            let raw = cell
                .owner()
                .read()
                .quantity_reservation(WORLD, "stock", "r");
            assert!(matches!(raw, Err(CellError::Json(_))));
            Vec::new()
        }
        "original vector" => vec![(reverse("a", "fresh"), "fresh")],
        "posting absent"
        | "reversal null link"
        | "reversal wrong link"
        | "reversal coordinated link" => {
            assert!(cell.owner().read().verify_ledger().is_err());
            vec![
                (reverse("a", "fresh"), "fresh"),
                (original(reversal).clone(), "undo"),
            ]
        }
        _ => Vec::new(),
    };
    for (req, id) in checks {
        assert_eq!(reason(reject(cell, req, id)?), Refusal::Corrupt);
    }
    Ok(())
}

fn append_pre_pr_event(path: &std::path::Path, event: &serde_json::Value) -> norn_cell::Receipt {
    fn hash<T: serde::Serialize>(value: &T) -> String {
        norn_ir::canonical::HashProfile::Norn1
            .hash_canonical_bytes(&norn_ir::canonical::canonical_json_of(value).expect("canonical"))
    }
    fn text<T: serde::Serialize>(value: &T) -> String {
        String::from_utf8(norn_ir::canonical::canonical_json_of(value).expect("canonical"))
            .expect("UTF-8")
    }
    let engine = NativeEngine::open(path, StoreOptions::default()).expect("engine");
    engine.transaction(|| -> Result<norn_cell::Receipt, CellError> {
        let (seq, prev) = engine.query_optional(
            r#"SELECT "seq", "hash" FROM "_norn_ledger" ORDER BY "seq" DESC LIMIT 1"#, &[],
            |row| Ok((row.get::<i64>(0)?, row.get::<String>(1)?)),
         )?.map_or_else(|| (1, "0".repeat(64)), |(seq, hash)| (seq.checked_add(1).expect("fixture sequence"), hash));
        let commit_seq: i64 = engine.query_row(r#"SELECT COALESCE(MAX("commit_seq"), 0)+1 FROM "_norn_receipt""#, &[], |row| row.get(0))?;
        let batch = CommitBatch {
            world: "main".into(), scope: "tenant/dev".into(),
            idempotency_key: Some(format!("legacy-{commit_seq}")),
            events: vec![norn_ir::RuntimeValue::from_json(event.clone()).expect("runtime event")],
            ..CommitBatch::default()
        };
        let original_batch = serde_json::json!({
            "world":"main", "scope":"tenant/dev", "logicalTime":0,
            "idempotencyKey":batch.idempotency_key, "writes":[], "facts":[],
            "links":[], "events":[event], "effects":[],
        });
        assert_eq!(text(&batch), text(&original_batch));
        let head = hash(&serde_json::json!({"seq":seq,"commitSeq":commit_seq,"world":"main","event":event,"prev":prev}));
        let body = norn_cell::ReceiptBody {
            commit_seq: u64::try_from(commit_seq).expect("commit"), definitions_version: 0,
            world: "main".into(), logical_time: 0, idempotency_key: batch.idempotency_key.clone(),
            request_hash: hash(&original_batch), quantity: norn_cell::ReceiptQuantityRequests::None, quantity_result: norn_cell::ReceiptQuantityResults::None, quantity_intent: norn_cell::QuantityIntentPin::None, consumed: None, written: vec![], linked: vec![],
            first_event_seq: u64::try_from(seq).expect("sequence"), event_count: 1,
            ledger_head: head.clone(), enqueued: vec![], scheduled: vec![],
            fork_pin: None,
            atomic_through: norn_cell::AtomicBackfillSpan::None,
        };
        engine.execute(r#"INSERT INTO "_norn_ledger" ("seq","commit_seq","world","event","prev_hash","hash") VALUES (?1,?2,?3,?4,?5,?6)"#, &[seq.into(), commit_seq.into(), "main".into(), text(event).into(), prev.into(), head.into()])?;
        let receipt_hash = hash(&body);
        engine.execute(r#"INSERT INTO "_norn_receipt" ("commit_seq","world","idempotency_key","request_hash","receipt","receipt_hash") VALUES (?1,?2,?3,?4,?5,?6)"#, &[commit_seq.into(), "main".into(), batch.idempotency_key.into(), body.request_hash.clone().into(), text(&body).into(), receipt_hash.clone().into()])?;
        engine.execute(r#"UPDATE "_norn_clock" SET logical_time=0,commit_seq=?1,receipt_hash=?2 WHERE id=1"#, &[commit_seq.into(), receipt_hash.clone().into()])?;
        Ok(norn_cell::Receipt { body, hash: receipt_hash })
    }).expect("original ordinary append")
}

fn batch(id: &str, quantity: impl Into<QuantityBatch<Request>>) -> CommitBatch {
    CommitBatch {
        world: WORLD.into(),
        scope: SCOPE.into(),
        idempotency_key: Some(id.into()),
        quantity: Some(quantity.into()),
        ..CommitBatch::default()
    }
}

fn rejected_batch(store: &mut HostStore, batch: &CommitBatch) -> Result<CellError> {
    let before = store.read().dump()?;
    let err = store.commit(batch).expect_err("refusal");
    assert_eq!(store.read().dump()?, before);
    Ok(err)
}

fn interrupted_commit(store: &mut HostStore, batch: &CommitBatch) -> Result {
    use CommitPoint::{
        Committed, EffectsEnqueued, EventsAppended, FactsApplied, LinksApplied, ReceiptWritten,
    };
    let points = [
        FactsApplied,
        LinksApplied,
        EventsAppended,
        EffectsEnqueued,
        ReceiptWritten,
        Committed,
    ];
    for point in points {
        let before = store.read().dump()?;
        let result = store.commit_probed(batch, &mut |seen| {
            if seen == point {
                Err(CellError::Engine("interrupted".into()))
            } else {
                Ok(())
            }
        });
        assert!(result.is_err(), "{point:?}");
        assert_eq!(
            before == store.read().dump()?,
            point != Committed,
            "{point:?}"
        );
        store.read().verify_ledger()?;
    }
    Ok(())
}

#[test]
fn reservation_admission_and_replay_bind_amount_intent_and_absences() -> Result {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    norn_testkit::check_property(
        &norn_testkit::Settings::new(file!()).cases(4),
        &(1i128..=80),
        |amount| {
            let run = || -> Result {
                quantity_upgrade_preserves_legacy_receipts_at_all_commit_seams(amount)?;
                sparse_vectors_and_pending_incoming_preserve_disjoint_fences(amount)?;
                declaration_limits_are_atomic_and_diagnostics_are_bounded(amount)?;
                caller_intent_cannot_mask_changed_wire_fields(amount)?;
                runtime.block_on(atomic_groups_fence_absences_and_replay_through_restore(
                    amount,
                ))?;
                Ok(())
            };
            run().map_err(|error| proptest::test_runner::TestCaseError::fail(error.to_string()))
        },
    );
    Ok(())
}

fn quantity_upgrade_preserves_legacy_receipts_at_all_commit_seams(amount: i128) -> Result {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("legacy");
    let mut store = open(&path)?;
    store.bind("scope", SCOPE)?;
    drop(store);
    let events = [
        json!({"type": "quantity.transition"}),
        json!({"type": "quantity.transition", "request": define()}),
        json!({"type": "norn.cell.store/5"}),
        json!({"type": "norn.cell.store/5", "quantityBoundary": {"seq": 1, "commitSeq": 1}}),
        json!({"type": "norn.cell.store/6"}),
        json!({"type": "norn.cell.store/6", "quantityBoundary": {"seq": 1, "commitSeq": 1}}),
    ];
    let originals: Vec<_> = events
        .iter()
        .map(|e| append_pre_pr_event(&path, e))
        .collect();
    let mut store = open(&path)?;
    let mut legacy_handle = open(&path)?;
    let definition = batch("define", define());
    interrupted_commit(&mut store, &definition)?;
    let expected = store.read().dump()?;
    drop(store);
    let mut store = open(&path)?;
    assert!(matches!(
        store.commit(&definition)?,
        CommitOutcome::Replayed(_)
    ));
    assert_eq!(store.read().dump()?, expected);
    drop(store);
    let funding = fenced(&legacy_handle, post(0, "fund", "fund", amount));
    legacy_handle.commit(&batch("fund", funding))?;
    legacy_handle.verified_head()?;
    drop(legacy_handle);
    let suffix = append_pre_pr_event(&path, &json!({"type": "quantity.transition"}));
    let mut cell = host(open(&path)?)?;
    for r in originals.iter().chain([&suffix]) {
        assert_eq!(
            cell.owner().read().receipt_at(r.body.commit_seq)?.as_ref(),
            Some(r)
        );
    }
    assert_eq!(cell.owner().read().quantity_version(WORLD, "stock")?, 2);
    let before = cell.owner().read().dump()?;
    let event = json!({"type": "quantity.transition"});
    let refused = cell.commit_host_events_idempotently("reserved", vec![event]);
    assert!(matches!(
        refused,
        Err(CellError::Quantity(Refusal::InvalidContract))
    ));
    assert_eq!(cell.owner().read().dump()?, before);
    Ok(())
}

#[test]
fn same_vector_netting_requires_both_accounts_to_opt_in() -> Result {
    norn_testkit::check_property(
        &norn_testkit::Settings::new(file!()).cases(6),
        &(1i128..=10_000),
        |amount| {
            let run = || -> Result {
                for (lot, transit) in [(Gross, Gross), (Gross, Net), (Net, Gross), (Net, Net)] {
                    let mut def = define();
                    let pack = pack(&mut def);
                    for (account, policy) in pack.accounts.iter_mut().skip(1).zip([lot, transit]) {
                        account.funding = policy;
                    }
                    let mut circle = pack.templates.get(1).expect("ship").clone();
                    circle.template_id = "circle".into();
                    let mut returning = circle.legs.clone();
                    let [out, inc] = returning.as_mut_slice() else {
                        unreachable!("two legs")
                    };
                    (out.leg_id, out.account_id) = ("back-out".into(), "transit".into());
                    (inc.leg_id, inc.account_id) = ("back-in".into(), "lot".into());
                    circle.legs.extend(returning);
                    pack.templates.push(circle);
                    let mut cell = memory()?;
                    commit(&mut cell, def, "define")?;
                    let before = cell.owner().read().dump()?;
                    if let Err(error) =
                        commit(&mut cell, hold("circle", "circle", amount, 100), "circle")
                    {
                        assert!(matches!(
                            reason(error),
                            Refusal::InsufficientAvailable { .. }
                        ));
                        assert_eq!(cell.owner().read().dump()?, before);
                        assert_ne!((lot, transit), (Net, Net));
                    } else {
                        assert_eq!(
                            [balance(&cell, "lot")?, balance(&cell, "transit")?],
                            [(0, 0); 2]
                        );
                        let err = reject(
                            &mut cell,
                            settle("circle", None, Some(amount)),
                            "unfunded remainder",
                        )?;
                        assert!(matches!(reason(err), Refusal::InsufficientAvailable { .. }));
                        commit(&mut cell, settle("circle", Some("finish"), None), "finish")?;
                        cell.owner().read().verify_ledger()?;
                        assert_eq!((lot, transit), (Net, Net));
                    }
                }

                Ok(())
            };
            let result = run();
            result.map_err(|error| proptest::test_runner::TestCaseError::fail(error.to_string()))
        },
    );
    Ok(())
}

fn sparse_vectors_and_pending_incoming_preserve_disjoint_fences(amount: i128) -> Result {
    let mut def = two_lots(true);
    let pack = pack(&mut def);
    let mut sparse = pack.templates.get(1).expect("ship").clone();
    sparse.template_id = "sparse".into();
    let mut other = pack.templates.last().expect("ship2").clone();
    other.legs.last_mut().expect("incoming").account_id = "transit2".into();
    for (template, parameter, suffix) in [(&mut sparse, "q1", ""), (&mut other, "q2", "2")] {
        template
            .parameters
            .first_mut()
            .expect("parameter")
            .parameter_id = parameter.into();
        for leg in &mut template.legs {
            leg.leg_id.push_str(suffix);
            leg.amount.terms.first_mut().expect("term").parameter_id = parameter.into();
        }
    }
    sparse.parameters.extend(other.parameters);
    sparse.legs.extend(other.legs);
    pack.templates.push(sparse);
    let mut cell = memory()?;
    fund(&mut cell, def, 100)?;
    commit(&mut cell, post(0, "fund2", "fund2", 100), "fund2")?;
    let holds = [("a", "ship"), ("b", "ship2")]
        .map(|(id, template)| fenced(cell.owner(), hold(id, template, amount, 100)));
    for (id, req) in ["a", "b"].into_iter().zip(holds) {
        assert_eq!(req.balance_versions.len(), 1);
        let outcome = commit(&mut cell, req, id)?;
        replay(&mut cell, id, &outcome)?;
    }
    let rd = cell.owner().read();
    assert_eq!(
        rd.quantity_balance(WORLD, "stock", &key("transit"))?
            .version,
        0
    );
    let pending = reject(&mut cell, hold("pending", "receive", 10, 100), "pending")?;
    assert!(matches!(
        reason(pending),
        Refusal::InsufficientAvailable { .. }
    ));
    let postings = [("one", 10, 0), ("two", 0, 10)].map(|(id, a, b)| {
        let mut req = post(0, id, "sparse", 10);
        let Op::Post { parameters, .. } = &mut req.operation else {
            unreachable!("post")
        };
        *parameters = [("q1", a), ("q2", b)]
            .map(|(id, q)| norn_ir::quantity_ledger::LedgerParameterValue {
                parameter_id: id.into(),
                scale: 0,
                unscaled: q.to_string(),
            })
            .into();
        fenced(cell.owner(), req)
    });
    for (id, req) in ["one", "two"].into_iter().zip(postings) {
        assert_eq!(req.balance_versions.len(), 2);
        commit(&mut cell, req, id)?;
    }
    assert_eq!(
        [balance(&cell, "lot")?, balance(&cell, "lot2")?],
        [(90, amount); 2]
    );
    assert!(serde_json::from_value::<LedgerFundingPolicy>(json!("implicit")).is_err());
    Ok(())
}

fn declaration_limits_are_atomic_and_diagnostics_are_bounded(amount: i128) -> Result {
    use norn_checker::quantity_ledger::{
        MAX_LEDGER_DIAGNOSTIC_BYTES, compile_ledger_pack, diagnostic_codes,
    };
    let mut def = define();
    let sample = pack(&mut def).accounts.get(1).expect("sample").clone();
    let mk_acct = |i| norn_ir::quantity_ledger::LedgerAccountIr {
        account_id: format!("declared-{i}"),
        ..sample.clone()
    };
    pack(&mut def).accounts.extend((5..100).map(mk_acct));
    let mut cell = memory()?;
    let set_lim = |r: &mut Request, n| {
        let Op::Define { account_limit, .. } = &mut r.operation else {
            unreachable!("define")
        };
        *account_limit = n;
    };
    set_lim(&mut def, 99);
    assert_eq!(
        reason(reject(&mut cell, def.clone(), "define")?),
        Refusal::InvalidContract
    );
    set_lim(&mut def, 100);
    let mut malformed = define();
    pack(&mut malformed).pack_id = "x".repeat(131_072);
    let first = pack(&mut malformed).accounts.first_mut().expect("first");
    first.allowed_unit_ids = vec!["item".into(); 16_000];
    let diags = compile_ledger_pack(pack(&mut malformed)).expect_err("diagnostics");
    assert_eq!(diags.diagnostics.len(), 1);
    let code = &diags.diagnostics.first().expect("bounded").code;
    assert_eq!(*code, diagnostic_codes::TOO_MANY_DIAGNOSTICS);
    assert!(serde_json::to_vec(&diags.diagnostics)?.len() <= MAX_LEDGER_DIAGNOSTIC_BYTES);
    assert!(norn_ir::canonical::canonical_json_of(&malformed)?.len() < 256 * 1024);
    assert_eq!(
        reason(reject(&mut cell, malformed, "define")?),
        Refusal::InvalidContract
    );
    fund(&mut cell, def, amount)?;
    let canonical = partition("é", define());
    let noncanon = partition("e\u{301}", define());
    assert_eq!(
        reason(reject(&mut cell, noncanon.clone(), "unicode")?),
        Refusal::InvalidContract
    );
    let identity = commit(&mut cell, canonical, "unicode")?;
    assert_eq!(
        reason(reject(&mut cell, noncanon, "unicode")?),
        Refusal::InvalidContract
    );
    replay(&mut cell, "unicode", &identity)?;
    commit(&mut cell, partition("é", post(0, "new", "fund", 20)), "new")?;
    Ok(())
}

fn partition(id: &str, req: Request) -> Request {
    Request {
        ledger_id: id.into(),
        ..req
    }
}

fn group(req: Request) -> QuantityBatch<Request> {
    QuantityBatch(vec![req.clone(), partition("destination", req)])
}

fn marker(id: &str) -> FactWrite {
    let values = [(
        "label".into(),
        norn_ir::RuntimeValue::String("atomic".into()),
    )]
    .into();
    FactWrite {
        key: FactKey::new("fixture.Marker", id),
        expected: FactVersion::ABSENT,
        mutation: FactMutation::Put { values },
    }
}

const EFFECTS_JSON: &str = r#"[{"perform":{"id":"notify","generation":0,"idempotency_key":"notify","freshness":"append_only","deadline":null,"payload":"notify"}},{"schedule":{"id":"alarm","due":10,"payload":"alarm"}}]"#;
const BEFORE_WRITE: &str =
    r#"[{"put":{"objectType":"fixture.Marker","key":"a","values":{"label":"before"}}}]"#;

fn proposal() -> CellCommit<Value, String, String> {
    let mut commit = CellCommit::empty();
    commit.writes.push(marker("result"));
    commit.events.push(json!("atomic"));
    commit.effects = serde_json::from_str(EFFECTS_JSON).expect("effects");
    commit
}

fn caller_intent_cannot_mask_changed_wire_fields(amount: i128) -> Result {
    let mut store = HostStore::open_in_memory(model())?;
    store.bind("scope", SCOPE)?;
    let mut input = batch("same", define());
    input.quantity_intent = norn_cell::QuantityIntentPin::Pinned(format!("caller-{amount}"));
    let mut wire = serde_json::to_value(&input)?;
    wire["writes"] = serde_json::from_str(BEFORE_WRITE)?;
    let input = serde_json::from_value(wire.clone())?;
    let first = store.commit(&input)?;
    assert_ne!(first.receipt().body.quantity_intent, input.quantity_intent);
    wire["quantityIntent"] = serde_json::to_value(&first.receipt().body.quantity_intent)?;
    let mut revised = define();
    let Op::Define { account_limit, .. } = &mut revised.operation else {
        unreachable!("definition")
    };
    *account_limit = account_limit.saturating_add(1);
    #[rustfmt::skip]
    let changed = [
        ("quantity", Value::Null),
        ("quantity", serde_json::to_value(revised)?),
        ("events", json!(["changed"])),
        ("effects", json!([{"cancel_timer":{"timerId":"changed"}}])),
        ("consumes", json!({"kind":"observation","observationId":"changed"})),
        ("links", json!([{"remove":{"objectType":"fixture.Marker","link":"x","source":"a","target":"b"}}])),
        ("writes", json!([{"put":{"objectType":"fixture.Marker","key":"a","values":{"label":"changed"}}}])),
    ];
    for (field, value) in changed {
        let mut request = wire.clone();
        request[field] = value;
        let batch = serde_json::from_value(request)?;
        let err = rejected_batch(&mut store, &batch)?;
        assert!(matches!(err, CellError::IdempotencyConflict(_)), "{field}");
    }
    assert_eq!(
        store.commit(&input)?,
        CommitOutcome::Replayed(first.receipt().clone())
    );
    Ok(())
}

fn prepare_group(store: &mut HostStore) -> Result<CommitOutcome> {
    store.bind("scope", SCOPE)?;
    let single = QuantityBatch::from(define());
    let pair = group(define());
    let scalar = serde_json::to_string(&define())?;
    assert_eq!(serde_json::to_string(&single)?, scalar);
    assert_eq!(
        serde_json::from_str::<QuantityBatch<Request>>(&scalar)?,
        single
    );
    let pair_s = serde_json::to_string(&pair)?;
    assert_eq!(
        serde_json::from_str::<QuantityBatch<Request>>(&pair_s)?,
        pair
    );
    let definition = batch("define", pair);
    let foreign = CommitBatch {
        scope: "another/dev".into(),
        ..definition.clone()
    };
    assert_eq!(
        reason(rejected_batch(store, &foreign)?),
        Refusal::InvalidContract
    );
    store.commit(&definition)?;
    let duplicate = batch("duplicate", QuantityBatch(vec![define(); 2]));
    for changed in [&foreign, &duplicate] {
        assert_eq!(
            reason(rejected_batch(store, changed)?),
            Refusal::InvalidContract
        );
    }
    let complete = |store: &HostStore, group: QuantityBatch<Request>| {
        QuantityBatch(group.0.into_iter().map(|req| fenced(store, req)).collect())
    };
    let mut funding = batch("fund", complete(store, group(post(0, "fund", "fund", 10))));
    funding.logical_time = 5;
    store.commit(&funding)?;
    let mut reserve = batch("pending", fenced(store, reserve(0, "pending", 4, 10)));
    reserve.logical_time = 5;
    interrupted_commit(store, &reserve)?;
    let held = store.commit(&reserve)?;
    assert!(matches!(held, CommitOutcome::Replayed(_)));
    funding.logical_time = 6;
    assert!(matches!(
        store.commit(&funding)?,
        CommitOutcome::Replayed(_)
    ));
    let reqs = funding.quantity.as_mut().expect("quantity");
    reqs.0.first_mut().expect("first").operation = post(0, "fund", "fund", 11).operation;
    let err = rejected_batch(store, &funding)?;
    assert!(matches!(err, CellError::IdempotencyConflict(_)));
    Ok(held)
}

async fn export(store: &HostStore, path: &Path) -> Result<norn_cell::export::Exporter> {
    let mut exporter = norn_cell::export::Exporter::local(path)?;
    for seq in 1..=store.export_commit_count()? {
        exporter
            .append(&store.export_record(seq)?.expect("record"))
            .await?;
    }
    Ok(exporter)
}

fn restore_dump(store: &HostStore, restored: bool) -> Result<Dump> {
    let mut dump = store.read().dump()?;
    assert_eq!(
        store.perform_fence_generation("notify")?,
        restored.then_some(0)
    );
    if restored {
        for (table, marker) in [
            ("_norn_meta", r#"["restore:perform_fence:notify","0"]"#),
            ("_norn_outbox_record", "restoreFenced"),
        ] {
            let rows = dump.get_mut(table).expect("restore table");
            let before = rows.len();
            rows.retain(|row| !row.contains(marker));
            assert_eq!(rows.len().saturating_add(1), before, "{table}");
        }
    }
    Ok(dump)
}

async fn atomic_groups_fence_absences_and_replay_through_restore(amount: i128) -> Result {
    use CommitError::Host as HostErr;
    use Refusal::InsufficientAvailable as Short;
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("cell");
    let mut store = open(&path)?;
    let reservation = prepare_group(&mut store)?;
    let mut cell = host(store)?;
    let mut proposal = proposal();
    let absence = marker(&format!("missing-{amount}"));
    proposal.reads.push(FactExpectation {
        key: absence.key.clone(),
        expected: FactVersion::ABSENT,
    });
    cell.commit(CellCommit {
        writes: vec![absence.clone()],
        ..CellCommit::empty()
    })?;
    let mut postings = group(post(0, "ship", "ship", 6)).0;
    postings.last_mut().expect("destination").operation = post(0, "ship", "ship", 11).operation;
    let to_fenced = |req| fenced(cell.owner(), req);
    let mut postings: Vec<_> = postings.into_iter().map(to_fenced).collect();
    let before = cell.owner().read().dump()?;
    let stale = cell.commit_action_quantity(proposal.clone(), &postings, "ship");
    assert!(matches!(stale, Err(CommitError::Conflict { key, .. }) if key == absence.key));
    proposal.reads.clear();
    let short = cell.commit_action_quantity(proposal.clone(), &postings, "ship");
    assert!(matches!(
        short,
        Err(HostErr(CellError::Quantity(Short { .. })))
    ));
    assert_eq!(cell.owner().read().dump()?, before);
    let [a, b] = postings.as_mut_slice() else {
        unreachable!("two partitions")
    };
    b.operation = a.operation.clone();
    let first = cell.commit_action_quantity(proposal.clone(), &postings, "ship")?;
    let committed = cell.owner().read().dump()?;
    assert_eq!(
        cell.commit_action_quantity(proposal.clone(), &postings, "ship")?,
        first
    );
    assert_eq!(first.written.len(), 1);
    assert_eq!(cell.pending_commands()?.len(), 1);
    assert_eq!(cell.pending_timers()?.len(), 1);
    let mut altered = postings.clone();
    altered.reverse();
    let reordered = cell.commit_action_quantity(proposal.clone(), &altered, "ship");
    assert!(matches!(
        reordered,
        Err(HostErr(CellError::IdempotencyConflict(_)))
    ));
    for req in &mut altered {
        req.operation = post(0, "competing", "ship", 6).operation;
    }
    let loser = cell.commit_action_quantity(CellCommit::empty(), &altered, "competing");
    let Err(HostErr(error)) = loser else {
        unreachable!("stale partition: {loser:?}")
    };
    assert!(matches!(reason(error), Refusal::StaleVersion { .. }));
    assert_eq!(cell.owner().read().dump()?, committed);
    let rd = cell.owner().read();
    for ledger in ["stock", "destination"] {
        assert_eq!(rd.quantity_balance(WORLD, ledger, &key("lot"))?.posted, "4");
    }
    let head = cell.owner().verified_head()?;
    let mut exporter = export(cell.owner(), &dir.path().join("export")).await?;
    drop(cell);
    let restored = dir.path().join("restored");
    super::common::restore_with_source_identity(&mut exporter, &restored, model(), SCOPE).await?;
    let fork = dir.path().join("fork");
    std::fs::copy(&path, &fork)?;
    for (path, final_time) in [(&path, 200), (&restored, 175), (&fork, 150)] {
        let mut store = open(path)?;
        assert_eq!(restore_dump(&store, path == &restored)?, committed);
        assert_eq!(store.verified_head()?, head);
        assert_eq!(store.read().next_timer_due()?, Some(10));
        assert!(store.read().due_quantity_timer(9)?.is_none());
        let older = batch("older", partition("other", define()));
        assert_eq!(
            reason(rejected_batch(&mut store, &older)?),
            Refusal::ClockRegression
        );
        let mut cell = host(store)?;
        assert_eq!(cell.now().as_millis(), 5);
        assert_eq!(
            cell.commit_action_quantity(proposal.clone(), &postings, "ship")?,
            first
        );
        replay(&mut cell, "pending", &reservation)?;
        cell.advance_to(LogicalTime::from_millis(10));
        verify_expiry(&mut cell, 10)?;
        assert_eq!(balance(&cell, "lot")?, (4, 0));
        cell.advance_to(LogicalTime::from_millis(final_time));
        cell.commit_host_events_idempotently("ordinary", vec![json!("clock advanced")])?;
        assert_eq!(cell.owner().read().clock_floor()?, final_time);
    }
    Ok(())
}
