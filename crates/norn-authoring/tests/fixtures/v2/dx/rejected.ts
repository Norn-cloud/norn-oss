import { Norn, T } from "@norn/authoring/v2"

export const shop = Norn.domain({ namespace: "shop", version: "1.0.0", scope: ["store"], access: "shop.clerk" })

export const Till = Norn.object(shop, {
  name: "Till",
  implements: ["finance.CashContainer"],
  properties: { state: T.enum(["open", "shut"]) },
})

export const Unanchored = Norn.object(shop, { name: "Unanchored", properties: { note: T.text({ maxBytes: 64 }) } })

export const BareAnchor = Norn.object(shop, { name: "BareAnchor", implements: ["CashContainer"], properties: { note: T.bool() } })

export const consumeTill = Norn.action(shop, {
  id: "consume_till",
  consumes: { till: Till },
  decide: (ctx) => ({ write: { till: { state: "shut" } } }),
})

export const asyncDecide = Norn.action(shop, {
  id: "async_decide",
  pins: { till: Till },
  decide: async (ctx) => ({ write: { till: { state: "shut" } } }),
})

export const badWrite = Norn.action(shop, {
  id: "bad_write",
  pins: { till: Till },
  decide: (ctx) => ({ write: { till: { state: "gone" } } }),
})
