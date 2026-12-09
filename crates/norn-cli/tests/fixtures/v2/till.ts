import { Norn, T } from "@norn/authoring/v2"

export const till = Norn.domain({
  namespace: "till",
  version: "1.0.0",
  scope: ["org", "environment"],
  access: "till.desk",
})

export const Wallet = Norn.object(till, {
  name: "Wallet",
  implements: ["finance.CashContainer"],
  properties: { balance: T.decimal({ scale: 2, lo: "0", hi: "1000000.00" }) },
})

export const Order = Norn.object(till, {
  name: "Order",
  implements: ["commerce.SalesOrder"],
  consumption: "affine",
  properties: {
    total: T.decimal({ scale: 2, lo: "0", hi: "1000000.00" }),
    confirmed: T.bool(),
    paid_by: T.text({ maxBytes: 64 }),
    receipt_digest: T.text({ maxBytes: 128 }),
  },
  lifecycle: { states: ["open", "settled", "closed"], initial: "open" },
})

export const cash = Norn.ledger(till, { id: "cash", on: Wallet, quantity: "balance", unit: "minor_unit" })

export const close = Norn.action(till, {
  id: "close",
  pins: { order: Order },
  decide: (_ctx) => ({ refuse: [], write: { order: { status: "closed" } } }),
})

export const settle = Norn.action(till, {
  id: "settle",
  consumes: { order: Order },
  pins: { buyer: Wallet, seller: Wallet },
  timers: [{ id: "auto_close", after: "PT1H", action: close }],
  decide: (ctx) => ({
    refuse: [],
    write: { order: { status: "settled" } },
    transfers: [{ ledger: cash, from: "buyer", to: "seller", amount: ctx.order.total }],
  }),
})

export const confirm = Norn.action(till, {
  id: "confirm",
  pins: { order: Order },
  input: { payment_ref: T.text({ maxBytes: 128 }) },
  acceptReceipt: {
    referenceField: "payment_ref",
    manifestDigest: "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
    digestProperty: "receipt_digest",
    resultBindings: { paid_by: "payer" },
  },
  commands: [{ connector: "erp", operation: "create", doctype: "Payment", fields: { order: "ids.order", ref: "input.payment_ref" } }],
  decide: (_ctx) => ({ refuse: [], write: { order: { confirmed: true } } }),
})

export const desk = Norn.access(till, { id: "desk", roles: ["clerk"] })
