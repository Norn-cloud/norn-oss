import { Agg, E, Norn, T, marking } from "@norn/authoring/v2"

export const projects = Norn.domain({
  namespace: "projects",
  version: "1.0.0",
  scope: ["org", "environment"],
  access: "projects.requests",
})

export const Sponsor = Norn.object(projects, {
  name: "Sponsor",
  implements: ["canon.Catalog"],
  properties: {
    id: T.text({ maxBytes: 64 }),
    code: T.text({ maxBytes: 64 }),
    label: T.text({ maxBytes: 128 }),
    memo: T.option(T.text({ maxBytes: 256 })),
    currency: T.enum(["EGP", "USD"]),
  },
  unique: [["code"]],
})

export const ProjectRequest = Norn.object(projects, {
  name: "ProjectRequest",
  implements: ["core.Process"],
  properties: {
    label: T.text({ maxBytes: 128 }),
    amount: T.decimal({
      scale: 2,
      lo: "0.01",
      hi: "100000000.00",
      currencySource: { property: "currency" },
      additivity: { kind: "additive" },
    }),
    currency: T.enum(["EGP", "USD"]),
    requester: T.text({ maxBytes: 256 }),
    internal_note: marking("projects.internal_note", T.text({ maxBytes: 256 })),
  },
  links: { sponsor: T.link(Sponsor, "one") },
  invariants: {
    amount_is_positive: (request) => E.gt(request.amount, E.dec("0.00")),
  },
  lifecycle: { states: ["draft", "submitted", "approved", "rejected"], initial: "draft" },
})

export const DeliveryWindow = Norn.object(projects, {
  name: "DeliveryWindow",
  implements: ["core.Process"],
  properties: {
    currency: T.option(T.currency()),
    priority: T.int({ lo: 0, hi: 9 }),
    confirmed: T.bool(),
    delivery_date: T.date(),
    observed_at: T.instant(),
  },
  namingSeries: { prefix: "DW-", reset: "yearly" },
  unique: [["delivery_date", "priority"]],
})

export const DeliveryNotice = Norn.object(projects, {
  name: "DeliveryNotice",
  implements: ["source.Synced"],
  properties: {
    id: T.text({ maxBytes: 64 }),
    tracking: T.text({ maxBytes: 64 }),
    arrived: T.bool(),
  },
})

export const deliveryPriorityBounded = Norn.law(projects, {
  id: "delivery_priority_bounded",
  on: DeliveryWindow,
  invariant: (window) => E.ge(window.priority, 0) && E.le(window.priority, 9),
})

export const NotRequester = Norn.refusal(projects, { code: "not_requester", status: "permission" })
export const NotDraft = Norn.refusal(projects, { code: "not_draft", status: "conflict" })
export const NotSubmitted = Norn.refusal(projects, { code: "not_submitted", status: "conflict" })
export const MissingSponsorCode = Norn.refusal(projects, { code: "missing_sponsor_code" })
export const SponsorCurrencyMismatch = Norn.refusal(projects, { code: "sponsor_currency_mismatch" })

export const CreateSponsor = Norn.action(projects, {
  id: "sponsor_create",
  produces: { sponsor: Sponsor },
  refusal: [MissingSponsorCode],
  input: {
    id: Sponsor.properties.id,
    code: Sponsor.properties.code,
    label: Sponsor.properties.label,
    currency: Sponsor.properties.currency,
  },
  decide: (ctx) => ({
    refuse: [Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0, MissingSponsorCode)],
    write: {
      sponsor: {
        id: ctx.input.id,
        code: ctx.input.code,
        label: ctx.input.label,
        currency: ctx.input.currency,
      },
    },
  }),
})

export const CreateRequest = Norn.action(projects, {
  id: "request_create",
  pins: { sponsor: Sponsor },
  produces: { request: ProjectRequest },
  refusal: [SponsorCurrencyMismatch],
  input: {
    label: ProjectRequest.properties.label,
    amount: ProjectRequest.properties.amount,
    currency: ProjectRequest.properties.currency,
  },
  decide: (ctx) => ({
    refuse: [Norn.refuseIf(ctx.input.currency !== ctx.sponsor.currency, SponsorCurrencyMismatch)],
    write: {
      request: {
        label: ctx.input.label,
        amount: E.round(ctx.input.amount, 2, "half_even"),
        currency: ctx.input.currency,
        internal_note: "Limit reviewed",
        requester: ctx.actor.id,
        sponsor: ctx.sponsor,
        status: "draft",
      },
    },
  }),
})

export const Submit = Norn.action(projects, {
  id: "request_submit",
  pins: { request: ProjectRequest },
  refusal: [NotRequester, NotDraft],
  decide: (ctx) => ({
    refuse: [
      Norn.refuseIf(ctx.actor.id !== ctx.request.requester, NotRequester),
      Norn.refuseIf(ctx.request.status !== "draft", NotDraft),
    ],
    write: { request: { status: "submitted" } },
  }),
})

export const Approve = Norn.action(projects, {
  id: "request_approve",
  pins: { request: ProjectRequest },
  refusal: [NotSubmitted],
  decide: (ctx) => ({
    refuse: [Norn.refuseIf(ctx.request.status !== "submitted", NotSubmitted)],
    write: { request: { status: "approved" } },
  }),
})

export const Reject = Norn.action(projects, {
  id: "request_reject",
  pins: { request: ProjectRequest },
  refusal: [NotSubmitted],
  decide: (ctx) => ({
    refuse: [Norn.refuseIf(ctx.request.status !== "submitted", NotSubmitted)],
    write: { request: { status: "rejected" } },
  }),
})

export const Acknowledge = Norn.action(projects, {
  id: "acknowledge",
  pins: { notice: DeliveryNotice },
  commands: [{ connector: "dispatch", operation: "create", doctype: "Acknowledgement", fields: { notice: "ids.notice" } }],
  decide: (_ctx) => ({ write: { notice: { arrived: true } } }),
})

export const RequestsPolicy = Norn.access(projects, {
  id: "requests",
  grants: {
    member: [CreateSponsor, CreateRequest, Submit],
    manager: [Approve, Reject, Acknowledge],
  },
  abac: {
    makerChecker: [
      { action: Approve, requesterField: "requester" },
      { action: Reject, requesterField: "requester" },
    ],
  },
  reveal: { manager: ["projects.internal_note"] },
})

export const requestTotals = Norn.view(projects, {
  id: "request_totals",
  from: ProjectRequest,
  groupBy: ["currency"],
  select: {
    currency: (request) => request.currency,
    total: Agg.sum("amount"),
    requests: Agg.count(),
  },
  orderBy: [{ column: "currency" }],
  limit: { default: 10, max: 20 },
})
