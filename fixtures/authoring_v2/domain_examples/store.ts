import { Agg, Norn, T } from "@norn/authoring/v2"

export const store = Norn.domain({
  namespace: "store",
  version: "1.0.0",
  scope: ["org", "environment"],
  access: "store.policy",
})

export const Listing = Norn.object(store, {
  name: "Listing",
  implements: ["canon.Catalog"],
  properties: {
    id: T.text({ maxBytes: 64 }),
    code: T.text({ maxBytes: 64 }),
    label: T.text({ maxBytes: 240 }),
    price_cents: T.int({ lo: 1, hi: 1000000 }),
    submitted_by: T.text({ maxBytes: 256 }),
  },
  lifecycle: { states: ["pending", "approved"], initial: "pending" },
})

export const request = Norn.action(store, {
  id: "request",
  produces: { item: Listing },
  decide: (ctx) => ({
    refuse: [],
    write: {
      item: {
        id: ctx.input.id,
        code: ctx.input.code,
        label: ctx.input.label,
        price_cents: ctx.input.price_cents,
        submitted_by: ctx.actor.id,
        status: "pending",
      },
    },
  }),
})

export const AlreadyDecided = Norn.refusal(store, { code: "already_decided", status: "conflict" })

export const approve = Norn.action(store, {
  id: "approve",
  pins: { item: Listing },
  refusal: [AlreadyDecided],
  decide: (ctx) => ({
    refuse: [Norn.refuseIf(ctx.item.status !== "pending", AlreadyDecided)],
    write: { item: { status: "approved" } },
  }),
})

export const policy = Norn.access(store, {
  id: "policy",
  grants: { clerk: [request], supervisor: [approve] },
  abac: { makerChecker: [{ action: approve, requesterField: "submitted_by" }] },
})

export const byStatus = Norn.view(store, {
  id: "by_status",
  from: Listing,
  groupBy: ["status"],
  select: { status: (item) => item.status, count: Agg.count(), price_cents: Agg.sum("price_cents") },
  orderBy: [{ column: "status" }],
  limit: { default: 2, max: 2 },
})
