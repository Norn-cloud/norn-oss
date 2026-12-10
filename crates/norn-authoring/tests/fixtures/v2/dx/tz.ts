import { Norn, T } from "@norn/authoring/v2"

const tz = Norn.domain({
  namespace: "tz",
  version: "1.0.0",
  scope: ["org"],
  access: "tz.p",
  timezone: "Africa/Cairo",
})

const Item = Norn.object(tz, {
  name: "Item",
  implements: ["inventory.Location"],
  namingSeries: { prefix: "I-", pad: 4, reset: "yearly", property: "code" },
  properties: {
    code: T.text({ maxBytes: 32 }),
    day: T.date(),
  },
})

const stamp = Norn.action(tz, {
  id: "stamp",
  pins: { item: Item },
  decide: (ctx) => ({ write: { item: { day: ctx.today } } }),
})

const p = Norn.access(tz, {
  id: "p",
  roles: ["ops"],
  grants: { ops: [stamp] },
})
