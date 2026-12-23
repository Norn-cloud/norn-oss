import { Agg, E, Norn, T, marking } from "@norn/authoring/v2"

export const routing = Norn.domain({
  namespace: "routing",
  version: "1.0.0",
  scope: ["org", "environment"],
  access: "routing.requests",
})

export const Station = Norn.object(routing, {
  name: "Station",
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

export const ServiceRequest = Norn.object(routing, {
  name: "ServiceRequest",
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
    internal_note: marking("routing.internal_note", T.text({ maxBytes: 256 })),
  },
  links: { station: T.link(Station, "one") },
  invariants: {
    amount_is_positive: (request) => E.gt(request.amount, E.dec("0.00")),
  },
  lifecycle: { states: ["draft", "submitted", "approved", "rejected"], initial: "draft" },
})

export const DeliveryWindow = Norn.object(routing, {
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

export const DeliveryNotice = Norn.object(routing, {
  name: "DeliveryNotice",
  implements: ["source.Synced"],
  properties: {
    id: T.text({ maxBytes: 64 }),
    tracking: T.text({ maxBytes: 64 }),
    arrived: T.bool(),
  },
})

export const deliveryPriorityBounded = Norn.law(routing, {
  id: "delivery_priority_bounded",
  on: DeliveryWindow,
  invariant: (window) => E.ge(window.priority, 0) && E.le(window.priority, 9),
})

export const NotRequester = Norn.refusal(routing, { code: "not_requester", status: "permission" })
export const NotDraft = Norn.refusal(routing, { code: "not_draft", status: "conflict" })
export const NotSubmitted = Norn.refusal(routing, { code: "not_submitted", status: "conflict" })
export const MissingStationCode = Norn.refusal(routing, { code: "missing_station_code" })
export const StationCurrencyMismatch = Norn.refusal(routing, { code: "station_currency_mismatch" })

export const CreateStation = Norn.action(routing, {
  id: "station_create",
  produces: { station: Station },
  refusal: [MissingStationCode],
  input: {
    id: Station.properties.id,
    code: Station.properties.code,
    label: Station.properties.label,
    currency: Station.properties.currency,
  },
  decide: (ctx) => ({
    refuse: [Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0, MissingStationCode)],
    write: {
      station: {
        id: ctx.input.id,
        code: ctx.input.code,
        label: ctx.input.label,
        currency: ctx.input.currency,
      },
    },
  }),
})

export const CreateRequest = Norn.action(routing, {
  id: "request_create",
  pins: { station: Station },
  produces: { request: ServiceRequest },
  refusal: [StationCurrencyMismatch],
  input: {
    label: ServiceRequest.properties.label,
    amount: ServiceRequest.properties.amount,
    currency: ServiceRequest.properties.currency,
  },
  decide: (ctx) => ({
    refuse: [Norn.refuseIf(ctx.input.currency !== ctx.station.currency, StationCurrencyMismatch)],
    write: {
      request: {
        label: ctx.input.label,
        amount: E.round(ctx.input.amount, 2, "half_even"),
        currency: ctx.input.currency,
        internal_note: "Limit reviewed",
        requester: ctx.actor.id,
        station: ctx.station,
        status: "draft",
      },
    },
  }),
})

export const Submit = Norn.action(routing, {
  id: "request_submit",
  pins: { request: ServiceRequest },
  refusal: [NotRequester, NotDraft],
  decide: (ctx) => ({
    refuse: [
      Norn.refuseIf(ctx.actor.id !== ctx.request.requester, NotRequester),
      Norn.refuseIf(ctx.request.status !== "draft", NotDraft),
    ],
    write: { request: { status: "submitted" } },
  }),
})

export const Approve = Norn.action(routing, {
  id: "request_approve",
  pins: { request: ServiceRequest },
  refusal: [NotSubmitted],
  decide: (ctx) => ({
    refuse: [Norn.refuseIf(ctx.request.status !== "submitted", NotSubmitted)],
    write: { request: { status: "approved" } },
  }),
})

export const Reject = Norn.action(routing, {
  id: "request_reject",
  pins: { request: ServiceRequest },
  refusal: [NotSubmitted],
  decide: (ctx) => ({
    refuse: [Norn.refuseIf(ctx.request.status !== "submitted", NotSubmitted)],
    write: { request: { status: "rejected" } },
  }),
})

export const Acknowledge = Norn.action(routing, {
  id: "acknowledge",
  pins: { notice: DeliveryNotice },
  commands: [{ connector: "dispatch", operation: "create", doctype: "Acknowledgement", fields: { notice: "ids.notice" } }],
  decide: (_ctx) => ({ write: { notice: { arrived: true } } }),
})

export const RequestsPolicy = Norn.access(routing, {
  id: "requests",
  grants: {
    member: [CreateStation, CreateRequest, Submit],
    manager: [Approve, Reject, Acknowledge],
  },
  abac: {
    makerChecker: [
      { action: Approve, requesterField: "requester" },
      { action: Reject, requesterField: "requester" },
    ],
  },
  reveal: { manager: ["routing.internal_note"] },
})

export const requestTotals = Norn.view(routing, {
  id: "request_totals",
  from: ServiceRequest,
  groupBy: ["currency"],
  select: {
    currency: (request) => request.currency,
    total: Agg.sum("amount"),
    requests: Agg.count(),
  },
  orderBy: [{ column: "currency" }],
  limit: { default: 10, max: 20 },
})
