// Drafted by norn source introspect --v2 from sampled rows. Review every proposal.

import { Agg, E, Norn, T } from "@norn/authoring/v2"

export const domain = Norn.domain({ namespace: "shop", version: "1.0.0", scope: ["org", "environment"], access: "shop.operator" })

export const Order = Norn.object(domain, {
  name: "Order",
  implements: ["source.Synced"],
  properties: {
    currency: T.currency(),
    customer_id: T.text({ maxBytes: 256 }),
    due_on: T.date(),
    id: T.text({ maxBytes: 256 }),
    issued_on: T.date(),
    subtotal: T.decimal({ scale: 2, lo: "-999999999999999.99", hi: "999999999999999.99" }),
    tax: T.decimal({ scale: 2, lo: "-999999999999999.99", hi: "999999999999999.99" }),
    total: T.decimal({ scale: 2, lo: "-999999999999999.99", hi: "999999999999999.99" }),
  },
  lifecycle: { states: ["draft", "paid", "void"], initial: "draft" },
  unique: [["id"]],
})

export const QuarantineRow = Norn.object(domain, {
  name: "QuarantineRow",
  implements: ["source.Synced"],
  properties: {
    id: T.text({ maxBytes: 256 }),
    dataset: T.text({ maxBytes: 256 }),
    row_id: T.text({ maxBytes: 256 }),
    reason: T.enum(["law_violation"]),
    rule: T.text({ maxBytes: 1024 }),
  },
})

export const quarantineRowSummary = Norn.view(domain, { id: "quarantine_row_summary", from: QuarantineRow, groupBy: ["reason"], select: { reason: (row) => row.reason, rows: Agg.count() }, orderBy: [{ column: "reason" }], limit: { default: 50, max: 500 } })

export const orderSubtotalNonNegative = Norn.law(domain, { id: "order_subtotal_non_negative", on: Order, invariant: (row) => row.subtotal >= E.dec("0") })

export const orderTaxNonNegative = Norn.law(domain, { id: "order_tax_non_negative", on: Order, invariant: (row) => row.tax >= E.dec("0") })

export const orderTotalNonNegative = Norn.law(domain, { id: "order_total_non_negative", on: Order, invariant: (row) => row.total >= E.dec("0") })

// review order_total_balances: total == subtotal + tax holds on 19 of 20 sampled rows; quarantined rows: 1

export const orderIssuedOnNotAfterDueOn = Norn.law(domain, { id: "order_issued_on_not_after_due_on", on: Order, invariant: (row) => row.issued_on <= row.due_on })

export const orderSetPaid = Norn.action(domain, { id: "order_set_paid", pins: { row: Order }, decide: (_ctx) => ({ refuse: [], write: { row: { status: "paid" } } }) })

export const orderSetVoid = Norn.action(domain, { id: "order_set_void", pins: { row: Order }, decide: (_ctx) => ({ refuse: [], write: { row: { status: "void" } } }) })

export const orderSummary = Norn.view(domain, { id: "order_summary", from: Order, groupBy: ["status"], select: { status: (row) => row.status, rows: Agg.count(), sum_subtotal: Agg.sum("subtotal") }, orderBy: [{ column: "status" }], limit: { default: 50, max: 500 } })

export const operatorAccess = Norn.access(domain, { id: "operator", roles: ["operator"] })
