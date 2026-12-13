// Drafted by norn source introspect --v2 from sampled rows. Review every proposal.

import { Agg, E, Norn, T } from "@norn/authoring/v2"

export const domain = Norn.domain({ namespace: "shop", version: "1.0.0", scope: ["org", "environment"], access: "shop.operator" })

export const Customer = Norn.object(domain, {
  name: "Customer",
  implements: ["source.Synced"],
  properties: {
    id: T.text({ maxBytes: 256 }),
  },
  unique: [["id"]],
})

export const Order = Norn.object(domain, {
  name: "Order",
  implements: ["source.Synced"],
  properties: {
    id: T.text({ maxBytes: 256 }),
    status: T.text({ maxBytes: 256 }),
    total: T.decimal({ scale: 4, lo: "-999999999999999.9999", hi: "999999999999999.9999" }),
    tax: T.decimal({ scale: 2, lo: "-999999999999999.99", hi: "999999999999999.99" }),
    ordered_on: T.date(),
    created_at: T.instant(),
    updated_at: T.instant(),
  },
  links: { customer: T.link("shop.Customer", "one") },
  unique: [["id"]],
})

export const Shipment = Norn.object(domain, {
  name: "Shipment",
  implements: ["source.Synced"],
  properties: {
    id: T.text({ maxBytes: 256 }),
  },
  links: { order: T.link("shop.Order", "one") },
  unique: [["id"]],
})

export const Ware = Norn.object(domain, {
  name: "Ware",
  implements: ["source.Synced"],
  properties: {
    code: T.option(T.text({ maxBytes: 256 })),
    label: T.text({ maxBytes: 256 }),
    id: T.text({ maxBytes: 256 }),
  },
})

export const customerSummary = Norn.view(domain, { id: "customer_summary", from: Customer, select: { rows: Agg.count() }, limit: { default: 50, max: 500 } })

export const orderSummary = Norn.view(domain, { id: "order_summary", from: Order, select: { rows: Agg.count(), sum_total: Agg.sum("total") }, limit: { default: 50, max: 500 } })

export const shipmentSummary = Norn.view(domain, { id: "shipment_summary", from: Shipment, select: { rows: Agg.count() }, limit: { default: 50, max: 500 } })

export const wareSummary = Norn.view(domain, { id: "ware_summary", from: Ware, select: { rows: Agg.count() }, limit: { default: 50, max: 500 } })

export const operatorAccess = Norn.access(domain, { id: "operator", roles: ["operator"] })
