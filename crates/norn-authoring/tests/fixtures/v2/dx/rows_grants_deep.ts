import { Norn, T } from "@norn/authoring/v2"

export const rows = Norn.domain({
  namespace: "rows_grants_deep",
  version: "1.0.0",
  scope: ["org", "environment"],
  access: "rows_grants_deep.desk",
})

export const Grand = Norn.object(rows, {
  name: "Grand",
  implements: ["billing.Line"],
  properties: {
    row_id: T.text({ maxBytes: 64 }),
    position: T.int({ lo: 1, hi: 5 }),
    qty: T.int({ lo: 1, hi: 99 }),
  },
})

export const Mid = Norn.object(rows, {
  name: "Mid",
  extends: Grand,
  implements: ["billing.MidLine"],
  properties: {
    tag: T.text({ maxBytes: 16 }),
  },
})

export const Leaf1 = Norn.object(rows, {
  name: "Leaf1",
  extends: Mid,
  implements: ["billing.Leaf1"],
  properties: {
    sku: T.text({ maxBytes: 16 }),
  },
})

export const Leaf2 = Norn.object(rows, {
  name: "Leaf2",
  extends: Mid,
  implements: ["billing.Leaf2"],
  properties: {
    memo: T.text({ maxBytes: 16 }),
  },
})

export const Parent = Norn.object(rows, {
  name: "Parent",
  extends: Grand,
  implements: ["billing.ParentLine"],
  properties: {
    code: T.text({ maxBytes: 16 }),
  },
})

export const Child = Norn.object(rows, {
  name: "Child",
  extends: Parent,
  implements: ["billing.ChildLine"],
  properties: {
    note: T.text({ maxBytes: 16 }),
  },
})

export const Order = Norn.object(rows, {
  name: "Order",
  implements: ["billing.Order"],
  properties: {
    title: T.text({ maxBytes: 32 }),
  },
  ownedRows: { lines: { of: Leaf1, max: 5 } },
})

export const touchGrand = Norn.action(rows, {
  id: "touch_grand",
  pins: { grand: Grand },
  decide: (_ctx) => ({ refuse: [], write: { grand: { qty: 1 } } }),
})

export const touchParent = Norn.action(rows, {
  id: "touch_parent",
  pins: { parent: Parent },
  decide: (_ctx) => ({ refuse: [], write: { parent: { qty: 2 } } }),
})

export const fill = Norn.action(rows, {
  id: "fill",
  produces: { order: Order },
  ownedRows: { order: { lines: "lines" } },
  decide: (_ctx) => ({ refuse: [], write: { order: { title: "filled" } } }),
})

export const desk = Norn.access(rows, {
  id: "desk",
  grants: { auditor: [touchGrand], manager: [touchParent], operator: [fill] },
})
