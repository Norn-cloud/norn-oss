import { Agg, E, Norn, T, marking } from "@norn/authoring/v2"

export const sales = Norn.domain({
  namespace: "sales",
  version: "1.0.0",
  scope: ["org", "environment"],
  access: "sales.desk",
})

export const SalesOrder = Norn.object(sales, {
  name: "SalesOrder",
  implements: ["commerce.Order"],
  properties: {
    region: T.enum(["north", "south"]),
    stage: T.enum(["open", "shipped"]),
    amount: T.decimal({ scale: 2, lo: "0", hi: "1000000.00" }),
    margin: marking("sales.margin", T.decimal({ scale: 2, lo: "-1000000.00", hi: "1000000.00" })),
  },
})

export const desk = Norn.access(sales, {
  id: "desk",
  roles: ["clerk"],
  reveal: { manager: ["sales.margin"] },
})

export const openOrdersSummary = Norn.view(sales, {
  id: "open_orders_summary",
  from: SalesOrder,
  where: (order) => order.stage === "open" && E.gt(order.amount, E.dec("0.00")),
  groupBy: ["region"],
  select: {
    region: (order) => order.region,
    total: Agg.sum("amount"),
    orders: Agg.count(),
    largest: Agg.max("amount"),
  },
  orderBy: [{ column: "total", direction: "desc" }],
  limit: { default: 20, max: 200 },
})

export const marginByRegion = Norn.view(sales, {
  id: "margin_by_region",
  from: SalesOrder,
  groupBy: ["region"],
  select: {
    region: (order) => order.region,
    margin: Agg.sum("margin"),
  },
  orderBy: [{ column: "region" }],
  limit: { default: 20, max: 200 },
})
