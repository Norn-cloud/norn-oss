import { Norn, T } from "@norn/authoring/v2"

export const store = Norn.domain({ namespace: "store", version: "1.0.0", scope: ["org", "environment"], access: "store.desk" })
export const desk = Norn.access(store, { id: "desk", roles: ["clerk"] })
export const Item = Norn.object(store, {
  name: "Item", implements: ["inventory.Item"], properties: { ready: T.bool() },
})
export const Tag = Norn.object(store, {
  name: "Tag", implements: ["inventory.Tag"], properties: { active: T.bool() }, links: { item: T.link(Item, "one") },
})
export const add = Norn.action(store, {
  id: "add", produces: { item: Item }, decide: (_ctx) => ({ write: { item: { ready: false } } }),
})
export const tag = Norn.action(store, {
  id: "tag", pins: { item: Item }, produces: { tag: Tag },
  decide: (ctx) => ({ write: { tag: { item: ctx.item, active: true } } }),
})
export const mark = Norn.action(store, {
  id: "mark", pins: { tag: Tag, item: Item },
  decide: (ctx) => ({ write: { item: { ready: ctx.tag.active } } }),
})
