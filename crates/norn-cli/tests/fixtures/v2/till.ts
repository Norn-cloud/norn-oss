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
    receipt_digest: T.text({ maxBytes: 128 }),
  },
  lifecycle: { states: ["open", "settled", "confirmed"], initial: "open" },
})

export const cash = Norn.ledger(till, { id: "cash", on: Wallet, quantity: "balance", unit: "minor_unit" })

export const expire = Norn.action(till, {
  id: "expire",
  pins: { order: Order },
  decide: (_ctx) => ({ refuse: [], write: { order: { confirmed: false } } }),
})

export const NotOpen = Norn.refusal(till, { code: "not_open", status: "precondition" })

export const settle = Norn.action(till, {
  id: "settle",
  consumes: { order: Order },
  pins: { buyer: Wallet, seller: Wallet },
  refusal: [NotOpen],
  timers: [{ id: "auto_expire", after: "PT1H", action: expire }],
  decide: (ctx) => ({
    refuse: [Norn.refuseIf(ctx.order.status !== "open", NotOpen)],
    write: { order: { status: "settled" } },
    transfers: [{ ledger: cash, from: "buyer", to: "seller", amount: ctx.order.total }],
  }),
})

export const confirm = Norn.action(till, {
  id: "confirm",
  pins: { order: Order },
  acceptReceipt: {
    referenceField: "payment_ref",
    manifestDigest: "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
    digestProperty: "receipt_digest",
  },
  commands: [{ connector: "erp", operation: "create", doctype: "Payment", fields: { order: "ids.order" } }],
  decide: (_ctx) => ({ refuse: [], write: { order: { confirmed: true, status: "confirmed" } } }),
})

export const desk = Norn.access(till, { id: "desk", roles: ["clerk"] })
