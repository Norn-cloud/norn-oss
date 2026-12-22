import { Agg, E, Norn, T, marking } from "@norn/authoring/v2"

export const purchasing = Norn.domain({
  namespace: "purchasing",
  version: "1.0.0",
  scope: ["org", "environment"],
  access: "purchasing.requests",
})

export const Supplier = Norn.object(purchasing, {
  name: "Supplier",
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

export const PurchaseRequest = Norn.object(purchasing, {
  name: "PurchaseRequest",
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
    internal_note: marking("purchasing.internal_note", T.text({ maxBytes: 256 })),
  },
  links: { supplier: T.link(Supplier, "one") },
  invariants: {
    amount_is_positive: (request) => E.gt(request.amount, E.dec("0.00")),
  },
  lifecycle: { states: ["draft", "submitted", "approved", "rejected"], initial: "draft" },
})

export const DeliveryWindow = Norn.object(purchasing, {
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

export const DeliveryNotice = Norn.object(purchasing, {
  name: "DeliveryNotice",
  implements: ["source.Synced"],
  properties: {
    id: T.text({ maxBytes: 64 }),
    tracking: T.text({ maxBytes: 64 }),
    arrived: T.bool(),
  },
})

export const deliveryPriorityBounded = Norn.law(purchasing, {
  id: "delivery_priority_bounded",
  on: DeliveryWindow,
  invariant: (window) => E.ge(window.priority, 0) && E.le(window.priority, 9),
})

export const NotRequester = Norn.refusal(purchasing, { code: "not_requester", status: "permission" })
export const NotDraft = Norn.refusal(purchasing, { code: "not_draft", status: "conflict" })
export const NotSubmitted = Norn.refusal(purchasing, { code: "not_submitted", status: "conflict" })
export const MissingSupplierCode = Norn.refusal(purchasing, { code: "missing_supplier_code" })
export const SupplierCurrencyMismatch = Norn.refusal(purchasing, { code: "supplier_currency_mismatch" })

export const CreateSupplier = Norn.action(purchasing, {
  id: "supplier_create",
  produces: { supplier: Supplier },
  refusal: [MissingSupplierCode],
  input: {
    id: Supplier.properties.id,
    code: Supplier.properties.code,
    label: Supplier.properties.label,
    currency: Supplier.properties.currency,
  },
  decide: (ctx) => ({
    refuse: [Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0, MissingSupplierCode)],
    write: {
      supplier: {
        id: ctx.input.id,
        code: ctx.input.code,
        label: ctx.input.label,
        currency: ctx.input.currency,
      },
    },
  }),
})

export const CreateRequest = Norn.action(purchasing, {
  id: "request_create",
  pins: { supplier: Supplier },
  produces: { request: PurchaseRequest },
  refusal: [SupplierCurrencyMismatch],
  input: {
    label: PurchaseRequest.properties.label,
    amount: PurchaseRequest.properties.amount,
    currency: PurchaseRequest.properties.currency,
  },
  decide: (ctx) => ({
    refuse: [Norn.refuseIf(ctx.input.currency !== ctx.supplier.currency, SupplierCurrencyMismatch)],
    write: {
      request: {
        label: ctx.input.label,
        amount: E.round(ctx.input.amount, 2, "half_even"),
        currency: ctx.input.currency,
        internal_note: "Limit reviewed",
        requester: ctx.actor.id,
        supplier: ctx.supplier,
        status: "draft",
      },
    },
  }),
})

export const Submit = Norn.action(purchasing, {
  id: "request_submit",
  pins: { request: PurchaseRequest },
  refusal: [NotRequester, NotDraft],
  decide: (ctx) => ({
    refuse: [
      Norn.refuseIf(ctx.actor.id !== ctx.request.requester, NotRequester),
      Norn.refuseIf(ctx.request.status !== "draft", NotDraft),
    ],
    write: { request: { status: "submitted" } },
  }),
})

export const Approve = Norn.action(purchasing, {
  id: "request_approve",
  pins: { request: PurchaseRequest },
  refusal: [NotSubmitted],
  decide: (ctx) => ({
    refuse: [Norn.refuseIf(ctx.request.status !== "submitted", NotSubmitted)],
    write: { request: { status: "approved" } },
  }),
})

export const Reject = Norn.action(purchasing, {
  id: "request_reject",
  pins: { request: PurchaseRequest },
  refusal: [NotSubmitted],
  decide: (ctx) => ({
    refuse: [Norn.refuseIf(ctx.request.status !== "submitted", NotSubmitted)],
    write: { request: { status: "rejected" } },
  }),
})

export const Acknowledge = Norn.action(purchasing, {
  id: "acknowledge",
  pins: { notice: DeliveryNotice },
  commands: [{ connector: "dispatch", operation: "create", doctype: "Acknowledgement", fields: { notice: "ids.notice" } }],
  decide: (_ctx) => ({ write: { notice: { arrived: true } } }),
})

export const RequestsPolicy = Norn.access(purchasing, {
  id: "requests",
  grants: {
    member: [CreateSupplier, CreateRequest, Submit],
    manager: [Approve, Reject, Acknowledge],
  },
  abac: {
    makerChecker: [
      { action: Approve, requesterField: "requester" },
      { action: Reject, requesterField: "requester" },
    ],
  },
  reveal: { manager: ["purchasing.internal_note"] },
})

export const requestTotals = Norn.view(purchasing, {
  id: "request_totals",
  from: PurchaseRequest,
  groupBy: ["currency"],
  select: {
    currency: (request) => request.currency,
    total: Agg.sum("amount"),
    requests: Agg.count(),
  },
  orderBy: [{ column: "currency" }],
  limit: { default: 10, max: 20 },
})
