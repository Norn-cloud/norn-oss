import { E, Norn, T, type Decimal, type Expr, type LifecycleEndings, type LifecycleOutcome, type ObjectDef } from "../src/v2/index.ts"

type Require<T extends true> = T
const pay = Norn.domain({ namespace: "pay", version: "1.0.0", scope: ["org"], access: "pay.ops" })
const Payout = Norn.object(pay, { name: "Payout", implements: ["finance.Payment"], properties: { ref: T.text({ maxBytes: 32 }) }, lifecycle: { states: ["pending", "settled", "rejected"], initial: "pending", endings: { settled: "completed", rejected: "cancelled" } } })
const WirePayout = Norn.object(pay, { name: "WirePayout", extends: Payout, properties: { iban: T.text({ maxBytes: 34 }) } })
type PayoutStates = NonNullable<(typeof WirePayout)["lifecycle"]>["states"][number]
const Line = Norn.object(pay, {
  name: "Line",
  properties: {
    key: T.text({ maxBytes: 32 }), sequence: T.int({ lo: 1, hi: 5 }), currency: T.enum(["EGP"]), posted: T.bool(),
    amount: T.decimal({ scale: 2, lo: "0.00", hi: "20.00", currencySource: { property: "currency" }, additivity: { kind: "additive" } }),
  },
  links: { document: T.link("pay.Invoice", "one") },
})
const Invoice = Norn.object(pay, {
  name: "Invoice", properties: { total: Line.properties.amount, currency: Line.properties.currency },
  ownedRows: { lines: { of: Line, rowId: "key", order: "sequence", max: 5 } },
})
declare module "../src/v2/index.ts" {
  interface ObjectBindings {
    readonly "pay.Invoice": typeof Invoice
  }
}
const mismatch = Norn.refusal(pay, { code: "mismatch", status: "precondition" })
const fill = Norn.action(pay, {
  id: "fill", pins: { invoice: "pay.Invoice" }, ownedRows: { invoice: { lines: "entries" } }, refusal: [mismatch],
  decide: ctx => ({
    refuse: [Norn.refuseIf(ctx.invoice.currency !== "EGP" || ctx.invoice.total < E.dec("0.01"), mismatch)],
    write: { invoice: { total: E.fold(ctx.input.entries, E.dec("0.00"), (sum, line) => sum + (line.posted ? line.amount : E.dec("0.00"))) } },
  }),
})
type Entry = Parameters<typeof fill.decide>[0]["input"]["entries"] extends Expr<readonly (infer Row)[]> ? Row : never

export type AuthoringContract = [
  Require<keyof Entry extends "amount" | "currency" | "posted" ? true : false>,
  Require<Entry extends { amount: Decimal; currency: "EGP"; posted: boolean } ? true : false>,
  Require<ReturnType<typeof E.dec> extends Expr<Decimal> & number ? true : false>,
  Require<ReturnType<typeof E.dec> extends Expr<number> ? false : true>,
  Require<typeof Payout extends ObjectDef ? true : false>,
  Require<PayoutStates extends "pending" | "settled" | "rejected" ? ("pending" | "settled" | "rejected" extends PayoutStates ? true : false) : false>,
  Require<keyof LifecycleEndings<"a" | "b"> extends "a" | "b" ? true : false>,
  Require<"done" extends LifecycleOutcome ? false : true>,
]
