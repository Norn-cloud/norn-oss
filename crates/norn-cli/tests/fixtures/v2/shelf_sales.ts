import { E, Norn, T } from "@norn/authoring/v2"

export const store = Norn.domain({ namespace: "store", version: "1.0.0", scope: ["org", "environment"], access: "store.floor" })
const name = T.text({ maxBytes: 64 })

export const Shelf = Norn.object(store, {
  name: "Shelf",
  implements: ["core.Process"],
  properties: { place: name, units: T.int({ lo: 0, hi: 1000 }) },
})

export const Sale = Norn.object(store, {
  name: "Sale",
  implements: ["core.Process"],
  properties: { store_code: name, units: T.int({ lo: 0, hi: 1000 }) },
})

export const Note = Norn.object(store, {
  name: "Note",
  implements: ["core.Process"],
  properties: { place: name },
  links: { sale: T.link(Sale, "one") },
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

export const move = Norn.action(store, {
  id: "move",
  pins: { sale: Sale },
  input: { place: Sale.properties.store_code },
  decide: ctx => ({ write: { sale: { store_code: ctx.input.place } } }),
})

export const note = Norn.action(store, {
  id: "note",
  pins: { place: Shelf, sale: Sale },
  produces: { note: Note },
  decide: ctx => ({ write: { note: { place: ctx.place.place, sale: ctx.sale } } }),
})

export const refile = Norn.action(store, {
  id: "refile",
  pins: { note: Note, sale: Sale },
  input: { place: Note.properties.place },
  decide: ctx => ({ write: { note: { place: ctx.input.place, sale: ctx.sale } } }),
})

export const floor = Norn.access(store, {
  id: "floor",
  grants: { kim: [stock, sell, move, note, refile], sam: [stock, sell, note] },
  abac: {
    rules: [{ roles: ["sam"], reads: Sale, resource: { store_code: { principal: "stores", match: "in" } } }],
  },
})
