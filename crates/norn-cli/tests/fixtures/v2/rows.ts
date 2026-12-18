import { Norn, T } from "@norn/authoring/v2"

export const rows = Norn.domain({
  namespace: "rows",
  version: "1.0.0",
  scope: ["org", "environment"],
  access: "rows.desk",
})

export const InvoiceLine = Norn.object(rows, {
  name: "InvoiceLine",
  links: { document: T.link("rows.Invoice", "one") },
  implements: ["billing.Line"],
  properties: {
    row_id: T.text({ maxBytes: 64 }),
    position: T.int({ lo: 1, hi: 3 }),
    sku: T.text({ maxBytes: 16 }),
    qty: T.int({ lo: 1, hi: 99 }),
  },
})

export const Slot = Norn.object(rows, {
  name: "Slot",
  implements: ["calendar.Slot"],
  properties: {
    row_id: T.text({ maxBytes: 64 }),
    position: T.int({ lo: 1, hi: 2 }),
    starts: T.date(),
    ends: T.date(),
  },
})

export const slotOverlap = Norn.noOverlap(rows, { id: "slot_overlap", on: Slot, start: "starts", end: "ends" })

export const lineCap = Norn.law(rows, { id: "line_cap", on: InvoiceLine, invariant: (line) => line.qty <= 50 })

export const Invoice = Norn.object(rows, {
  name: "Invoice",
  implements: ["finance.Receivable"],
  properties: {
    note: T.text({ maxBytes: 32 }),
    payer: T.text({ maxBytes: 32 }),
    receipt_digest: T.text({ maxBytes: 128 }),
  },
  ownedRows: { lines: { of: InvoiceLine, max: 3 }, slots: { of: Slot, max: 2, cascade: false } },
})

export const fill = Norn.action(rows, {
  id: "fill",
  pins: { invoice: Invoice },
  ownedRows: { invoice: { lines: "lines" } },
  decide: (_ctx) => ({ refuse: [], write: { invoice: { note: "filled" } } }),
})

export const book = Norn.action(rows, {
  id: "book",
  pins: { invoice: Invoice },
  ownedRows: { invoice: { slots: "slots" } },
  decide: (_ctx) => ({ refuse: [], write: { invoice: { note: "booked" } } }),
})

export const confirm = Norn.action(rows, {
  id: "confirm",
  pins: { invoice: Invoice },
  acceptReceipt: {
    referenceField: "payment_ref",
    manifestDigest: "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
    digestProperty: "receipt_digest",
    resultBindings: { payer: "payer" },
  },
  decide: (_ctx) => ({ refuse: [], write: { invoice: { note: "confirmed" } } }),
})

export const create = Norn.action(rows, {
  id: "create", produces: { invoice: Invoice },
  decide: (_ctx) => ({ write: { invoice: { note: "", payer: "", receipt_digest: "" } } }),
})

export const inspect = Norn.action(rows, {
  id: "inspect", pins: { line: InvoiceLine, invoice: Invoice },
  decide: (ctx) => ({ write: { invoice: { note: ctx.line.sku, payer: ctx.invoice.note } } }),
})

export const desk = Norn.access(rows, { id: "desk", roles: ["clerk"] })
