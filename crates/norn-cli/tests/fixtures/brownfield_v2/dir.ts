// Drafted by norn source introspect --v2 from sampled rows. Review every proposal.

import { Agg, E, Norn, T } from "@norn/authoring/v2"

export const domain = Norn.domain({ namespace: "shop", version: "1.0.0", scope: ["org", "environment"], access: "shop.operator" })

export const Customer = Norn.object(domain, {
  name: "Customer",
  implements: ["source.Synced"],
  properties: {
    id: T.text({ maxBytes: 256 }),
    name: T.text({ maxBytes: 256 }),
    email: T.protected("shop.pii", T.text({ maxBytes: 256 })),
    phone: T.protected("shop.pii", T.text({ maxBytes: 256 })),
    salary: T.protected("shop.commercial", T.decimal({ scale: 2, lo: "-999999999999999.99", hi: "999999999999999.99" })),
    created_at: T.instant(),
    updated_at: T.instant(),
    postal_code: T.text({ maxBytes: 256 }),
  },
  lifecycle: { states: ["active", "inactive"], initial: "active" },
  unique: [["id"]],
})

export const OrderLine = Norn.object(domain, {
  name: "OrderLine",
  implements: ["source.Synced"],
  properties: {
    discount: T.decimal({ scale: 2, lo: "-999999999999999.99", hi: "999999999999999.99" }),
    gross: T.decimal({ scale: 2, lo: "-999999999999999.99", hi: "999999999999999.99" }),
    id: T.text({ maxBytes: 256 }),
    net: T.decimal({ scale: 2, lo: "-999999999999999.99", hi: "999999999999999.99" }),
    qty: T.int({ lo: -9007199254740991, hi: 9007199254740991 }),
    sku: T.enum(["SKU-0", "SKU-1", "SKU-2"]),
  },
  links: { order: T.link("shop.Order", "one") },
  unique: [["id"]],
})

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
    reason: T.enum(["law_violation", "orphan_reference"]),
    rule: T.text({ maxBytes: 1024 }),
  },
})

export const quarantineRowSummary = Norn.view(domain, { id: "quarantine_row_summary", from: QuarantineRow, groupBy: ["reason"], select: { reason: (row) => row.reason, rows: Agg.count() }, orderBy: [{ column: "reason" }], limit: { default: 50, max: 500 } })

// review link Order.customer_id -> Customer.id (medium): 19 of 20 values match; orphan rows: 1

export const customerSalaryNonNegative = Norn.law(domain, { id: "customer_salary_non_negative", on: Customer, invariant: (row) => row.salary >= E.dec("0") })

export const customerCreatedAtNotAfterUpdatedAt = Norn.law(domain, { id: "customer_created_at_not_after_updated_at", on: Customer, invariant: (row) => row.created_at <= row.updated_at })

export const orderLineDiscountNonNegative = Norn.law(domain, { id: "order_line_discount_non_negative", on: OrderLine, invariant: (row) => row.discount >= E.dec("0") })

export const orderLineGrossNonNegative = Norn.law(domain, { id: "order_line_gross_non_negative", on: OrderLine, invariant: (row) => row.gross >= E.dec("0") })

export const orderLineNetNonNegative = Norn.law(domain, { id: "order_line_net_non_negative", on: OrderLine, invariant: (row) => row.net >= E.dec("0") })

export const orderLineQtyNonNegative = Norn.law(domain, { id: "order_line_qty_non_negative", on: OrderLine, invariant: (row) => row.qty >= E.int(0) })

export const orderLineNetBalances = Norn.law(domain, { id: "order_line_net_balances", on: OrderLine, invariant: (row) => row.net === row.gross - row.discount })

export const orderSubtotalNonNegative = Norn.law(domain, { id: "order_subtotal_non_negative", on: Order, invariant: (row) => row.subtotal >= E.dec("0") })

export const orderTaxNonNegative = Norn.law(domain, { id: "order_tax_non_negative", on: Order, invariant: (row) => row.tax >= E.dec("0") })

export const orderTotalNonNegative = Norn.law(domain, { id: "order_total_non_negative", on: Order, invariant: (row) => row.total >= E.dec("0") })

// review order_total_balances: total == subtotal + tax holds on 19 of 20 sampled rows; quarantined rows: 1

export const orderIssuedOnNotAfterDueOn = Norn.law(domain, { id: "order_issued_on_not_after_due_on", on: Order, invariant: (row) => row.issued_on <= row.due_on })

export const customerSetInactive = Norn.action(domain, { id: "customer_set_inactive", pins: { row: Customer }, decide: (_ctx) => ({ refuse: [], write: { row: { status: "inactive" } } }) })

export const customerSummary = Norn.view(domain, { id: "customer_summary", from: Customer, groupBy: ["status"], select: { status: (row) => row.status, rows: Agg.count() }, orderBy: [{ column: "status" }], limit: { default: 50, max: 500 } })

export const orderLineSummary = Norn.view(domain, { id: "order_line_summary", from: OrderLine, select: { rows: Agg.count(), sum_discount: Agg.sum("discount") }, limit: { default: 50, max: 500 } })

export const orderSetPaid = Norn.action(domain, { id: "order_set_paid", pins: { row: Order }, decide: (_ctx) => ({ refuse: [], write: { row: { status: "paid" } } }) })

export const orderSetVoid = Norn.action(domain, { id: "order_set_void", pins: { row: Order }, decide: (_ctx) => ({ refuse: [], write: { row: { status: "void" } } }) })

export const orderSummary = Norn.view(domain, { id: "order_summary", from: Order, groupBy: ["status"], select: { status: (row) => row.status, rows: Agg.count(), sum_subtotal: Agg.sum("subtotal") }, orderBy: [{ column: "status" }], limit: { default: 50, max: 500 } })

export const operatorAccess = Norn.access(domain, { id: "operator", roles: ["operator", "auditor"], reveal: { auditor: ["shop.commercial", "shop.pii"] } })
