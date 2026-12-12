import { E, Norn, P, T, marking } from "@norn/authoring/v2"

export const treasury = Norn.domain({
  namespace: "treasury",
  version: "2.0.0",
  scope: ["org", "environment"],
  access: "treasury.cash_office",
})

export const CashDrawer = Norn.object(treasury, {
  name: "CashDrawer",
  implements: ["finance.CashContainer"],
  properties: {
    expected_balance: marking("treasury.blind_count", T.decimal({ scale: 2, lo: "0", hi: "1000000.00" })),
    currency: T.enum(["EGP", "USD"]),
  },
  invariants: {
    balance_non_negative: (drawer) => E.ge(drawer.expected_balance, E.dec("0")),
  },
})

export const CashShift = Norn.object(treasury, {
  name: "CashShift",
  implements: ["finance.Session"],
  consumption: "affine",
  properties: { opened_on: T.date() },
  links: { drawer: T.link(CashDrawer, "one") },
  lifecycle: { states: ["open", "counting", "closed"], initial: "open" },
})

export const CashCount = Norn.object(treasury, {
  name: "CashCount",
  implements: ["finance.Reconciliation"],
  properties: {
    counted: T.decimal({ scale: 2, lo: "0", hi: "1000000.00" }),
    variance: marking("treasury.blind_count", T.decimal({ scale: 2, lo: "-1000000.00", hi: "1000000.00" })),
    band: T.enum(["exact", "minor", "major"]),
  },
  links: { shift: T.link(CashShift, "one") },
  invariants: {
    counted_non_negative: (count) => E.ge(count.counted, E.dec("0")),
  },
})

export const ShiftNotCounting = Norn.refusal(treasury, { code: "shift_not_counting", status: "conflict" })

export const VarianceOutOfBand = Norn.refusal(treasury, {
  code: "variance_out_of_band",
  payload: { band: CashCount.properties.band },
})

export const reconcileCount = Norn.action(treasury, {
  id: "reconcile_count",
  consumes: { shift: CashShift },
  pins: { drawer: CashDrawer },
  produces: { count: CashCount },
  input: { counted: CashCount.properties.counted },
  refusal: [ShiftNotCounting, VarianceOutOfBand],
  decide: (ctx) => {
    const variance = E.sub(ctx.input.counted, ctx.drawer.expected_balance)
    const band = Norn.match(
      [E.abs(variance)],
      [
        { when: [P.range("0.00", "0.00")], value: "exact" },
        { when: [P.range("0.01", "50.00")], value: "minor" },
        { when: [P.range("50.01", "100.00")], value: "major" },
      ],
      { hitPolicy: "first" },
    )
    const released = Norn.declassify(band, "treasury.blind_count", "variance_review")
    return {
      refuse: [
        Norn.refuseIf(E.ne(ctx.shift.status, "counting"), ShiftNotCounting),
        Norn.refuseIf(E.eq(released, "major"), VarianceOutOfBand, { band: released }),
      ],
      write: {
        count: { counted: ctx.input.counted, variance, band: released },
        shift: { status: "closed" },
      },
    }
  },
})

export const cashConservation = Norn.law(treasury, {
  id: "cash_conservation",
  on: CashCount,
  invariant: (count) => E.eq(E.add(count.shift.drawer.expected_balance, count.variance), count.counted),
})

export const ShiftNotOpen = Norn.refusal(treasury, { code: "shift_not_open", status: "conflict" })

export const beginCount = Norn.action(treasury, {
  id: "begin_count",
  pins: { shift: CashShift },
  refusal: [ShiftNotOpen],
  decide: (ctx) => ({
    refuse: [Norn.refuseIf(ctx.shift.status !== "open", ShiftNotOpen)],
    write: { shift: { status: "counting" } },
  }),
})

export const cashOffice = Norn.access(treasury, {
  id: "cash_office",
  roles: ["cashier"],
  reveal: { supervisor: ["treasury.blind_count"] },
})

export const minorVarianceLimit = Norn.setting(treasury, {
  key: "minor_variance_limit",
  type: T.decimal({ scale: 2, lo: "0", hi: "1000.00" }),
  value: "50.00",
  effectiveFrom: "2026-12-01",
})

export const drawerCash = Norn.ledger(treasury, { id: "drawer_cash", on: CashDrawer, quantity: "expected_balance", unit: "minor_unit" })
