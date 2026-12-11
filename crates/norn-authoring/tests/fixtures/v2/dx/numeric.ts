import { E, Norn, T } from "@norn/authoring/v2"

export const bank = Norn.domain({ namespace: "bank", version: "1.0.0", scope: ["org", "environment"], access: "bank.teller" })

export const feeRate = Norn.setting(bank, {
  key: "fee_rate",
  type: T.decimal({ scale: 4, lo: "0", hi: "1.0000" }),
  value: "0.015",
  effectiveFrom: "2026-12-01",
})

export const floor = Norn.setting(bank, { key: "floor", type: T.int({ lo: 0, hi: 100 }), value: 10, effectiveFrom: "2026-12-01" })

export const Account = Norn.object(bank, {
  name: "Account",
  invariants: { nonnegative: { onUnknown: "refuse", invariant: (account) => account.balance >= 0 } },
  implements: ["finance.CashContainer"],
  properties: { balance: T.decimal({ scale: 2, lo: "0", hi: "1000000.00" }) },
})

export const chargeFee = Norn.action(bank, {
  id: "charge_fee",
  pins: { account: Account },
  decide: (ctx) => ({ write: { account: { balance: E.round(ctx.account.balance - ctx.account.balance * feeRate, 2, "half_even") } } }),
})

export const minimumBalance = Norn.law(bank, { id: "minimum_balance", on: Account, onUnknown: "require_approval", invariant: (account) => account.balance >= floor })

export const teller = Norn.access(bank, { id: "teller", roles: ["teller"] })
