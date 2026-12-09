import { Agg, Norn, T } from "@norn/authoring/v2"

export const shop = Norn.domain({ namespace: "shop", version: "1.0.0", scope: ["org"], access: "shop.desk" })

export const Sale = Norn.object(shop, { name: "Sale", implements: ["shop.Line"], properties: { region: T.enum(["east", "west"]), amount: T.int({ lo: 0, hi: 100 }) } })

export const notBool = Norn.view(shop, { id: "not_bool", from: Sale, where: (sale) => sale.amount, select: { amount: (sale) => sale.amount } })

export const badKey = Norn.view(shop, { id: "bad_key", from: Sale, groupBy: ["missing"], select: { orders: Agg.count() } })

export const loose = Norn.view(shop, { id: "loose", from: Sale, groupBy: ["region"], select: { region: (sale) => sale.region, amount: (sale) => sale.amount } })

export const mixed = Norn.view(shop, { id: "mixed", from: Sale, select: { amount: (sale) => sale.amount, orders: Agg.count() } })

export const unsorted = Norn.view(shop, { id: "unsorted", from: Sale, select: { amount: (sale) => sale.amount }, orderBy: [{ column: "region" }] })

export const wide = Norn.view(shop, { id: "wide", from: Sale, select: { amount: (sale) => sale.amount }, limit: { default: 50, max: 20 } })

export const sumEnum = Norn.view(shop, { id: "sum_enum", from: Sale, groupBy: ["region"], select: { total: Agg.sum("region") } })
