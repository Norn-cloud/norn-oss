import { Norn, T } from "@norn/authoring/v2"

export const rows = Norn.domain({
  namespace: "rows_grants",
  version: "1.0.0",
  scope: ["org", "environment"],
  access: "rows_grants.desk",
})

export const BaseLine = Norn.object(rows, {
  name: "BaseLine",
  implements: ["billing.Line"],
  properties: {
    row_id: T.text({ maxBytes: 64 }),
    position: T.int({ lo: 1, hi: 5 }),
    qty: T.int({ lo: 1, hi: 99 }),
  },
})

export const OrderLine = Norn.object(rows, {
  name: "OrderLine",
  extends: BaseLine,
  implements: ["billing.OrderLine"],
  properties: {
    sku: T.text({ maxBytes: 16 }),
  },
})

export const OtherLine = Norn.object(rows, {
  name: "OtherLine",
  extends: BaseLine,
  implements: ["billing.OtherLine"],
  properties: {
    memo: T.text({ maxBytes: 16 }),
  },
})

export const Order = Norn.object(rows, {
  name: "Order",
  implements: ["billing.Order"],
  properties: {
    note: T.text({ maxBytes: 32 }),
  },
  ownedRows: { lines: { of: OrderLine, max: 5 } },
})

export const fill = Norn.action(rows, {
  id: "fill",
  produces: { order: Order },
  ownedRows: { order: { lines: "lines" } },
  decide: (_ctx) => ({ refuse: [], write: { order: { note: "filled" } } }),
})

export const desk = Norn.access(rows, {
  id: "desk",
  roles: ["owner"],
  grants: { operator: [fill] },
})
