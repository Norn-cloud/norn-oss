import { E, Norn, T } from "@norn/authoring/v2"

export const store = Norn.domain({ namespace: "store", version: "1.0.0", scope: ["org", "environment"], access: "store.floor" })
const name = T.text({ maxBytes: 64 })

export const Shelf = Norn.object(store, {
  name: "Shelf",
  implements: ["core.Resource"],
  properties: { place: name, units: T.int({ lo: 0, hi: 1000 }) },
})

export const Sale = Norn.object(store, {
  name: "Sale",
  implements: ["core.Process"],
  properties: { store_code: name, units: T.int({ lo: 0, hi: 1000 }) },
})

export const Short = Norn.refusal(store, { code: "short", status: "precondition" })

export const stock = Norn.action(store, {
  id: "stock",
  produces: { shelf: Shelf },
  input: { place: Shelf.properties.place },
  decide: ctx => ({ write: { shelf: { place: ctx.input.place, units: 10 } } }),
})

export const sell = Norn.action(store, {
  id: "sell",
  pins: { shelf: Shelf },
  produces: { sale: Sale },
  decide: ctx => ({
    refuse: [Norn.refuseIf(ctx.shelf.units < 1, Short)],
    write: {
      shelf: { units: ctx.shelf.units - 1 },
      sale: { store_code: ctx.shelf.place, units: 1 },
    },
  }),
})

export const floor = Norn.access(store, {
  id: "floor",
  grants: { kim: [stock, sell], sam: [stock, sell] },
  abac: {
    rules: [{ roles: ["kim", "sam"], reads: Sale, resource: { store_code: { principal: "stores", match: "in" } } }],
  },
})
