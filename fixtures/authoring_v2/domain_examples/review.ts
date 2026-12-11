import { Agg, Norn, T } from "@norn/authoring/v2"

export const review = Norn.domain({
  namespace: "review",
  version: "1.0.0",
  scope: ["org", "environment"],
  access: "review.policy",
})

export const Manuscript = Norn.object(review, {
  name: "Manuscript",
  implements: ["publishing.Submission"],
  properties: {
    id: T.text({ maxBytes: 64 }),
    code: T.text({ maxBytes: 64 }),
    label: T.text({ maxBytes: 240 }),
    revision: T.int({ lo: 1, hi: 1000000 }),
    submitted_by: T.text({ maxBytes: 256 }),
  },
  lifecycle: { states: ["pending", "accepted", "published"], initial: "pending" },
})

export const submit = Norn.action(review, {
  id: "submit",
  produces: { item: Manuscript },
  decide: (ctx) => ({
    refuse: [],
    write: {
      item: {
        id: ctx.input.id,
        code: ctx.input.code,
        label: ctx.input.label,
        revision: ctx.input.revision,
        submitted_by: ctx.actor.id,
        status: "pending",
      },
    },
  }),
})

export const AlreadyDecided = Norn.refusal(review, { code: "already_decided", status: "conflict" })

export const StaleRevision = Norn.refusal(review, { code: "stale_revision", status: "conflict" })

export const accept = Norn.action(review, {
  id: "accept",
  pins: { item: Manuscript },
  input: { revision: Manuscript.properties.revision },
  refusal: [AlreadyDecided, StaleRevision],
  decide: (ctx) => ({
    refuse: [
      Norn.refuseIf(ctx.item.status !== "pending", AlreadyDecided),
      Norn.refuseIf(ctx.item.revision !== ctx.input.revision, StaleRevision),
    ],
    write: { item: { status: "accepted" } },
  }),
})

export const NotAccepted = Norn.refusal(review, { code: "not_accepted", status: "precondition" })

export const publish = Norn.action(review, {
  id: "publish",
  pins: { item: Manuscript },
  refusal: [NotAccepted],
  decide: (ctx) => ({
    refuse: [Norn.refuseIf(ctx.item.status !== "accepted", NotAccepted)],
    write: { item: { status: "published" } },
  }),
})

export const policy = Norn.access(review, {
  id: "policy",
  grants: { author: [submit], reviewer: [accept], editor: [publish] },
  abac: { makerChecker: [{ action: accept, requesterField: "submitted_by" }] },
})

export const byStatus = Norn.view(review, {
  id: "by_status",
  from: Manuscript,
  groupBy: ["status"],
  select: { status: (item) => item.status, count: Agg.count() },
  orderBy: [{ column: "status" }],
  limit: { default: 3, max: 3 },
})
