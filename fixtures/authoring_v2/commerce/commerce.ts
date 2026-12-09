import { E, Norn, T } from "@norn/authoring/v2"

export const commerce = Norn.domain({
  namespace: "commerce",
  version: "1.0.0",
  scope: ["tenant"],
  access: "commerce.trading",
})

export const Wallet = Norn.object(commerce, {
  name: "Wallet",
  implements: ["finance.CashContainer"],
  properties: {
    code: T.text({ maxBytes: 32 }),
    balance: T.decimal({ scale: 2, lo: "0", hi: "100000000.00" }),
  },
  unique: [["code"]],
  invariants: {
    balance_non_negative: (wallet) => E.ge(wallet.balance, E.dec("0.00")),
  },
})

export const Product = Norn.object(commerce, {
  name: "Product",
  implements: ["commerce.Sellable"],
  properties: {
    sku: T.text({ maxBytes: 32 }),
    kind: T.enum(["good", "service", "subscription"]),
    unit_price: T.decimal({ scale: 2, lo: "0", hi: "1000.00" }),
    cost: T.protected("commerce.margin", T.decimal({ scale: 2, lo: "0", hi: "1000.00" })),
  },
  unique: [["sku"]],
  invariants: {
    priced: (product) => E.ge(product.unit_price, E.dec("0.00")),
  },
})

export const Subscription = Norn.object(commerce, {
  name: "Subscription",
  extends: Product,
  implements: ["commerce.Recurring"],
  properties: {
    kind: T.enum(["subscription"]),
    term_months: T.int({ lo: 1, hi: 36 }),
  },
})

export const Order = Norn.object(commerce, {
  name: "Order",
  implements: ["commerce.SalesOrder"],
  consumption: "affine",
  properties: {
    lines: T.list(T.record({ qty: T.int({ lo: 1, hi: 1000 }), unit_price: T.decimal({ scale: 2, lo: "0", hi: "1000.00" }) }), { maxLen: 50 }),
    total: T.decimal({ scale: 2, lo: "0", hi: "100000000.00" }),
    requested_by: T.text({ maxBytes: 256 }),
    placed_on: T.date(),
    receipt_digest: T.text({ maxBytes: 128 }),
  },
  links: { buyer: T.link(Wallet, "one"), seller: T.link(Wallet, "one") },
  lifecycle: { states: ["draft", "submitted", "approved", "settled"], initial: "draft" },
})

export const Reservation = Norn.object(commerce, {
  name: "Reservation",
  implements: ["commerce.Booking"],
  properties: {
    room: T.text({ maxBytes: 32 }),
    starts_on: T.date(),
    ends_on: T.date(),
    booked_by: T.text({ maxBytes: 256 }),
    booked_at: T.instant(),
  },
})

export const roomWindows = Norn.noOverlap(commerce, { id: "room_windows", on: Reservation, partitionBy: ["room"], start: "starts_on", end: "ends_on" })

export const walletCash = Norn.ledger(commerce, { id: "wallet_cash", on: Wallet, quantity: "balance", unit: "minor_unit" })

export const NotDraft = Norn.refusal(commerce, { code: "not_draft", status: "conflict" })
export const NotApproved = Norn.refusal(commerce, { code: "not_approved", status: "conflict" })
export const SelfApproval = Norn.refusal(commerce, { code: "self_approval", status: "permission" })
export const InsufficientFunds = Norn.refusal(commerce, { code: "insufficient_funds" })
export const BadWindow = Norn.refusal(commerce, { code: "bad_window" })

export const submitOrder = Norn.action(commerce, {
  id: "submit_order",
  consumes: { order: Order },
  refusal: [NotDraft],
  commands: [{ connector: "erp", operation: "create", doctype: "SalesOrder", fields: { order: "ids.order" } }],
  decide: (ctx) => ({
    refuse: [Norn.refuseIf(ctx.order.status !== "draft", NotDraft)],
    write: {
      order: {
        total: E.fold(ctx.order.lines, E.dec("0.00"), (sum, line) => sum + line.qty * line.unit_price),
        requested_by: ctx.actor.id,
        placed_on: ctx.today,
        status: "submitted",
      },
    },
  }),
})

export const settleOrder = Norn.action(commerce, {
  id: "settle_order",
  consumes: { order: Order },
  pins: { buyer: Wallet, seller: Wallet },
  refusal: [NotApproved, InsufficientFunds],
  acceptReceipt: { referenceField: "payment_ref", manifestDigest: "sha256:commerce-payment-v1", digestProperty: "receipt_digest" },
  decide: (ctx) => ({
    refuse: [
      Norn.refuseIf(ctx.order.status !== "approved", NotApproved),
      Norn.refuseIf(ctx.buyer.balance < ctx.order.total, InsufficientFunds),
    ],
    write: { order: { status: "settled" } },
    transfers: [{ ledger: walletCash, from: "buyer", to: "seller", amount: ctx.order.total }],
  }),
})

export const approveOrder = Norn.action(commerce, {
  id: "approve_order",
  pins: { order: Order },
  refusal: [NotDraft, SelfApproval],
  timers: [{ id: "auto_settle", after: "PT24H", action: settleOrder }],
  decide: (ctx) => ({
    refuse: [
      Norn.refuseIf(ctx.order.status !== "submitted", NotDraft),
      Norn.refuseIf(ctx.actor.id === ctx.order.requested_by, SelfApproval),
    ],
    write: { order: { status: "approved" } },
  }),
})

export const swapParties = Norn.action(commerce, {
  id: "swap_parties",
  pins: { order: Order, buyer: Wallet, seller: Wallet },
  refusal: [NotDraft],
  decide: (ctx) => ({
    refuse: [Norn.refuseIf(ctx.order.status !== "draft", NotDraft)],
    write: { order: { buyer: ctx.seller, seller: ctx.buyer } },
  }),
})

export const reassignSeller = Norn.action(commerce, {
  id: "reassign_seller",
  pins: { order: Order },
  input: { seller_id: T.text({ maxBytes: 256 }) },
  refusal: [NotDraft],
  decide: (ctx) => ({
    refuse: [Norn.refuseIf(ctx.order.status !== "draft", NotDraft)],
    write: { order: { seller: ctx.input.seller_id } },
  }),
})

export const repriceSubscription = Norn.action(commerce, {
  id: "reprice_subscription",
  pins: { plan: Subscription },
  input: { unit_price: Product.properties.unit_price },
  decide: (ctx) => ({ write: { plan: { unit_price: ctx.input.unit_price } } }),
})

export const bookRoom = Norn.action(commerce, {
  id: "book_room",
  produces: { reservation: Reservation },
  input: { room: Reservation.properties.room, starts_on: Reservation.properties.starts_on, ends_on: Reservation.properties.ends_on },
  refusal: [BadWindow],
  decide: (ctx) => ({
    refuse: [Norn.refuseIf(E.or(E.le(ctx.input.ends_on, ctx.input.starts_on), E.lt(ctx.input.starts_on, ctx.today)), BadWindow)],
    write: {
      reservation: { room: ctx.input.room, starts_on: ctx.input.starts_on, ends_on: ctx.input.ends_on, booked_by: ctx.actor.id, booked_at: ctx.now },
    },
  }),
})

export const trading = Norn.access(commerce, {
  id: "trading",
  roles: ["clerk"],
  grants: { approver: [approveOrder], finance: [settleOrder] },
  reveal: { finance: ["commerce.margin"] },
  abac: {
    makerChecker: [{ action: approveOrder, requesterField: "requested_by" }],
    rules: [{ roles: ["finance"], actions: [settleOrder], resource: { status: "approved" } }],
  },
})
