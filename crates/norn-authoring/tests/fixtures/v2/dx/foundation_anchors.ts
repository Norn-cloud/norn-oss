import { Norn, T } from "@norn/authoring/v2"

export const shop = Norn.domain({ namespace: "shop", version: "1.0.0", scope: ["org", "environment"], access: "shop.clerk" })
export const clerk = Norn.access(shop, { id: "clerk", roles: ["clerk"] })

export const Lot = Norn.object(shop, {
  name: "Lot",
  conceptId: "inventory.Lot",
  implements: ["core.Conversion", "canon.Catalog"],
  properties: { id: T.text({ maxBytes: 64 }), code: T.text({ maxBytes: 32 }), label: T.text({ maxBytes: 120 }), status: T.enum(["open", "closed"]) },
  distinctFrom: [{ target: "shop.Other", reason: "separate inventory boundary" }],
})

export const close = Norn.action(shop, {
  id: "close",
  pins: { lot: Lot },
  distinctFrom: [{ target: "shop.other_close", reason: "intentional lifecycle split" }],
  decide: (_ctx) => ({ write: { lot: { status: "closed" } } }),
})
