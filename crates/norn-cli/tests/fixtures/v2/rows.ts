import { Norn, T } from "@norn/authoring/v2"

export const rows = Norn.domain({
  namespace: "rows",
  version: "1.0.0",
  scope: ["org", "environment"],
  access: "rows.desk",
})

export const InvoiceLine = Norn.object(rows, {
  name: "InvoiceLine",
  implements: ["billing.Line"],
  properties: {
    row_id: T.text({ maxBytes: 64 }),
    position: T.int({ lo: 1, hi: 3 }),
    sku: T.text({ maxBytes: 16 }),
    qty: T.int({ lo: 1, hi: 99 }),
  },
})

export const Invoice = Norn.object(rows, {
  name: "Invoice",
  implements: ["finance.Receivable"],
  properties: {
    note: T.text({ maxBytes: 32 }),
    payer: T.text({ maxBytes: 32 }),
    receipt_digest: T.text({ maxBytes: 128 }),
  },
  ownedRows: { lines: { of: InvoiceLine, max: 3 } },
})

export const fill = Norn.action(rows, {
  id: "fill",
  pins: { invoice: Invoice },
  ownedRows: { invoice: { lines: "lines" } },
  decide: (_ctx) => ({ refuse: [], write: { invoice: { note: "filled" } } }),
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

export const desk = Norn.access(rows, { id: "desk", roles: ["clerk"] })
