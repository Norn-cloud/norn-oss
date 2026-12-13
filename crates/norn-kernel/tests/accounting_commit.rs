#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::pedantic,
    reason = "integration-test fixtures"
)]
#![deny(
    clippy::match_wildcard_for_single_variants,
    clippy::format_collect,
    clippy::format_push_string,
    clippy::inefficient_to_string,
    clippy::large_types_passed_by_value,
    clippy::needless_pass_by_value,
    clippy::large_futures
)]
use crate::support::{assert_hegel, commit_writes, delete_fact, jv, key, put_fact, rec};
use norn_ir::ObjectTypeDef;
use norn_kernel::cell_host::JsonObject;
use norn_kernel::{
    CellCommit, CellHost, Command, CommandId, Effect, FactKey, FactVersion, FactWrite,
    FreshnessPolicy, Generation, IdempotencyKey,
};
use norn_testkit::{cell_host::MemoryCell, hegel::generators as gs};
use serde_json::json;
type Cell = MemoryCell<String, JsonObject, JsonObject>;
const LEG_TYPE: &str = "ledger.GLLeg";
const BASE_TYPE: &str = "ledger.BaseLeg";
fn types() -> Vec<ObjectTypeDef> {
    jv(json!([
        {"name": BASE_TYPE, "properties": [ {"id": "journal_id", "type": {"kind": "text"}},
        {"id": "leg", "type": {"kind": "json-ext"}} ]}, {"name": LEG_TYPE, "extends": BASE_TYPE,
        "accountingLeg": {"journalIdProperty": "journal_id", "legProperty": "leg"}},
        {"name": "ledger.SpecialLeg", "extends": LEG_TYPE}
    ]))
}
type Leg<'a> = (&'a str, &'a str, &'a str, &'a str, &'a str, u8);
fn write((id, book, unit, amount, journal, precision): Leg<'_>) -> FactWrite {
    let values = rec(json!({
        "journal_id": journal, "leg": { "legId": id,
        "account": {"scopeKey": "tenant-1", "bookId": book, "graphId": "chart-1",
        "graphVersion": 4, "accountId": format!("account-{id}")},
        "unitId": unit, "unitPrecision": precision, "layerId": "actual", "amountUnscaled": amount }
    }));
    put_fact(FactKey::new(LEG_TYPE, id), FactVersion::ABSENT, values)
}
fn cell() -> Cell {
    MemoryCell::new(|command: &Command<JsonObject>| command.payload.clone()).with_types(types())
}
fn effect() -> Effect<JsonObject, JsonObject> {
    Effect::Perform(Command {
        id: CommandId("side-effect".into()),
        generation: Generation(0),
        idempotency_key: IdempotencyKey("side-effect".into()),
        freshness: FreshnessPolicy::AppendOnly,
        deadline: None,
        payload: JsonObject::new(),
    })
}
#[test]
fn journal_balance_is_exact_and_partitioned_by_book_and_unit() {
    norn_testkit::finite::check_property(
        9_007_199_254_740_993_i64..=9_007_199_254_740_999,
        |amount| {
            let positive = amount.to_string();
            let negative = format!("-{amount}");
            let leg = |id, amount| (id, "book", "USD", amount, "journal", 2);
            let mut debit = write(leg("debit", positive.as_str()));
            debit.key.object_type =
                norn_kernel::cell_host::ObjectTypeName("ledger.SpecialLeg".into());
            let mut host = cell();
            host.commit(commit_writes(vec![
                debit,
                write(leg("credit", negative.as_str())),
                write(("eur-debit", "book", "EUR", "250", "journal", 2)),
                write(("eur-credit", "book", "EUR", "-250", "journal", 2)),
            ]))
            .unwrap();
            assert!(
                host.load(&FactKey::new(LEG_TYPE, "debit"))
                    .unwrap()
                    .exists()
            );
            assert_eq!(host.ledger().len(), 1);
            let debit = leg("debit", "100");
            for (legs, code) in [
                (vec![debit, leg("credit", "-99")], "journal.unbalanced"),
                (
                    vec![debit, ("credit", "book", "EUR", "-100", "journal", 2)],
                    "journal.unbalanced_by_unit",
                ),
                (
                    vec![debit, ("credit", "other", "USD", "-100", "journal", 2)],
                    "journal.too_few_legs",
                ),
                (
                    vec![
                        debit,
                        leg("credit", "-100"),
                        ("other-debit", "book", "USD", "100", "other", 3),
                        ("other-credit", "book", "USD", "-100", "other", 3),
                    ],
                    "journal.unit_precision_mismatch",
                ),
            ] {
                let mut host = cell();
                let refusal = host
                    .commit(CellCommit {
                        writes: legs.into_iter().map(write).collect(),
                        events: vec!["posting".into()],
                        effects: vec![effect()],
                        ..CellCommit::empty()
                    })
                    .unwrap_err();
                assert_eq!(refusal.code(), code);
                assert!(
                    !host
                        .load(&FactKey::new(LEG_TYPE, "debit"))
                        .unwrap()
                        .exists()
                );
                assert!(host.ledger().is_empty() && host.outbox().is_empty());
            }
        },
    );
}
#[test]
fn posted_legs_are_immutable_through_both_concrete_and_ancestor_keys() {
    assert_hegel(|tc| {
        let id = key(&tc);
        let credit = format!("{id}-credit");
        let amount = tc.draw(gs::integers::<u32>().min_value(1)).to_string();
        let negative = format!("-{amount}");
        let ty = [LEG_TYPE, BASE_TYPE][usize::from(tc.draw(gs::booleans()))];
        let mut host = cell();
        host.commit(commit_writes(vec![
            write((&id, "book", "USD", &amount, "journal", 2)),
            write((&credit, "book", "USD", &negative, "journal", 2)),
        ]))
        .unwrap();
        let concrete = FactKey::new(LEG_TYPE, id.as_str());
        let before = host.load(&concrete).unwrap();
        let key = FactKey::new(ty, id.as_str());
        for (write, code) in [
            (
                put_fact(key.clone(), before.version, before.values.clone().unwrap()),
                "journal.posted_immutable",
            ),
            (delete_fact(key, before.version), "journal.delete_forbidden"),
        ] {
            let refusal = host
                .commit(CellCommit {
                    writes: vec![write],
                    effects: vec![effect()],
                    ..CellCommit::empty()
                })
                .unwrap_err();
            assert_eq!(refusal.code(), code);
            assert_eq!(host.load(&concrete).unwrap(), before);
            assert_eq!(host.ledger().len(), 1);
            assert!(host.outbox().is_empty());
        }
    });
}
