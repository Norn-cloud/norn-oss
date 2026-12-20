import { Agg, E, Norn, T } from "@norn/authoring/v2"

export const purchasing = Norn.domain({
  namespace: "purchasing",
  version: "2.0.0",
  scope: ["org", "environment"],
  access: "purchasing.review",
})

export const review = Norn.access(purchasing, { id: "review", roles: ["buyer"] })

export const Order = Norn.object(purchasing, {
  name: "Order",
  implements: ["source.Synced"],
  unique: [["id"]],
  properties: {
    id: T.text({ maxBytes: 64 }),
    customer: T.text({ maxBytes: 120 }),
    placed: T.date(),
    currency: T.enum(["USD"]),
    reported: T.int({ lo: 0, hi: 100000000 }),
    reference: T.text({ maxBytes: 120 }),
    amount: T.int({ lo: 1, hi: 100000000 }),
    received: T.int({ lo: 0, hi: 100000000 }),
    flagged: T.bool(),
  },
  invariants: { receipt_within_order: order => E.le(order.received, order.amount) },
})

export const recordOrder = Norn.action(purchasing, {
  id: "record_order",
  produces: { order: Order },
  input: { id: Order.properties.id, customer: Order.properties.customer, placed: Order.properties.placed,
    reported: Order.properties.reported, reference: Order.properties.reference,
    amount: Order.properties.amount, received: Order.properties.received },
  decide: ctx => ({ write: { order: { id: ctx.input.id, customer: ctx.input.customer, placed: ctx.input.placed,
    currency: "USD", reported: ctx.input.reported, reference: ctx.input.reference,
    amount: ctx.input.amount, received: ctx.input.received, flagged: false } } }),
})

export const setFlag = Norn.action(purchasing, {
  id: "set_flag",
  pins: { order: Order },
  input: { flagged: Order.properties.flagged },
  decide: ctx => ({ write: { order: { flagged: ctx.input.flagged } } }),
})

export const balances = Norn.view(purchasing, {
  id: "balances",
  from: Order,
  select: { total: Agg.sum("amount"), received: Agg.sum("received"), orders: Agg.count() },
})

export const outstanding = Norn.view(purchasing, {
  id: "outstanding",
  from: Order,
  where: order => E.lt(order.received, order.amount),
  select: { unpaid: Agg.count() },
})
