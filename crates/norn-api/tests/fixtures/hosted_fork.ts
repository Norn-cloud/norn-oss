import { Norn, T } from "@norn/authoring/v2"

export const bench = Norn.domain({
  namespace: "bench",
  version: "1.0.0",
  scope: ["org", "environment"],
  access: "bench.desk",
})

export const Order = Norn.object(bench, {
  name: "Order",
  implements: ["commerce.SalesOrder"],
  properties: { note: T.text({ maxBytes: 64 }) },
  lifecycle: { states: ["open", "pending", "expired"], initial: "open" },
})

export const expire = Norn.action(bench, {
  id: "expire",
  access: "bench.clock",
  pins: { order: Order },
  decide: (_ctx) => ({ refuse: [], write: { order: { status: "expired" } } }),
})

export const open = Norn.action(bench, {
  id: "open",
  produces: { order: Order },
  input: { note: T.text({ maxBytes: 64 }) },
  commands: [{ connector: "bench.mail", operation: "create", doctype: "Note", fields: { order: "ids.order" } }],
  decide: ({ input }) => ({ refuse: [], write: { order: { note: input.note } } }),
})

export const wait = Norn.action(bench, {
  id: "wait",
  pins: { order: Order },
  timers: [{ id: "auto_expire", after: "PT20S", action: expire }],
  decide: (_ctx) => ({ refuse: [], write: { order: { status: "pending" } } }),
})

export const desk = Norn.access(bench, { id: "desk", roles: ["clerk"] })
export const clock = Norn.access(bench, { id: "clock", roles: ["member"] })
