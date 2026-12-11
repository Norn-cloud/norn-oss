import { Norn, T } from "@norn/authoring/v2"

export const shop = Norn.domain({ namespace: "shop", version: "1.0.0", scope: ["org", "environment"], access: "shop.clerk" })
export const clerk = Norn.access(shop, { id: "clerk", roles: ["clerk"] })

export const BadObj = Norn.object(shop, {
  name: "BadObj",
  implements: ["core.Conversion"],
  properties: { status: T.enum(["open", "closed"]) },
  distinctFrom: [{ target: "shop.Other", reason: "   " }],
})
