import { Norn, T } from "@norn/authoring/v2"

export const shop = Norn.domain({ namespace: "shop", version: "1.0.0", scope: ["org", "environment"], access: "shop.clerk" })

export const Till = Norn.object(shop, {
  name: "Till",
  implements: ["finance.CashContainer"],
  properties: { state: T.enum(["open", "shut"]) },
})

export const Unanchored = Norn.object(shop, { name: "Unanchored", properties: { note: T.text({ maxBytes: 64 }) } })

export const BareAnchor = Norn.object(shop, { name: "BareAnchor", implements: ["CashContainer"], properties: { note: T.bool() } })

export const consumeTill = Norn.action(shop, {
  id: "consume_till",
  consumes: { till: Till },
  decide: (ctx) => ({ write: { till: { state: "shut" } } }),
})

export const restDecide = Norn.action(shop, {
  id: "rest_decide",
  pins: { till: Till },
  decide: (...ctx) => ({ write: { till: { state: "shut" } } }),
})

export const badWrite = Norn.action(shop, {
  id: "bad_write",
  pins: { till: Till },
  decide: (ctx) => ({ write: { till: { state: "gone" } } }),
})

export const Account = Norn.object(shop, {
  name: "Account",
  implements: ["finance.CashContainer"],
  properties: { balance: T.decimal({ scale: 2, lo: "0", hi: "1000.00" }), rate: T.decimal({ scale: 4, lo: "0", hi: "1.0000" }), visits: T.int({ lo: 0, hi: 1000 }) },
})

export const unroundedAccrual = Norn.action(shop, {
  id: "unrounded_accrual",
  pins: { account: Account },
  decide: (ctx) => ({ write: { account: { balance: ctx.account.balance * ctx.account.rate } } }),
})

export const decimalIntoInt = Norn.action(shop, {
  id: "decimal_into_int",
  pins: { account: Account },
  decide: (ctx) => ({ write: { account: { visits: ctx.account.balance } } }),
})

export const settingBelowUse = Norn.action(shop, {
  id: "setting_below_use",
  pins: { account: Account },
  decide: (ctx) => ({ write: { account: { rate: lateRate } } }),
})

export const lateRate = Norn.setting(shop, {
  key: "late_rate",
  type: T.decimal({ scale: 4, lo: "0", hi: "1.0000" }),
  value: "0.0100",
  effectiveFrom: "2026-12-01",
})

export const outOfRangeRate = Norn.setting(shop, {
  key: "out_of_range_rate",
  type: T.decimal({ scale: 4, lo: "0", hi: "1.0000" }),
  value: "1.0001",
  effectiveFrom: "2026-12-01",
})

export const clerk = Norn.access(shop, { id: "clerk", roles: ["clerk"] })
