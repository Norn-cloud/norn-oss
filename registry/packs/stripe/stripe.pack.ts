import { Schema } from "effect"
import { Norn } from "@norn/authoring"
import { Agent, Commitment, EconomicEvent } from "../rea/rea.ts"

const ChargeStatus = Schema.Literals(["succeeded", "pending", "failed"])
const PayoutStatus = Schema.Literals(["paid", "pending", "in_transit", "canceled", "failed"])
const RefundReason = Schema.Literals(["duplicate", "fraudulent", "requested_by_customer"])
const RefundStatus = Schema.Literals(["requested", "approved", "settled", "refused"])
const CommitmentStatus = Schema.Literals(["requested", "promised", "fulfilled", "cancelled", "breached"])
const EconomicAction = Schema.Literals(["transfer_ownership", "transfer_custody", "consume", "produce"])

export const Counterparty = Norn.type({
  name: "stripe.Counterparty",
  role: "thing",
  title: "Stripe counterparty",
  version: "0.1.0",
  description: "Concrete Stripe merchant account, customer, or treasury counterparty implementing core.Agent.",
  implements: [Agent],
  properties: Schema.Struct({
    id: Schema.String,
    display_name: Norn.ref("core.display_name"),
    kind: Schema.Literals(["person", "organization", "system"]),
  }),
  identity: [{ name: "primary", properties: ["id"] }],
})

export const ChargeRecord = Norn.interfaceType({
  name: "stripe.ChargeRecord",
  title: "Stripe charge observation contract",
  version: "0.1.0",
  role: "happening",
  description: "Mapping target interface for inbound Stripe Charge observations.",
  properties: Schema.Struct({
    observation_id: Schema.String,
    source_system: Schema.String,
    source_record: Schema.String,
    charge_id: Schema.String,
    amount_cents: Schema.Int,
    currency: Norn.ref("core.code"),
    status: ChargeStatus,
    customer_ref: Schema.NullOr(Schema.String),
    paid: Schema.Boolean,
  }),
})

export const ChargeObservation = Norn.type({
  name: "stripe.ChargeObservation",
  title: "Stripe charge observation",
  version: "0.1.0",
  role: "happening",
  description: "Immutable observed Stripe charge anchored to L1 core.Observation.",
  implements: ["core.Observation", ChargeRecord],
  properties: Schema.Struct({
    observation_id: Schema.String,
    source_system: Schema.String,
    source_record: Schema.String,
    phenomenon_time: Schema.NullOr(Norn.json()),
    result_time: Schema.NullOr(Schema.Int),
    knowledge_frontier: Schema.NullOr(Schema.Int),
    charge_id: Schema.String,
    amount_cents: Schema.Int,
    currency: Norn.ref("core.code"),
    status: ChargeStatus,
    customer_ref: Schema.NullOr(Schema.String),
    paid: Schema.Boolean,
  }),
  identity: [{ name: "primary", properties: ["observation_id"] }],
})

export const ChargeAmountNonNegative = Norn.law("non_negative_charge_amount", {
  on: ChargeObservation,
  must: (self) => self.amount_cents >= 0,
  because: "Observed Stripe charge amounts must be non-negative minor units.",
})

export const ChargeAmountPositiveHolds = Norn.example("positive Stripe charge amount holds", {
  of: ChargeAmountNonNegative,
  given: {
    observation_id: "obs-ch-1",
    source_system: "stripe",
    source_record: "ch_001",
    phenomenon_time: null,
    result_time: 1762084800,
    knowledge_frontier: 1,
    charge_id: "ch_001",
    amount_cents: 4200,
    currency: "USD",
    status: "succeeded",
    customer_ref: "cus_001",
    paid: true,
  },
  expect: "holds",
})

export const ChargeAmountNegativeViolated = Norn.example("negative Stripe charge amount is refused", {
  of: ChargeAmountNonNegative,
  given: {
    observation_id: "obs-ch-bad",
    source_system: "stripe",
    source_record: "ch_bad",
    phenomenon_time: null,
    result_time: 1762084800,
    knowledge_frontier: 1,
    charge_id: "ch_bad",
    amount_cents: -500,
    currency: "USD",
    status: "failed",
    customer_ref: "cus_001",
    paid: false,
  },
  expect: "violated",
})

export const PayoutEvent = Norn.type({
  name: "stripe.PayoutEvent",
  title: "Stripe payout event",
  version: "0.1.0",
  role: "happening",
  description: "Posted Stripe payout anchored to L2 REA core.EconomicEvent.",
  implements: [EconomicEvent],
  properties: Schema.Struct({
    payout_id: Schema.String,
    action: EconomicAction,
    occurred_at: Norn.ref("iso8601.timestamp"),
    quantity: Norn.ref("core.quantity", { additivity: { kind: "additive" }, unitSource: ["unit", "currency"] }),
    unit: Schema.NullOr(Norn.ref("ucum.unit_code")),
    currency: Schema.NullOr(Norn.ref("core.code")),
    destination_account: Schema.String,
    arrival_date: Norn.ref("iso8601.date"),
    payout_status: PayoutStatus,
  }),
  identity: [{ name: "primary", properties: ["payout_id"] }],
  links: [
    { id: "provider", target: "core.Agent", cardinality: { to: "one", from: "many", required: true } },
    { id: "receiver", target: "core.Agent", cardinality: { to: "one", from: "many", required: true } },
    { id: "resource", target: "core.Resource", cardinality: { to: "one", from: "many", required: true } },
    { id: "fulfils", target: "core.Commitment", cardinality: { to: "one", from: "many" } },
    { id: "reverses", target: "core.EconomicEvent", cardinality: { to: "one", from: "one" } },
  ],
})

export const RefundRequest = Norn.type({
  name: "stripe.RefundRequest",
  title: "Stripe refund request",
  version: "0.1.0",
  role: "happening",
  description: "Governed Stripe refund commitment anchored to L2 REA core.Commitment.",
  implements: [Commitment],
  properties: Schema.Struct({
    refund_request_id: Schema.String,
    charge_id: Schema.String,
    reason: RefundReason,
    refund_status: RefundStatus,
    status: CommitmentStatus,
    due_at: Norn.ref("iso8601.timestamp"),
    quantity: Norn.ref("core.quantity", { additivity: { kind: "additive" }, unitSource: ["unit", "currency"] }),
    unit: Schema.NullOr(Norn.ref("ucum.unit_code")),
    currency: Schema.NullOr(Norn.ref("iso4217.currency_code")),
    amount_cents: Schema.Int,
    requester_id: Schema.String,
    approver_id: Schema.NullOr(Schema.String),
  }),
  defaults: { refund_status: "requested", status: "requested" },
  identity: [{ name: "primary", properties: ["refund_request_id"] }],
  links: [
    { id: "provider", target: Counterparty, cardinality: { to: "one", from: "many", required: true } },
    { id: "receiver", target: Counterparty, cardinality: { to: "one", from: "many", required: true } },
    { id: "resource", target: "core.Resource", cardinality: { to: "one", from: "many" } },
  ],
  lifecycles: [
    {
      property: "refund_status",
      description: "Refund authorization and settlement lifecycle: requested -> approved -> settled | refused.",
      initial: ["requested"],
      terminal: ["settled", "refused"],
      immutable: ["settled", "refused"],
      transitions: [
        { id: "approve", from: ["requested"], to: "approved" },
        { id: "settle", from: ["approved"], to: "settled" },
        { id: "refuse", from: ["requested", "approved"], to: "refused" },
      ],
      endings: {
        settled: "completed",
        refused: "cancelled",
      },
    },
  ],
})

export const RefundConservationLaw = Norn.law("positive_refund_and_distinct_approver", {
  on: RefundRequest,
  must: (self) => self.amount_cents > 0 && (self.approver_id === null || self.approver_id !== self.requester_id),
  because: "Refund requests must have strictly positive minor units and enforce separation of duties.",
})

export const StripeConnector = Norn.connector({
  id: "stripe.connector",
  title: "Stripe bi-directional connector",
  version: "0.1.0",
  auth: {
    kind: "api_key",
    authId: "stripe_secret_key",
    placement: "header",
    name: "Authorization",
    secretRef: "secrets.stripe.api_key",
    prefix: "Bearer ",
  },
  resources: [
    {
      kind: "cursor",
      resourceId: "charges",
      endpoint: "/v1/charges",
      cursorParam: "starting_after",
      nextCursorPath: "/data/0/id",
      itemsPath: "/data",
      missingItemsIsEmpty: true,
    },
    {
      kind: "cursor",
      resourceId: "payouts",
      endpoint: "/v1/payouts",
      cursorParam: "starting_after",
      nextCursorPath: "/data/0/id",
      itemsPath: "/data",
      missingItemsIsEmpty: true,
    },
  ],
  mappings: [
    { kind: "external_id", resourceId: "charges", sourcePath: "/id", targetObjectKind: "stripe.ChargeObservation", externalSource: "stripe" },
    { kind: "field", resourceId: "charges", sourcePath: "/amount", targetObjectKind: "stripe.ChargeObservation", targetField: "amount_cents" },
    { kind: "external_id", resourceId: "payouts", sourcePath: "/id", targetObjectKind: "stripe.PayoutEvent", externalSource: "stripe" },
  ],
  cursor: { cursorId: "stripe_charges_cursor", resourceId: "charges", storageKey: "stripe.charges.cursor" },
  deadLetterPolicy: { maxFailures: 3, route: "ledger" },
  poll: {
    feeds: [
      { resourceId: "charges", recordKeyPath: "/id" },
      { resourceId: "payouts", recordKeyPath: "/id" },
    ],
  },
  pull: {
    source: "stripe",
    pipeline: "norn-stripe-pull/3",
    feeds: [
      {
        dataset: "Charge",
        request: { method: "GET", path: "/v1/charges", query: { limit: "{{size}}", starting_after: "{{cursor}}", "created[gte]": "{{version}}" } },
        itemsPath: "/data",
        paging: { kind: "last_item", size: 100, cursorPath: "/id", hasNextPath: "/has_more" },
        idPath: "/id",
        versionPath: "content:/created",
        versionKind: "uint64",
        initial: { version: "0", id: null },
        fields: { id: "/id", amount: "/amount", currency: "/currency", status: "/status", customer: "/customer", paid: "/paid", created: "/created" },
      },
      {
        dataset: "ChargeRevisit",
        request: { method: "GET", path: "/v1/charges", query: { limit: "{{size}}", starting_after: "{{cursor}}" } },
        itemsPath: "/data",
        paging: { kind: "last_item", size: 100, cursorPath: "/id", hasNextPath: "/has_more" },
        idPath: "/id",
        versionPath: "content:/created",
        versionKind: "uint64",
        initial: { version: "0", id: null },
        fields: { id: "/id", amount: "/amount", currency: "/currency", status: "/status", customer: "/customer", paid: "/paid", created: "/created" },
      },
    ],
  },
})

export const StripeSource = Norn.sourceSchema({
  id: "stripe.source",
  title: "Stripe REST API v1 observed schema",
  version: "0.1.0",
  source: { system: "stripe", instance: "emulate", version: "2026-10" },
  observedAt: "2026-11-04T00:00:00Z",
  adapter: { name: "norn-stripe-pull", version: "1" },
  rawMetadata: { uri: "registry/packs/stripe/synthetic.json", sha256: "a76e2c8ce6dedcf7354da74e8d1648b48c822c9c866d09402234eb6e180f8fe9" },
  datasets: [
    { id: "Charge", nativeName: "charges", kind: "document" },
    { id: "ChargeRevisit", nativeName: "charges", kind: "document" },
  ],
  fields: [
    { dataset: "Charge", name: "id", ordinal: 0, nativeType: "string", typeCandidate: { type: "string", origin: "declared" }, required: true },
    { dataset: "Charge", name: "amount", ordinal: 1, nativeType: "integer", typeCandidate: { type: "integer", origin: "declared" }, required: true },
    { dataset: "Charge", name: "currency", ordinal: 2, nativeType: "string", typeCandidate: { type: "string", origin: "declared" }, required: true },
    { dataset: "Charge", name: "status", ordinal: 3, nativeType: "string", typeCandidate: { type: "string", origin: "declared" }, required: true },
    { dataset: "Charge", name: "customer", ordinal: 4, nativeType: "string", typeCandidate: { type: "string", origin: "declared" }, required: false },
    { dataset: "Charge", name: "paid", ordinal: 5, nativeType: "boolean", typeCandidate: { type: "boolean", origin: "declared" }, required: true },
    { dataset: "Charge", name: "created", ordinal: 6, nativeType: "integer", typeCandidate: { type: "integer", origin: "declared" }, required: false },
    { dataset: "ChargeRevisit", name: "id", ordinal: 0, nativeType: "string", typeCandidate: { type: "string", origin: "declared" }, required: true },
    { dataset: "ChargeRevisit", name: "amount", ordinal: 1, nativeType: "integer", typeCandidate: { type: "integer", origin: "declared" }, required: true },
    { dataset: "ChargeRevisit", name: "currency", ordinal: 2, nativeType: "string", typeCandidate: { type: "string", origin: "declared" }, required: true },
    { dataset: "ChargeRevisit", name: "status", ordinal: 3, nativeType: "string", typeCandidate: { type: "string", origin: "declared" }, required: true },
    { dataset: "ChargeRevisit", name: "customer", ordinal: 4, nativeType: "string", typeCandidate: { type: "string", origin: "declared" }, required: false },
    { dataset: "ChargeRevisit", name: "paid", ordinal: 5, nativeType: "boolean", typeCandidate: { type: "boolean", origin: "declared" }, required: true },
    { dataset: "ChargeRevisit", name: "created", ordinal: 6, nativeType: "integer", typeCandidate: { type: "integer", origin: "declared" }, required: false },
  ],
  constraints: [
    { id: "charge_pk", kind: "primary_key", dataset: "Charge", fields: ["id"], origin: "declared" },
    { id: "charge_revisit_pk", kind: "primary_key", dataset: "ChargeRevisit", fields: ["id"], origin: "declared" },
  ],
})

const ChargeRow = Schema.Struct({
  id: Schema.String,
  amount: Schema.Int,
  currency: Schema.String,
  status: Schema.String,
  customer: Schema.NullOr(Schema.String),
  paid: Schema.Boolean,
  created: Schema.NullOr(Schema.Int),
})

export const StripeMapping = Norn.mapping({
  id: "stripe.charges.mapping",
  title: "Stripe charges to L1 core.Observation",
  version: "0.1.0",
  source: StripeSource,
  sourceContract: { kind: "generic" },
  interfaces: [ChargeRecord],
  maps: [
    {
      id: "charge",
      source: { dataset: "Charge" },
      target: { type: ChargeObservation, interface: ChargeRecord },
      subject: Norn.expression(ChargeRow, (input) => input.id),
      sourceRecord: Norn.expression(ChargeRow, (input) => input.id),
      properties: [
        { property: "observation_id", value: Norn.expression(ChargeRow, (input) => input.id) },
        { property: "source_system", value: Norn.expression(ChargeRow, () => "stripe") },
        { property: "source_record", value: Norn.expression(ChargeRow, (input) => input.id) },
        { property: "charge_id", value: Norn.expression(ChargeRow, (input) => input.id) },
        { property: "amount_cents", value: Norn.expression(ChargeRow, (input) => input.amount) },
        { property: "currency", value: Norn.expression(ChargeRow, (input) => input.currency) },
        { property: "status", value: Norn.expression(ChargeRow, (input) => input.status) },
        { property: "customer_ref", value: Norn.expression(ChargeRow, (input) => input.customer) },
        { property: "paid", value: Norn.expression(ChargeRow, (input) => input.paid) },
        { property: "result_time", value: Norn.expression(ChargeRow, (input) => input.created) },
      ],
      gaps: [
        { member: "phenomenon_time", reason: "not_in_source", note: "Stripe charge JSON emits unix integer created rather than an interval object." },
        { member: "knowledge_frontier", reason: "derived_elsewhere", note: "Assigned by the local cell ledger upon commit." },
      ],
    },
    {
      id: "charge_revisit",
      source: { dataset: "ChargeRevisit" },
      target: { type: ChargeObservation, interface: ChargeRecord },
      subject: Norn.expression(ChargeRow, (input) => input.id),
      sourceRecord: Norn.expression(ChargeRow, (input) => input.id),
      properties: [
        { property: "observation_id", value: Norn.expression(ChargeRow, (input) => input.id) },
        { property: "source_system", value: Norn.expression(ChargeRow, () => "stripe") },
        { property: "source_record", value: Norn.expression(ChargeRow, (input) => input.id) },
        { property: "charge_id", value: Norn.expression(ChargeRow, (input) => input.id) },
        { property: "amount_cents", value: Norn.expression(ChargeRow, (input) => input.amount) },
        { property: "currency", value: Norn.expression(ChargeRow, (input) => input.currency) },
        { property: "status", value: Norn.expression(ChargeRow, (input) => input.status) },
        { property: "customer_ref", value: Norn.expression(ChargeRow, (input) => input.customer) },
        { property: "paid", value: Norn.expression(ChargeRow, (input) => input.paid) },
        { property: "result_time", value: Norn.expression(ChargeRow, (input) => input.created) },
      ],
      gaps: [
        { member: "phenomenon_time", reason: "not_in_source", note: "Stripe charge JSON emits unix integer created rather than an interval object." },
        { member: "knowledge_frontier", reason: "derived_elsewhere", note: "Assigned by the local cell ledger upon commit." },
      ],
    },
  ],
})

const RequestRefundInput = Schema.Struct({
  refund_request_id: Schema.String,
  charge_id: Schema.String,
  reason: RefundReason,
  due_at: Norn.ref("iso8601.timestamp"),
  quantity: Norn.ref("core.quantity"),
  unit: Schema.NullOr(Norn.ref("ucum.unit_code")),
  currency: Schema.NullOr(Norn.ref("iso4217.currency_code")),
  amount_cents: Schema.Int,
  requester_id: Schema.String,
  approver_id: Schema.NullOr(Schema.String),
  provider_id: Schema.String,
  receiver_id: Schema.String,
})

const ApproveRefundInput = Schema.Struct({
  refund_request_id: Schema.String,
  requester_id: Schema.String,
  approver_id: Schema.String,
})

const IssueRefundInput = Schema.Struct({
  refund_request_id: Schema.String,
  charge_id: Schema.String,
  amount_cents: Schema.Int,
  reason: Schema.String,
})

const RefuseRefundInput = Schema.Struct({
  refund_request_id: Schema.String,
})

const InitiatePayoutInput = Schema.Struct({
  payout_id: Schema.String,
  amount_cents: Schema.Int,
  currency: Norn.ref("core.code"),
  destination_account: Schema.String,
})

export const RequestRefund = Norn.action({
  id: "stripe.refund.request",
  title: "Request Stripe refund",
  version: "0.1.0",
  scopeRequired: ["orgId", "environmentId"],
  idempotent: true,
  ledgered: true,
  input: RequestRefundInput,
  output: Schema.Struct({ refund_request_id: Schema.String }),
  preconditions: [
    Norn.expression(
      Schema.Struct({ input: RequestRefundInput }),
      (ctx) => ctx.input.amount_cents > 0 && (ctx.input.approver_id === null || ctx.input.approver_id !== ctx.input.requester_id),
      { root: "context" },
    ),
  ],
  slice: [
    { name: "provider", type: Counterparty, key: { property: { from: "input", property: "provider_id" } } },
    { name: "receiver", type: Counterparty, key: { property: { from: "input", property: "receiver_id" } } },
  ],
  createLinks: [
    { link: "provider", targetType: Counterparty, targetIdField: "provider_id" },
    { link: "receiver", targetType: Counterparty, targetIdField: "receiver_id" },
  ],
  writes: [{ type: RefundRequest, change: "created" }],
  effect: { kind: "upsert_input_object", type: RefundRequest, objectIdField: "refund_request_id", writeMode: { kind: "create_only" } },
  access: { artifactId: "stripe.access.policy", version: "0.1.0" },
})

export const ApproveRefund = Norn.action({
  id: "stripe.refund.approve",
  title: "Approve Stripe refund request",
  version: "0.1.0",
  scopeRequired: ["orgId", "environmentId"],
  idempotent: true,
  ledgered: true,
  input: ApproveRefundInput,
  output: Schema.Struct({ refund_request_id: Schema.String }),
  preconditions: [
    Norn.expression(
      Schema.Struct({ input: ApproveRefundInput }),
      (ctx) => ctx.input.approver_id !== ctx.input.requester_id,
      { root: "context" },
    ),
  ],
  writes: [{ type: RefundRequest, change: "modified" }],
  effect: { kind: "fire_transition", type: RefundRequest, objectIdField: "refund_request_id", lifecycle: "refund_status", transition: "approve" },
  access: { artifactId: "stripe.access.policy", version: "0.1.0" },
})

export const IssueRefund = Norn.action({
  id: "stripe.refund.issue",
  title: "Settle approved refund via POST /v1/refunds",
  version: "0.1.0",
  scopeRequired: ["orgId", "environmentId"],
  idempotent: true,
  ledgered: true,
  input: IssueRefundInput,
  output: Schema.Struct({ refund_request_id: Schema.String }),
  preconditions: [
    Norn.expression(
      Schema.Struct({ input: IssueRefundInput }),
      (ctx) => ctx.input.amount_cents > 0 && ctx.input.charge_id !== "",
      { root: "context" },
    ),
  ],
  commands: [
    {
      connector: "stripe.connector",
      operation: "create",
      doctype: "Refund",
      fields: {
        charge: Norn.expression(Schema.Struct({ input: IssueRefundInput }), (ctx) => ctx.input.charge_id, { root: "context" }),
        amount: Norn.expression(Schema.Struct({ input: IssueRefundInput }), (ctx) => ctx.input.amount_cents, { root: "context" }),
        reason: Norn.expression(Schema.Struct({ input: IssueRefundInput }), (ctx) => ctx.input.reason, { root: "context" }),
      },
    },
  ],
  writes: [{ type: RefundRequest, change: "modified" }],
  effect: { kind: "fire_transition", type: RefundRequest, objectIdField: "refund_request_id", lifecycle: "refund_status", transition: "settle" },
  access: { artifactId: "stripe.access.policy", version: "0.1.0" },
})

export const RefuseRefund = Norn.action({
  id: "stripe.refund.refuse",
  title: "Refuse Stripe refund request",
  version: "0.1.0",
  scopeRequired: ["orgId", "environmentId"],
  idempotent: true,
  ledgered: true,
  input: RefuseRefundInput,
  output: Schema.Struct({ refund_request_id: Schema.String }),
  writes: [{ type: RefundRequest, change: "modified" }],
  effect: { kind: "fire_transition", type: RefundRequest, objectIdField: "refund_request_id", lifecycle: "refund_status", transition: "refuse" },
  access: { artifactId: "stripe.access.policy", version: "0.1.0" },
})

export const InitiatePayout = Norn.action({
  id: "stripe.payout.initiate",
  title: "Initiate Stripe payout via POST /v1/payouts",
  version: "0.1.0",
  scopeRequired: ["orgId", "environmentId"],
  idempotent: true,
  ledgered: true,
  input: InitiatePayoutInput,
  output: Schema.Struct({ payout_id: Schema.String }),
  preconditions: [
    Norn.expression(
      Schema.Struct({ input: InitiatePayoutInput }),
      (ctx) => ctx.input.amount_cents > 0 && ctx.input.destination_account !== "",
      { root: "context" },
    ),
  ],
  commands: [
    {
      connector: "stripe.connector",
      operation: "create",
      doctype: "Payout",
      fields: {
        amount: Norn.expression(Schema.Struct({ input: InitiatePayoutInput }), (ctx) => ctx.input.amount_cents, { root: "context" }),
        currency: Norn.expression(Schema.Struct({ input: InitiatePayoutInput }), (ctx) => ctx.input.currency, { root: "context" }),
        destination: Norn.expression(Schema.Struct({ input: InitiatePayoutInput }), (ctx) => ctx.input.destination_account, { root: "context" }),
      },
    },
  ],
  writes: [],
  access: { artifactId: "stripe.access.policy", version: "0.1.0" },
})

export const StripeAccess = Norn.access({
  id: "stripe.access",
  title: "Stripe treasury and refund authorization policy",
  version: "0.1.0",
  rules: [
    {
      ruleId: "refund_steward",
      actions: ["norn.read", RequestRefund, ApproveRefund, IssueRefund, RefuseRefund],
      resourceType: RefundRequest,
      scope: { dimensions: ["org", "environment"] },
      allOf: [{ role: { anyOf: ["TreasuryApprover", "FinanceAdmin", "admin", "owner"] } }],
    },
    {
      ruleId: "payout_operator",
      actions: ["norn.read", InitiatePayout],
      resourceType: PayoutEvent,
      scope: { dimensions: ["org", "environment"] },
      allOf: [{ role: { anyOf: ["TreasuryApprover", "admin", "owner"] } }],
    },
  ],
})
