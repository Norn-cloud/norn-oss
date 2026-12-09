import { Norn, T } from "@norn/authoring/v2"
import { billing } from "./billing"

export const InvoiceLine = Norn.object(billing, {
  name: "InvoiceLine",
  implements: ["billing.Line"],
  properties: {
    row_id: T.text({ maxBytes: 64 }),
    position: T.int({ lo: 1, hi: 100 }),
    amount: T.int({ lo: 0, hi: 1000000 }),
  },
})

export const Invoice = Norn.object(billing, {
  name: "Invoice",
  implements: ["finance.Receivable"],
  properties: {
    note: T.text({ maxBytes: 64 }),
    discount: T.option(T.int({ lo: 0, hi: 100 })),
    total: T.int({ lo: 0, hi: 1000000 }),
  },
  namingSeries: { prefix: "INV-", reset: "yearly" },
  ownedRows: { lines: { of: InvoiceLine, max: 50 } },
})

export const Account = Norn.object(billing, {
  name: "Account",
  implements: ["finance.CashContainer"],
  properties: { balance: T.int({ lo: 0, hi: 1000000 }) },
})
