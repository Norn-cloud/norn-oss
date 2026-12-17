import { Norn, T, marking } from "@norn/authoring/v2"

export const store = Norn.domain({ namespace: "store", version: "1.0.0", scope: ["org", "environment"], access: "store.desk" })
export const desk = Norn.access(store, {
  id: "desk", roles: ["clerk", "auditor"], reveal: { auditor: ["store.secret"] },
})
export const Item = Norn.object(store, {
  name: "Item", implements: ["inventory.Item"],
  properties: { price: marking("store.secret", T.bool()), flag: marking("store.private", T.bool()) },
})
export const add = Norn.action(store, {
  id: "add", produces: { item: Item },
  decide: (_ctx) => ({ write: { item: { price: true, flag: false } } }),
})
