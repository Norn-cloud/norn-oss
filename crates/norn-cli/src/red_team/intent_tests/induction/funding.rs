use super::Result;
use super::coupled::{Family, assert_all_proved, assert_unproved_pair, rewrite};

const MONEY: Family = Family {
    root: (
        "fund.Balance",
        "fund.balance.within_limit",
        &["fund.allocate", "fund.open_balance"],
    ),
    child: (
        "fund.Allocation",
        "fund.allocation.positive_amount",
        &["fund.allocate"],
    ),
    link: "balance",
    shared: &["fund.allocate"],
};

const FUNDING_SOURCE: &str = r#"import { E, Norn, T } from "@norn/authoring/v2"
export const fund = Norn.domain({ namespace: "fund", version: "1.0.0", timezone: "UTC", scope: ["org", "environment"], access: "fund.access" })
export const Balance = Norn.object(fund, {
  name: "Balance", implements: ["core.Process"],
  properties: {
    currency: T.currency(),
    available: T.decimal({ scale: 2, lo: "0.00", hi: "1000.00", currencySource: { property: "currency" }, additivity: { kind: "semi_additive" } }),
  },
  invariants: { within_limit: (b) => b.available <= E.dec("500.00") },
})
export const Allocation = Norn.object(fund, {
  name: "Allocation", implements: ["core.Process"],
  properties: {
    currency: T.currency(),
    amount: T.decimal({ scale: 2, lo: "0.00", hi: "1000.00", currencySource: { property: "currency" }, additivity: { kind: "additive" } }),
  },
  links: { balance: T.link(Balance, "one") },
  invariants: { positive_amount: (a) => a.amount > E.dec("0.00") },
})
export const invalid = Norn.refusal(fund, { code: "invalid", status: "precondition" })
export const openBalance = Norn.action(fund, {
  id: "open_balance", produces: { balance: Balance }, refusal: [invalid],
  input: { currency: Balance.properties.currency, available: Balance.properties.available },
  decide: (ctx) => ({
    refuse: [Norn.refuseIf(ctx.input.available > E.dec("500.00"), invalid)],
    write: { balance: { currency: ctx.input.currency, available: ctx.input.available } },
  }),
})
export const allocate = Norn.action(fund, {
  id: "allocate", pins: { balance: Balance }, produces: { allocation: Allocation }, refusal: [invalid],
  input: { amount: Allocation.properties.amount },
  decide: (ctx) => ({
    refuse: [Norn.refuseIf(ctx.input.amount <= E.dec("0.00"), invalid), Norn.refuseIf(ctx.input.amount > ctx.balance.available, invalid)],
    write: {
      balance: { available: E.sub(ctx.balance.available, ctx.input.amount) },
      allocation: { currency: ctx.balance.currency, amount: ctx.input.amount, balance: ctx.balance },
    },
  }),
})
export const access = Norn.access(fund, { id: "access", roles: ["editor"], grants: { editor: [openBalance, allocate] } })"#;

#[test]
fn coupled_money_records_prove_both_rows_with_currency_annotations() -> Result<()> {
    assert_all_proved(FUNDING_SOURCE, &MONEY)?;
    Ok(())
}

#[test]
fn removing_available_bound_guard_denies_coupled_proof_for_both() -> Result<()> {
    let source = rewrite(
        FUNDING_SOURCE,
        &[(
            ", Norn.refuseIf(ctx.input.amount > ctx.balance.available, invalid)",
            "",
        )],
    );
    assert_unproved_pair(&source, &MONEY)
}

#[test]
fn removing_positive_amount_guard_denies_coupled_proof_for_both() -> Result<()> {
    let source = rewrite(
        FUNDING_SOURCE,
        &[(
            r#"Norn.refuseIf(ctx.input.amount <= E.dec("0.00"), invalid), "#,
            "",
        )],
    );
    assert_unproved_pair(&source, &MONEY)
}
