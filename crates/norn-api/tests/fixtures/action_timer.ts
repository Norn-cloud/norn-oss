import { Norn, T } from "@norn/authoring/v2"

export const till = Norn.domain({
  namespace: "till",
  version: "1.0.0",
  scope: ["org", "environment"],
  access: "till.desk",
})

export const Order = Norn.object(till, {
  name: "Order",
  implements: ["commerce.SalesOrder"],
  properties: { confirmed: T.bool() },
  lifecycle: { states: ["open", "pending", "settled", "expired"], initial: "open" },
})

export const Confirmed = Norn.refusal(till, { code: "already_confirmed", status: "precondition" })

export const expire = Norn.action(till, {
  id: "expire",
  access: "till.clock",
  pins: { order: Order },
  refusal: [Confirmed],
  decide: ({ order }) => ({
    refuse: [Norn.refuseIf(order.confirmed, Confirmed)],
    write: { order: { status: "expired" } },
  }),
})

export const settle = Norn.action(till, {
  id: "settle",
  pins: { order: Order, other: Order },
  timers: [{ id: "auto_expire", after: "PT1H", action: expire }],
  decide: (_ctx) => ({ refuse: [], write: { order: { status: "pending" } } }),
})

export const confirm = Norn.action(till, {
  id: "confirm",
  pins: { order: Order },
  decide: (_ctx) => ({ refuse: [], write: { order: { confirmed: true, status: "settled" } } }),
})

export const desk = Norn.access(till, { id: "desk", roles: ["clerk"] })
export const clock = Norn.access(till, { id: "clock", roles: ["member"] })
