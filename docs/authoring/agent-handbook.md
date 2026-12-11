# Checked TypeScript recipes

See the [authoring declarations](../../tools/norn-ts/profile/norn-authoring.d.ts) for the supported API.

## Typed actions and access

```ts check
import { Norn } from "@norn/authoring"
import { Schema } from "effect"

export const Vendor = Norn.type({
  name: "ap.Vendor",
  title: "Vendor",
  version: "1.0.0",
  properties: Schema.Struct({
    vendor_id: Schema.String,
    name: Schema.String,
  }),
  identity: [{ name: "primary", properties: ["vendor_id"] }],
})

export const Bill = Norn.type({
  name: "ap.Bill",
  title: "Vendor bill",
  version: "1.0.0",
  properties: Schema.Struct({
    bill_id: Schema.String,
    vendor_id: Schema.String,
    currency: Schema.Literals(["USD", "EUR"]),
    subtotal: Norn.decimal(2, { currency: "currency" }),
    tax: Norn.decimal(2, { currency: "currency" }),
    total: Norn.decimal(2, { currency: "currency" }),
    submitted_by: Schema.String,
    status: Schema.Literals(["submitted", "approved", "rejected"]),
  }),
  identity: [{ name: "primary", properties: ["bill_id"] }],
  links: [{ id: "vendor", target: Vendor, cardinality: { to: "one", from: "many" } }],
  protected: ["submitted_by"],
  defaults: { status: "submitted" },
  lifecycles: [{
    property: "status",
    initial: ["submitted"],
    terminal: ["approved", "rejected"],
    transitions: [
      { id: "approve", from: ["submitted"], to: "approved" },
      { id: "reject", from: ["submitted"], to: "rejected" },
    ],
  }],
})

export const TotalMatchesSum = Norn.law("bill_total_matches_subtotal_plus_tax", {
  on: Bill,
  must: (self) => self.total === self.subtotal + self.tax,
  because: "A bill total must equal its subtotal plus tax.",
})

const SubmitBillInput = Schema.Struct({
  bill_id: Schema.String,
  vendor_id: Schema.String,
  currency: Schema.Literals(["USD", "EUR"]),
  subtotal: Norn.decimal(2, { currency: "currency" }),
  tax: Norn.decimal(2, { currency: "currency" }),
  total: Norn.decimal(2, { currency: "currency" }),
  submitted_by: Schema.String,
})

const BillRef = Schema.Struct({ bill_id: Schema.String })

export const SubmitBill = Norn.action({
  id: "ap.bill.submit",
  title: "Submit a vendor bill",
  version: "1.0.0",
  scopeRequired: ["orgId", "environmentId"],
  idempotent: true,
  ledgered: true,
  input: SubmitBillInput,
  output: BillRef,
  fromCaller: ["submitted_by"],
  slice: [{ name: "vendor", type: Vendor, key: { property: { from: "input", property: "vendor_id" } } }],
  createLinks: [{ link: "vendor", targetType: Vendor, targetIdField: "vendor_id" }],
  writes: [{ type: Bill, change: "created" }],
  effect: {
    kind: "upsert_input_object",
    type: Bill,
    objectIdField: "bill_id",
    writeMode: { kind: "create_only" },
  },
})

export const ApproveBill = Norn.action({
  id: "ap.bill.approve",
  title: "Approve a vendor bill",
  version: "1.0.0",
  scopeRequired: ["orgId", "environmentId"],
  idempotent: true,
  ledgered: true,
  input: BillRef,
  output: BillRef,
  writes: [{ type: Bill, change: "modified" }],
  effect: {
    kind: "fire_transition",
    type: Bill,
    objectIdField: "bill_id",
    lifecycle: "status",
    transition: "approve",
  },
  independentOf: ["submitted_by"],
})

export const BillAccess = Norn.access({
  id: "ap.bill.access",
  title: "Bill access policy",
  version: "1.0.0",
  rules: [
    {
      ruleId: "finance_manage_bills",
      actions: [SubmitBill, ApproveBill, "norn.read"],
      resourceType: Bill,
      scope: { dimensions: ["org", "environment"] },
      allOf: [{ role: { anyOf: ["Finance"] } }],
    },
  ],
})
```

## Decision rules

```ts check
import { Norn } from "@norn/authoring"
import { Schema } from "effect"

export const TierRule = Norn.decision(
  {
    id: "pricing.tier.classify",
    title: "Classify order tier",
    version: "1.0.0",
    contract: "sub_decision",
    scopeRequired: ["orgId", "environmentId"],
    input: Schema.Struct({ amountMinor: Schema.Int, vip: Schema.Boolean }),
    output: Schema.Struct({ tier: Schema.Literals(["standard", "priority", "executive"]) }),
  },
  (input) => ({
    tier: input.vip || input.amountMinor >= 100_000
      ? "executive"
      : input.amountMinor >= 10_000
        ? "priority"
        : "standard",
  }),
)
```

## Flows

```ts flow
import { Data, Effect } from "effect"
import { Norn } from "@norn/authoring"

export class ChargeDeclined extends Data.TaggedError("ChargeDeclined")<{ readonly reason: string }> {}

export const loadOrder = Norn.fn<
  { readonly orderId: string },
  { readonly id: string; readonly totalMinor: number }
>({ id: "billing.load_order", version: "1.0.0" })

export const capturePayment = Norn.fn<
  { readonly orderId: string; readonly totalMinor: number },
  { readonly receiptId: string },
  ChargeDeclined
>({ id: "billing.capture_payment", version: "1.0.0" })

export default Norn.flow(
  { id: "billing.capture_flow", version: "1.0.0" },
  Effect.gen(function* () {
    const order = yield* Norn.perform("load", loadOrder, { orderId: "ord-1" })
    const payment = yield* Norn.perform("capture", capturePayment, {
      orderId: order.id,
      totalMinor: order.totalMinor,
    })
    return { orderId: order.id, receiptId: payment.receiptId }
  }),
)
```

## Questions

```ts question
import { Norn } from "@norn/authoring"

export const WeeklySpend = Norn.question({
  name: "ap.weekly_spend",
  of: "ap.Bill",
  where: [{ property: "status", operator: "eq", value: "approved" }],
  measure: "ap.bill_total",
  by: [{ property: "submitted_at", grain: "week" }],
  asOf: {
    basis: "effective",
    from: "2026-01-05T00:00:00Z",
    to: "2026-12-28T00:00:00Z",
    freshness: { kind: "live", maxAgeMs: 5000 },
  },
  population: { kind: "authorized_objects" },
})
```
