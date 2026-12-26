import { Agg, E, Norn, T, marking } from "@norn/authoring/v2"

export const shelf = Norn.domain({ namespace: "shelf", version: "1.0.0", scope: ["org", "environment"], access: "shelf.desk" })

export const Item = Norn.object(shelf, {
  name: "Item", implements: ["shelf.Kept"],
  properties: {
    label: T.text({ maxBytes: 32 }),
    grade: T.int({ lo: 0, hi: 9 }),
    cost: marking("shelf.private", T.int({ lo: 0, hi: 9 })),
  },
})

export const copy = Norn.action(shelf, {
  id: "copy",
  pins: { source: Item, item: Item },
  decide: (ctx) => ({ write: { item: { grade: ctx.source.grade } } }),
})

export const shown = Norn.view(shelf, {
  id: "shown", from: Item,
  select: { label: (row) => row.label, grade: (row) => row.grade },
  orderBy: [{ column: "label" }],
})

export const high = Norn.view(shelf, {
  id: "high", from: Item, where: (row) => E.ge(row.grade, 5),
  select: { label: (row) => row.label },
  orderBy: [{ column: "label" }],
})

export const ordered = Norn.view(shelf, {
  id: "ordered", from: Item,
  select: { label: (row) => row.label, grade: (row) => row.grade },
  orderBy: [{ column: "grade" }, { column: "label" }],
})

export const grouped = Norn.view(shelf, {
  id: "grouped", from: Item, groupBy: ["grade"],
  select: { grade: (row) => row.grade, items: Agg.count() },
  orderBy: [{ column: "grade" }],
})

export const total = Norn.view(shelf, {
  id: "total", from: Item,
  select: { items: Agg.count(), grades: Agg.sum("grade") },
})

export const desk = Norn.access(shelf, {
  id: "desk",
  roles: ["clerk", "lead"],
  reveal: { lead: ["shelf.private"] },
  grants: { lead: [copy] },
})
