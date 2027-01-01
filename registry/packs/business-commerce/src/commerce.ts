import { Norn } from "@norn/authoring"
import { Schema } from "effect"

const version = "1.0.0"
const scope = ["orgId", "environmentId"] as const
const policyScope = { dimensions: ["org", "environment"] } as const
const access = { artifactId: "commerce.access.policy", version }
const Id = Schema.Struct({ id: Schema.String })
const Empty = Schema.Struct({})
const Decimal = Norn.decimal(6)
const Code = Norn.ref("core.code")
const Quantity = Norn.ref("core.quantity")
const Unit = Schema.NullOr(Norn.ref("ucum.unit_code"))
const Currency = Schema.NullOr(Code)
const Timestamp = Norn.ref("iso8601.timestamp")
const ValuationMethod = Schema.NullOr(Schema.Literals(["fifo", "moving_average"]))
const orderStatuses = ["requested", "promised", "fulfilled", "cancelled", "breached"] as const
const shipmentStatuses = ["draft", "dispatched", "delivered", "reversed"] as const
const assetStatuses = ["available", "reserved", "in_custody", "consumed", "retired"] as const
const approvalScopes = ["order", "return", "prepayment", "liquidity", "replenishment", "repair_quote"] as const
const approvalDecisions = ["pending", "approved", "rejected"] as const
const productKinds = ["good", "service", "bundle", "raw_material"] as const
const orderKinds = ["sales", "purchase", "service", "return"] as const
const shipmentKinds = [
  "outbound", "inbound", "return", "transfer", "custody_in", "custody_out", "production_consume", "production_produce",
] as const
const eventActions = ["transfer_ownership", "transfer_custody", "consume", "produce"] as const
const required = { to: "one", from: "many", required: true } as const
const optional = { to: "one", from: "many" } as const
const PartyPin = { artifactId: "directory.Party.entity", version, kind: "entity" } as const
const FacilityPin = { artifactId: "directory.Facility.entity", version, kind: "entity" } as const
const AgreementPin = { artifactId: "directory.Agreement.entity", version, kind: "entity" } as const
const CurrencyPin = { artifactId: "std.value_types.entity", version: "0.2.0", kind: "entity" } as const

export const ProductKind = Norn.vocabulary({
  name: "commerce.product_kind", title: "Product kind", version, values: productKinds,
})
export const OrderKind = Norn.vocabulary({
  name: "commerce.order_kind", title: "Order kind", version, values: orderKinds,
})
export const ShipmentKind = Norn.vocabulary({
  name: "commerce.shipment_kind", title: "Shipment kind", version, values: shipmentKinds,
})

const ProductFields = Schema.Struct({
  id: Schema.String, resource_code: Code, title: Schema.String,
  product_kind: Norn.ref("commerce.product_kind"), taxonomy_code: Code,
  quantity: Quantity, unit: Unit, currency: Currency, valuation_method: ValuationMethod,
  active: Schema.Boolean,
})
export const Product = Norn.type({
  name: "commerce.Product", title: "Catalog product", version, implements: ["core.Resource"],
  properties: ProductFields, defaults: { active: true },
  identity: [{ name: "primary", properties: ["id"] }, { name: "resource_code", properties: ["resource_code"] }],
  dependencies: [PartyPin],
  links: [
    { id: "owner", target: "directory.Party", cardinality: optional },
    { id: "custodian", target: "directory.Party", cardinality: optional },
  ],
})

const AssetFields = Schema.Struct({
  id: Schema.String, resource_code: Code, product_id: Schema.String, facility_id: Schema.String,
  owner_id: Schema.String, custodian_id: Schema.String, serial_or_lot: Schema.String,
  customer_custody: Schema.Boolean, quantity: Quantity, unit: Unit, currency: Currency,
  valuation_method: ValuationMethod, asset_status: Schema.Literals(assetStatuses),
})
export const Asset = Norn.type({
  name: "commerce.Asset", title: "Inventory or custody asset", version, implements: ["core.HoldableResource"],
  properties: AssetFields, defaults: { asset_status: "available" },
  identity: [{ name: "primary", properties: ["id"] }, { name: "product_serial_lot", properties: ["product_id", "serial_or_lot"] }],
  dependencies: [PartyPin, FacilityPin],
  links: [
    { id: "holds", target: "core.Hold", cardinality: { to: "many", from: "one" } },
    { id: "owner", target: "directory.Party", cardinality: required },
    { id: "custodian", target: "directory.Party", cardinality: required },
    { id: "product", target: Product, cardinality: required },
    { id: "facility", target: "directory.Facility", cardinality: required },
  ],
  lifecycles: [{
    property: "asset_status", initial: ["available"], terminal: ["consumed", "retired"], immutable: ["consumed", "retired"],
    transitions: [
      { id: "reserve", from: ["available"], to: "reserved" },
      { id: "release", from: ["reserved"], to: "available" },
      { id: "custody_in", from: ["available"], to: "in_custody" },
      { id: "custody_out", from: ["in_custody"], to: "available" },
      { id: "consume", from: ["reserved"], to: "consumed" },
      { id: "retire", from: ["available"], to: "retired" },
    ],
  }],
})

const OrderFields = Schema.Struct({
  id: Schema.String, order_no: Code, order_kind: Norn.ref("commerce.order_kind"),
  facility_id: Schema.String, provider_id: Schema.String, receiver_id: Schema.String, product_id: Schema.String,
  status: Schema.Literals(orderStatuses), phase: Schema.Literals(["draft", "open", "closed"]),
  due_at: Timestamp, quantity: Quantity, unit: Unit, currency: Schema.NullOr(Norn.ref("iso4217.currency_code")),
  total_amount: Decimal, price_currency: Norn.ref("iso4217.currency_code"),
  agreement_id: Schema.NullOr(Schema.String), prepared_by: Schema.String,
})
export const Order = Norn.type({
  name: "commerce.Order", title: "Commercial order", version, implements: ["core.Commitment"], consumption: "affine",
  properties: OrderFields, protected: ["prepared_by"],
  defaults: { status: "requested", phase: "draft" },
  identity: [{ name: "primary", properties: ["id"] }, { name: "order_no", properties: ["order_no"] }],
  dependencies: [PartyPin, FacilityPin, AgreementPin, CurrencyPin],
  links: [
    { id: "provider", target: "directory.Party", cardinality: required },
    { id: "receiver", target: "directory.Party", cardinality: required },
    { id: "resource", target: Product, cardinality: required },
    { id: "facility", target: "directory.Facility", cardinality: required },
    { id: "agreement", target: "directory.Agreement", cardinality: optional },
  ],
  lifecycles: [{
    property: "phase", initial: ["draft"], terminal: ["closed"], endings: { closed: "completed" },
    transitions: [
      { id: "open", from: ["draft"], to: "open" },
      { id: "close", from: ["draft", "open"], to: "closed" },
    ],
  }],
})

const LineFields = Schema.Struct({
  id: Schema.String, order_id: Schema.String, line_no: Schema.Int, product_id: Schema.String,
  provider_id: Schema.String, receiver_id: Schema.String, status: Schema.Literals(orderStatuses),
  due_at: Timestamp, quantity: Quantity, unit: Unit, currency: Schema.NullOr(Norn.ref("iso4217.currency_code")),
  unit_price: Decimal, price_currency: Norn.ref("iso4217.currency_code"),
})
export const OrderLine = Norn.type({
  name: "commerce.OrderLine", title: "Order line", version, implements: ["core.Commitment"],
  properties: LineFields, defaults: { status: "requested" },
  identity: [{ name: "primary", properties: ["id"] }, { name: "order_line", properties: ["order_id", "line_no"] }],
  dependencies: [PartyPin, CurrencyPin],
  links: [
    { id: "order", target: Order, cardinality: required },
    { id: "provider", target: "directory.Party", cardinality: required },
    { id: "receiver", target: "directory.Party", cardinality: required },
    { id: "resource", target: Product, cardinality: required },
  ],
})

const ShipmentFields = Schema.Struct({
  id: Schema.String, shipment_no: Code, shipment_kind: Norn.ref("commerce.shipment_kind"),
  order_id: Schema.NullOr(Schema.String), facility_id: Schema.String, asset_id: Schema.String,
  provider_id: Schema.String, receiver_id: Schema.String, action: Schema.Literals(eventActions),
  occurred_at: Timestamp, quantity: Quantity, unit: Unit, currency: Currency,
  is_reversal: Schema.Boolean, status: Schema.Literals(shipmentStatuses),
})
export const Shipment = Norn.type({
  name: "commerce.Shipment", title: "Shipment and custody event", version,
  implements: ["core.EconomicEvent", "core.ReversibleEvent"], consumption: "affine",
  properties: ShipmentFields,
  defaults: { status: "draft", is_reversal: false },
  identity: [{ name: "primary", properties: ["id"] }, { name: "shipment_no", properties: ["shipment_no"] }],
  dependencies: [PartyPin, FacilityPin],
  links: [
    { id: "provider", target: "directory.Party", cardinality: required },
    { id: "receiver", target: "directory.Party", cardinality: required },
    { id: "resource", target: Asset, cardinality: required },
    { id: "facility", target: "directory.Facility", cardinality: required },
    { id: "fulfils", target: Order, cardinality: optional },
    { id: "reverses", target: "commerce.Shipment", cardinality: { to: "one", from: "one" } },
  ],
  lifecycles: [{
    property: "status", initial: ["draft", "delivered"], terminal: ["reversed"], endings: { reversed: "cancelled" },
    transitions: [
      { id: "dispatch", from: ["draft"], to: "dispatched" },
      { id: "deliver", from: ["dispatched"], to: "delivered" },
      { id: "reverse", from: ["delivered"], to: "reversed" },
    ],
  }],
})

const ApprovalFields = Schema.Struct({
  id: Schema.String, approval_scope: Schema.Literals(approvalScopes), subject_ref: Schema.String,
  facility_id: Schema.String, requester_principal: Schema.String, approver_principal: Schema.String,
  decision: Schema.Literals(approvalDecisions), rationale: Schema.NullOr(Schema.String),
  amount: Decimal, currency: Norn.ref("iso4217.currency_code"),
})
export const CommitmentApproval = Norn.type({
  name: "commerce.CommitmentApproval", title: "Commitment approval", version, extends: "gov.Approval",
  consumption: "affine", properties: ApprovalFields, protected: ["requester_principal"],
  defaults: { approver_principal: "", decision: "pending" },
  identity: [{ name: "scope_subject", properties: ["facility_id", "approval_scope", "subject_ref"] }],
  dependencies: [FacilityPin, CurrencyPin],
  links: [{ id: "facility", target: "directory.Facility", cardinality: required }],
  lifecycles: [{
    property: "decision", initial: ["pending"], terminal: ["approved", "rejected"], immutable: ["approved", "rejected"],
    endings: { approved: "completed", rejected: "cancelled" },
    transitions: [
      { id: "approve", from: ["pending"], to: "approved" },
      { id: "reject", from: ["pending"], to: "rejected" },
    ],
  }],
})

const ProductRead = Schema.Struct({ active: Schema.Boolean, unit: Schema.NullOr(Schema.String) })
const AssetRead = Schema.Struct({
  id: Schema.String, resource_code: Schema.String, facility_id: Schema.String, product_id: Schema.String,
  owner_id: Schema.String, custodian_id: Schema.String, customer_custody: Schema.Boolean, serial_or_lot: Schema.String,
  quantity: Decimal, unit: Schema.NullOr(Schema.String), currency: Schema.NullOr(Schema.String),
  valuation_method: ValuationMethod, asset_status: Schema.Literals(assetStatuses),
})
const LineRead = Schema.Struct({
  order_id: Schema.String, product_id: Schema.String, quantity: Decimal, unit: Schema.NullOr(Schema.String),
})
const OrderRead = Schema.Struct({
  id: Schema.String, order_no: Schema.String, order_kind: Schema.Literals(orderKinds), facility_id: Schema.String,
  provider_id: Schema.String, receiver_id: Schema.String, product_id: Schema.String, status: Schema.Literals(orderStatuses),
  phase: Schema.Literals(["draft", "open", "closed"]), due_at: Norn.timestamp("utc"), quantity: Decimal,
  unit: Schema.NullOr(Schema.String), currency: Schema.NullOr(Schema.String), price_currency: Schema.String, total_amount: Decimal,
  agreement_id: Schema.NullOr(Schema.String), prepared_by: Schema.String,
})
const ShipmentRead = Schema.Struct({
  id: Schema.String, shipment_no: Schema.String, shipment_kind: Schema.Literals(shipmentKinds), order_id: Schema.NullOr(Schema.String),
  facility_id: Schema.String, asset_id: Schema.String, provider_id: Schema.String, receiver_id: Schema.String,
  action: Schema.Literals(eventActions), occurred_at: Norn.timestamp("utc"), quantity: Decimal,
  unit: Schema.NullOr(Schema.String), currency: Schema.NullOr(Schema.String),
  is_reversal: Schema.Boolean, status: Schema.Literals(shipmentStatuses),
})
const ApprovalRead = Schema.Struct({
  id: Schema.String, subject_ref: Schema.String, facility_id: Schema.String, requester_principal: Schema.String,
  approver_principal: Schema.String, rationale: Schema.NullOr(Schema.String),
  decision: Schema.Literals(approvalDecisions), approval_scope: Schema.Literals(approvalScopes),
  amount: Decimal, currency: Schema.String,
})
const FacilityRead = Schema.Struct({
  id: Schema.String, site_code: Schema.String, facility_code: Schema.String, display_name: Schema.String,
  facility_kind: Schema.String, org_unit_id: Schema.String, active: Schema.Boolean,
  gln: Schema.NullOr(Schema.String), unlocode: Schema.NullOr(Schema.String),
  latitude: Schema.NullOr(Decimal), longitude: Schema.NullOr(Decimal),
  altitude_m: Schema.NullOr(Norn.decimal(3)), accuracy_m: Schema.NullOr(Norn.decimal(3)),
  shape: Schema.NullOr(Schema.String), h3_cell: Schema.NullOr(Schema.String),
})
const PartyRead = Schema.Struct({
  id: Schema.String, party_code: Schema.String, display_name: Schema.String, kind: Schema.String,
  org_unit_id: Schema.NullOr(Schema.String), active: Schema.Boolean,
})

export const OrderLifecycle = Norn.law("coordinated_lifecycle", {
  on: Order,
  must: order =>
    (order.status === "requested" && order.phase === "draft") ||
    (order.status === "promised" && order.phase === "open") ||
    ((order.status === "fulfilled" || order.status === "cancelled" || order.status === "breached") && order.phase === "closed"),
  because: "The commercial phase and the inherited commitment status move atomically.",
})

const ProductInput = Schema.Struct({
  id: Schema.String, resource_code: Schema.String, title: Schema.String, product_kind: Schema.Literals(productKinds),
  taxonomy_code: Schema.String, quantity: Decimal, unit: Schema.String, valuation_method: ValuationMethod,
})
export const RegisterProduct = Norn.action({
  version, scopeRequired: scope, access, idempotent: true, ledgered: true,
  id: "commerce.product.register", title: "Register a catalog product", input: ProductInput, output: Id,
  preconditions: [Norn.expression(Schema.Struct({ input: ProductInput }), ctx =>
    ctx.input.title.trim() !== "" && ctx.input.taxonomy_code.trim() !== "" && ctx.input.quantity >= 0)],
  effect: { kind: "upsert_input_object", type: Product, objectIdField: "id", writeMode: { kind: "create_only" } },
  writes: [{ type: Product, change: "created" }],
})

const AssetInput = Schema.Struct({
  id: Schema.String, resource_code: Schema.String, product_id: Schema.String, facility_id: Schema.String,
  owner_id: Schema.String, custodian_id: Schema.String, serial_or_lot: Schema.String, customer_custody: Schema.Boolean,
  quantity: Decimal, unit: Schema.String, valuation_method: ValuationMethod,
})
export const ReceiveAsset = Norn.action({
  version, scopeRequired: scope, access, idempotent: true, ledgered: true,
  id: "commerce.asset.receive", title: "Register a serialized asset or lot", input: AssetInput, output: Id,
  dependencies: [PartyPin, FacilityPin],
  slice: [
    { name: "product", type: Product, key: { input: "product_id" } },
    { name: "facility", type: "directory.Facility", key: { input: "facility_id" } },
    { name: "owner", type: "directory.Party", key: { input: "owner_id" } },
    { name: "custodian", type: "directory.Party", key: { input: "custodian_id" } },
  ],
  preconditions: [Norn.expression(Schema.Struct({
    input: AssetInput, slice: Schema.Struct({
      product: ProductRead, facility: Schema.Struct({ active: Schema.Boolean }),
      owner: Schema.Struct({ active: Schema.Boolean }), custodian: Schema.Struct({ active: Schema.Boolean }),
    }),
  }), ctx =>
    ctx.slice.product.active && ctx.slice.facility.active && ctx.slice.owner.active && ctx.slice.custodian.active &&
    ctx.input.serial_or_lot.trim() !== "" && ctx.input.quantity > 0 && ctx.input.unit === (ctx.slice.product.unit ?? "") &&
    (!ctx.input.customer_custody || ctx.input.owner_id !== ctx.input.custodian_id), { root: "context" })],
  createLinks: [
    { link: "product", targetType: Product, targetIdField: "product_id" },
    { link: "facility", targetType: "directory.Facility", targetIdField: "facility_id" },
    { link: "owner", targetType: "directory.Party", targetIdField: "owner_id" },
    { link: "custodian", targetType: "directory.Party", targetIdField: "custodian_id" },
  ],
  effect: { kind: "upsert_input_object", type: Asset, objectIdField: "id", writeMode: { kind: "create_only" } },
  writes: [{ type: Asset, change: "created" }],
})

const ReservableAsset = Norn.expression(Schema.Struct({ slice: Schema.Struct({ asset: AssetRead }) }),
  ctx => !ctx.slice.asset.customer_custody, { root: "context" })
const ReadAsset = [{ name: "asset", type: Asset, key: { input: "id" } }] as const

export const ReserveAsset = Norn.action({
  version, scopeRequired: scope, access, idempotent: true, ledgered: true,
  id: "commerce.asset.reserve", title: "Reserve an available asset", input: Id, output: Id,
  slice: ReadAsset, preconditions: [ReservableAsset],
  effect: { kind: "fire_transition", type: Asset, objectIdField: "id", lifecycle: "asset_status", transition: "reserve" },
  writes: [{ type: Asset, change: "modified" }],
})
export const ReleaseAsset = Norn.action({
  version, scopeRequired: scope, access, idempotent: true, ledgered: true,
  id: "commerce.asset.release", title: "Release a reserved asset", input: Id, output: Id,
  slice: ReadAsset,
  effect: { kind: "fire_transition", type: Asset, objectIdField: "id", lifecycle: "asset_status", transition: "release" },
  writes: [{ type: Asset, change: "modified" }],
})
export const RetireAsset = Norn.action({
  version, scopeRequired: scope, access, idempotent: true, ledgered: true,
  id: "commerce.asset.retire", title: "Retire an available asset", input: Id, output: Id,
  slice: ReadAsset,
  effect: { kind: "fire_transition", type: Asset, objectIdField: "id", lifecycle: "asset_status", transition: "retire" },
  writes: [{ type: Asset, change: "modified" }],
})

const OrderInput = Schema.Struct({
  id: Schema.String, order_no: Schema.String, order_kind: Schema.Literals(orderKinds),
  facility_id: Schema.String, provider_id: Schema.String, receiver_id: Schema.String, product_id: Schema.String,
  due_at: Norn.timestamp("utc"), quantity: Decimal, unit: Schema.String, total_amount: Decimal,
  price_currency: Schema.String, prepared_by: Schema.String,
})
const AgreementValues = Schema.Struct({
  id: Schema.String, title: Schema.String, agreement_kind: Schema.String, committed_amount: Decimal, currency: Schema.String,
  party_id: Schema.String, counterparty_id: Schema.String, facility_id: Schema.NullOr(Schema.String), status: Schema.String,
  effective_from: Norn.date(), effective_to: Schema.NullOr(Norn.date()),
})

export const CreateOrder = Norn.action({
  version, scopeRequired: scope, access, idempotent: true, ledgered: true,
  id: "commerce.order.create", title: "Create a requested order", input: OrderInput, output: Id,
  dependencies: [PartyPin, FacilityPin, CurrencyPin], fromCaller: ["prepared_by"],
  slice: [
    { name: "provider", type: "directory.Party", key: { input: "provider_id" } },
    { name: "receiver", type: "directory.Party", key: { input: "receiver_id" } },
    { name: "product", type: Product, key: { input: "product_id" } },
    { name: "facility", type: "directory.Facility", key: { input: "facility_id" } },
  ],
  preconditions: [Norn.expression(Schema.Struct({
    input: OrderInput, slice: Schema.Struct({
      product: ProductRead, provider: Schema.Struct({ active: Schema.Boolean }),
      receiver: Schema.Struct({ active: Schema.Boolean }), facility: Schema.Struct({ active: Schema.Boolean }),
    }),
  }), ctx =>
    ctx.input.provider_id !== ctx.input.receiver_id &&
    ctx.slice.provider.active && ctx.slice.receiver.active && ctx.slice.product.active && ctx.slice.facility.active &&
    ctx.input.unit === (ctx.slice.product.unit ?? "") && ctx.input.total_amount >= 0,
    { root: "context" })],
  createLinks: [
    { link: "provider", targetType: "directory.Party", targetIdField: "provider_id" },
    { link: "receiver", targetType: "directory.Party", targetIdField: "receiver_id" },
    { link: "resource", targetType: Product, targetIdField: "product_id" },
    { link: "facility", targetType: "directory.Facility", targetIdField: "facility_id" },
  ],
  effect: { kind: "upsert_input_object", type: Order, objectIdField: "id", writeMode: { kind: "create_only" } },
  writes: [{ type: Order, change: "created" }],
})

const AgreementMatchesOrder = Norn.expression(Schema.Struct({
  slice: Schema.Struct({ order: OrderRead, agreement: AgreementValues }),
}), ctx =>
  ctx.slice.order.agreement_id === null &&
  ctx.slice.agreement.agreement_kind === "prepayment" && ctx.slice.agreement.status === "active" &&
  ctx.slice.agreement.currency === ctx.slice.order.price_currency &&
  ctx.slice.agreement.committed_amount >= ctx.slice.order.total_amount &&
  ((ctx.slice.agreement.facility_id ?? ctx.slice.order.facility_id) === ctx.slice.order.facility_id) &&
  ((ctx.slice.agreement.party_id === ctx.slice.order.provider_id && ctx.slice.agreement.counterparty_id === ctx.slice.order.receiver_id) ||
   (ctx.slice.agreement.party_id === ctx.slice.order.receiver_id && ctx.slice.agreement.counterparty_id === ctx.slice.order.provider_id)),
  { root: "context" })

const PromiseInput = Schema.Struct({ id: Schema.String, approval_id: Schema.String })
const FulfilInput = Schema.Struct({ id: Schema.String, shipment_id: Schema.String })
const LineOrderInput = Schema.Struct({ id: Schema.String, order_id: Schema.String })
const FulfilLineInput = Schema.Struct({ id: Schema.String, shipment_id: Schema.String, order_id: Schema.String, asset_id: Schema.String })
const OrderPhaseTransition = Schema.Struct({
  op: Schema.Literal("transition"), objectType: Schema.Literal("commerce.Order"), key: Schema.String,
  lifecycle: Schema.Literal("phase"), transition: Schema.Literals(["open", "close"]),
})
const OrderPhaseOutput = Schema.Struct({
  facts: Schema.Array(OrderPhaseTransition), commands: Schema.Array(Empty), timers: Schema.Array(Empty),
})
export const OpenOrder = Norn.decision({
  id: "commerce.order.open_phase", title: "Open the promised order", version, contract: "decide", scopeRequired: scope,
  input: Schema.Struct({
    slice: Schema.Struct({ order: OrderRead, approval: ApprovalRead, agreement: Schema.optionalKey(AgreementValues) }),
    event: Schema.Struct({
      input: Schema.Struct({ id: Schema.String, approval_id: Schema.String, agreement_id: Schema.optionalKey(Schema.String) }),
      actor: Schema.String, operationId: Schema.String,
    }),
  }), output: OrderPhaseOutput,
}, ctx => ({
  facts: [{ op: "transition", objectType: "commerce.Order", key: ctx.event.input.id, lifecycle: "phase", transition: "open" }],
  commands: [], timers: [],
}))
export const CloseOrder = Norn.decision({
  id: "commerce.order.close_phase", title: "Close a completed or cancelled order", version, contract: "decide", scopeRequired: scope,
  input: Schema.Struct({
    slice: Schema.Struct({ order: OrderRead, shipment: Schema.optionalKey(ShipmentRead) }),
    event: Schema.Struct({
      input: Schema.Struct({ id: Schema.String, shipment_id: Schema.optionalKey(Schema.String) }),
      actor: Schema.String, operationId: Schema.String,
    }),
  }), output: OrderPhaseOutput,
}, ctx => ({
  facts: [{ op: "transition", objectType: "commerce.Order", key: ctx.event.input.id, lifecycle: "phase", transition: "close" }],
  commands: [], timers: [],
}))
const ApprovalMatchesOrder = Norn.expression(Schema.Struct({
  slice: Schema.Struct({ order: OrderRead, approval: ApprovalRead }),
}), ctx =>
  ctx.slice.approval.decision === "approved" && ctx.slice.approval.subject_ref === ctx.slice.order.id &&
  ctx.slice.approval.requester_principal === ctx.slice.order.prepared_by &&
  ctx.slice.approval.facility_id === ctx.slice.order.facility_id && ctx.slice.approval.currency === ctx.slice.order.price_currency &&
  ctx.slice.approval.amount === ctx.slice.order.total_amount,
  { root: "context" })

export const PromiseOrder = Norn.action({
  version, scopeRequired: scope, access, idempotent: true, ledgered: true,
  id: "commerce.order.promise", title: "Promise an independently approved order", input: PromiseInput, output: Id,
  slice: [
    { name: "order", type: Order, key: { input: "id" } },
    { name: "approval", type: CommitmentApproval, key: { input: "approval_id" } },
  ],
  preconditions: [
    ApprovalMatchesOrder,
    Norn.expression(Schema.Struct({ slice: Schema.Struct({ order: OrderRead, approval: ApprovalRead }) }), ctx =>
      ctx.slice.order.agreement_id === null &&
      ctx.slice.approval.approval_scope === (ctx.slice.order.order_kind === "return" ? "return" :
        ctx.slice.order.order_kind === "service" ? "repair_quote" : "order"),
      { root: "context" }),
  ],
  effect: { kind: "fire_transition", type: Order, objectIdField: "id", lifecycle: "status", transition: "promise" },
  synchronousRule: OpenOrder,
  writes: [{ type: Order, change: "modified" }],
})

const PromisePrepaidInput = Schema.Struct({ id: Schema.String, approval_id: Schema.String, agreement_id: Schema.String })
export const PromisePrepaidOrder = Norn.action({
  version, scopeRequired: scope, access, idempotent: true, ledgered: true,
  id: "commerce.order.promise_prepaid", title: "Promise an approved order with an active prepayment agreement",
  input: PromisePrepaidInput, output: Id, dependencies: [AgreementPin],
  slice: [
    { name: "order", type: Order, key: { input: "id" } },
    { name: "approval", type: CommitmentApproval, key: { input: "approval_id" } },
    { name: "agreement", type: "directory.Agreement", key: { input: "agreement_id" } },
  ],
  preconditions: [
    ApprovalMatchesOrder, AgreementMatchesOrder,
    Norn.expression(Schema.Struct({ slice: Schema.Struct({ order: OrderRead, approval: ApprovalRead, agreement: AgreementValues }) }), ctx => ctx.slice.approval.approval_scope === "prepayment", { root: "context" }),
  ],
  createLinks: [{ link: "agreement", targetType: "directory.Agreement", targetIdField: "agreement_id" }],
  effect: {
    kind: "fire_transition", type: Order, objectIdField: "id", lifecycle: "status", transition: "promise",
    setFields: { agreement_id: "agreement_id" },
  },
  synchronousRule: OpenOrder,
  writes: [{ type: Order, change: "modified" }],
})

export const CancelOrder = Norn.action({
  version, scopeRequired: scope, access, idempotent: true, ledgered: true,
  id: "commerce.order.cancel", title: "Cancel an open order", input: Id, output: Id,
  slice: [{ name: "order", type: Order, key: { input: "id" } }],
  effect: { kind: "fire_transition", type: Order, objectIdField: "id", lifecycle: "status", transition: "cancel" },
  synchronousRule: CloseOrder,
  writes: [{ type: Order, change: "modified" }],
})

export const FulfilOrder = Norn.action({
  version, scopeRequired: scope, access, idempotent: true, ledgered: true,
  id: "commerce.order.fulfil", title: "Fulfil an order against its delivered shipment", input: FulfilInput, output: Id,
  slice: [
    { name: "order", type: Order, key: { input: "id" } },
    { name: "shipment", type: Shipment, key: { input: "shipment_id" } },
  ],
  preconditions: [Norn.expression(Schema.Struct({
    slice: Schema.Struct({ order: OrderRead, shipment: ShipmentRead }),
  }), ctx =>
    (ctx.slice.shipment.order_id ?? "") === ctx.slice.order.id && ctx.slice.shipment.status === "delivered" &&
    !ctx.slice.shipment.is_reversal && ctx.slice.shipment.quantity === ctx.slice.order.quantity,
    { root: "context" })],
  effect: { kind: "fire_transition", type: Order, objectIdField: "id", lifecycle: "status", transition: "fulfil" },
  synchronousRule: CloseOrder,
  writes: [{ type: Order, change: "modified" }],
})

const LineInput = Schema.Struct({
  id: Schema.String, order_id: Schema.String, line_no: Schema.Int, product_id: Schema.String,
  provider_id: Schema.String, receiver_id: Schema.String, due_at: Norn.timestamp("utc"),
  quantity: Decimal, unit: Schema.String, unit_price: Decimal, price_currency: Schema.String,
})
export const AddOrderLine = Norn.action({
  version, scopeRequired: scope, access, idempotent: true, ledgered: true,
  id: "commerce.order_line.add", title: "Add a line to a requested order", input: LineInput, output: Id,
  dependencies: [PartyPin, CurrencyPin],
  slice: [
    { name: "order", type: Order, key: { input: "order_id" } },
    { name: "product", type: Product, key: { input: "product_id" } },
    { name: "provider", type: "directory.Party", key: { input: "provider_id" } },
    { name: "receiver", type: "directory.Party", key: { input: "receiver_id" } },
  ],
  preconditions: [Norn.expression(Schema.Struct({
    input: LineInput, slice: Schema.Struct({ order: OrderRead, product: ProductRead }),
  }), ctx =>
    ctx.slice.order.status === "requested" && ctx.slice.product.active &&
    ctx.input.provider_id === ctx.slice.order.provider_id && ctx.input.receiver_id === ctx.slice.order.receiver_id &&
    ctx.input.price_currency === ctx.slice.order.price_currency &&
    ctx.input.unit === (ctx.slice.product.unit ?? "") && ctx.input.line_no > 0 && ctx.input.unit_price >= 0,
    { root: "context" })],
  createLinks: [
    { link: "order", targetType: Order, targetIdField: "order_id" },
    { link: "provider", targetType: "directory.Party", targetIdField: "provider_id" },
    { link: "receiver", targetType: "directory.Party", targetIdField: "receiver_id" },
    { link: "resource", targetType: Product, targetIdField: "product_id" },
  ],
  effect: { kind: "upsert_input_object", type: OrderLine, objectIdField: "id", writeMode: { kind: "create_only" } },
  writes: [{ type: OrderLine, change: "created" }],
})
const ReadLineOrder = [
  { name: "line", type: OrderLine, key: { input: "id" } },
  { name: "order", type: Order, key: { input: "order_id" } },
] as const
export const PromiseOrderLine = Norn.action({
  version, scopeRequired: scope, access, idempotent: true, ledgered: true,
  id: "commerce.order_line.promise", title: "Promise a line on an approved order", input: LineOrderInput, output: Id,
  slice: ReadLineOrder,
  preconditions: [Norn.expression(Schema.Struct({ slice: Schema.Struct({ order: OrderRead, line: LineRead }) }),
    ctx => ctx.slice.line.order_id === ctx.slice.order.id && ctx.slice.order.status === "promised", { root: "context" })],
  effect: { kind: "fire_transition", type: OrderLine, objectIdField: "id", lifecycle: "status", transition: "promise" },
  writes: [{ type: OrderLine, change: "modified" }],
})
export const FulfilOrderLine = Norn.action({
  version, scopeRequired: scope, access, idempotent: true, ledgered: true,
  id: "commerce.order_line.fulfil", title: "Fulfil a line against a matching delivered shipment", input: FulfilLineInput, output: Id,
  slice: [
    { name: "line", type: OrderLine, key: { input: "id" } },
    { name: "order", type: Order, key: { input: "order_id" } },
    { name: "shipment", type: Shipment, key: { input: "shipment_id" } },
    { name: "asset", type: Asset, key: { input: "asset_id" } },
  ],
  preconditions: [Norn.expression(Schema.Struct({
    slice: Schema.Struct({ line: LineRead, order: OrderRead, shipment: ShipmentRead, asset: AssetRead }),
  }), ctx =>
    ctx.slice.line.order_id === ctx.slice.order.id && ctx.slice.shipment.asset_id === ctx.slice.asset.id &&
    (ctx.slice.order.status === "promised" || ctx.slice.order.status === "fulfilled") &&
    (ctx.slice.shipment.order_id ?? "") === ctx.slice.line.order_id && ctx.slice.shipment.status === "delivered" &&
    !ctx.slice.shipment.is_reversal && ctx.slice.asset.product_id === ctx.slice.line.product_id &&
    ctx.slice.shipment.quantity === ctx.slice.line.quantity && (ctx.slice.shipment.unit ?? "") === (ctx.slice.line.unit ?? ""),
    { root: "context" })],
  effect: { kind: "fire_transition", type: OrderLine, objectIdField: "id", lifecycle: "status", transition: "fulfil" },
  writes: [{ type: OrderLine, change: "modified" }],
})

const ShipmentInput = Schema.Struct({
  id: Schema.String, shipment_no: Schema.String, shipment_kind: Schema.Literals(shipmentKinds),
  facility_id: Schema.String, asset_id: Schema.String, provider_id: Schema.String, receiver_id: Schema.String,
  action: Schema.String, occurred_at: Norn.timestamp("utc"), quantity: Decimal, unit: Schema.String,
})
const ShipmentAction = [{
    field: "action", inputRequired: false,
    expression: Norn.expression(ShipmentInput, shipment =>
      shipment.shipment_kind === "production_consume" ? "consume" :
      shipment.shipment_kind === "production_produce" ? "produce" :
      shipment.shipment_kind === "transfer" || shipment.shipment_kind === "custody_in" || shipment.shipment_kind === "custody_out"
        ? "transfer_custody" : "transfer_ownership"),
  }] as const
const ShipmentReady = Norn.expression(Schema.Struct({
    input: ShipmentInput, slice: Schema.Struct({
      asset: AssetRead, facility: Schema.Struct({ active: Schema.Boolean }),
      provider: Schema.Struct({ active: Schema.Boolean }), receiver: Schema.Struct({ active: Schema.Boolean }),
    }),
  }), ctx =>
    ctx.slice.facility.active && ctx.slice.provider.active && ctx.slice.receiver.active &&
    ctx.slice.asset.facility_id === ctx.input.facility_id &&
    ctx.input.quantity <= ctx.slice.asset.quantity && ctx.input.unit === (ctx.slice.asset.unit ?? "") &&
    (ctx.slice.asset.customer_custody
      ? (ctx.input.quantity === ctx.slice.asset.quantity &&
          ((ctx.input.shipment_kind === "custody_in" && ctx.input.provider_id === ctx.slice.asset.owner_id &&
            ctx.input.receiver_id === ctx.slice.asset.custodian_id) ||
           (ctx.input.shipment_kind === "custody_out" && ctx.input.provider_id === ctx.slice.asset.custodian_id &&
            ctx.input.receiver_id === ctx.slice.asset.owner_id)))
      : (ctx.input.shipment_kind !== "custody_in" && ctx.input.shipment_kind !== "custody_out" &&
         (ctx.slice.asset.asset_status === "available" || ctx.slice.asset.asset_status === "reserved"))),
    { root: "context" })
const ShipmentParties = Norn.expression(Schema.Struct({
  input: ShipmentInput, slice: Schema.Struct({ asset: AssetRead }),
}), ctx =>
  ctx.input.provider_id !== ctx.input.receiver_id ||
  ((ctx.input.shipment_kind === "production_consume" || ctx.input.shipment_kind === "production_produce") &&
    (ctx.input.provider_id === ctx.slice.asset.owner_id || ctx.input.provider_id === ctx.slice.asset.custodian_id)),
{ root: "context" })
export const PrepareShipment = Norn.action({
  version, scopeRequired: scope, access, idempotent: true, ledgered: true,
  id: "commerce.shipment.prepare", title: "Prepare a shipment or custody handover", input: ShipmentInput, output: Id,
  dependencies: [PartyPin, FacilityPin],
  derive: ShipmentAction,
  slice: [
    { name: "asset", type: Asset, key: { input: "asset_id" } },
    { name: "facility", type: "directory.Facility", key: { input: "facility_id" } },
    { name: "provider", type: "directory.Party", key: { input: "provider_id" } },
    { name: "receiver", type: "directory.Party", key: { input: "receiver_id" } },
  ],
  preconditions: [ShipmentReady, ShipmentParties],
  createLinks: [
    { link: "resource", targetType: Asset, targetIdField: "asset_id" },
    { link: "facility", targetType: "directory.Facility", targetIdField: "facility_id" },
    { link: "provider", targetType: "directory.Party", targetIdField: "provider_id" },
    { link: "receiver", targetType: "directory.Party", targetIdField: "receiver_id" },
  ],
  effect: { kind: "upsert_input_object", type: Shipment, objectIdField: "id", writeMode: { kind: "create_only" } },
  writes: [{ type: Shipment, change: "created" }],
})

const OrderShipmentInput = Schema.Struct({
  id: Schema.String, shipment_no: Schema.String, shipment_kind: Schema.Literals(shipmentKinds),
  facility_id: Schema.String, asset_id: Schema.String, provider_id: Schema.String, receiver_id: Schema.String,
  action: Schema.String, occurred_at: Norn.timestamp("utc"), quantity: Decimal, unit: Schema.String, order_id: Schema.String,
})
export const PrepareOrderShipment = Norn.action({
  version, scopeRequired: scope, access, idempotent: true, ledgered: true,
  id: "commerce.shipment.prepare_order", title: "Prepare a shipment linked to a promised order",
  input: OrderShipmentInput, output: Id, dependencies: [PartyPin, FacilityPin],
  derive: ShipmentAction,
  slice: [
    { name: "asset", type: Asset, key: { input: "asset_id" } },
    { name: "facility", type: "directory.Facility", key: { input: "facility_id" } },
    { name: "provider", type: "directory.Party", key: { input: "provider_id" } },
    { name: "receiver", type: "directory.Party", key: { input: "receiver_id" } },
    { name: "order", type: Order, key: { input: "order_id" } },
  ],
  preconditions: [
    ShipmentReady,
    ShipmentParties,
    Norn.expression(Schema.Struct({ input: OrderShipmentInput, slice: Schema.Struct({ order: OrderRead, asset: AssetRead }) }), ctx =>
      ctx.slice.order.status === "promised" && ctx.slice.order.facility_id === ctx.input.facility_id &&
      ctx.slice.order.provider_id === ctx.input.provider_id && ctx.slice.order.receiver_id === ctx.input.receiver_id &&
      ctx.slice.order.product_id === ctx.slice.asset.product_id && ctx.input.quantity <= ctx.slice.order.quantity &&
      ctx.input.unit === (ctx.slice.order.unit ?? "") &&
      ((ctx.slice.order.order_kind === "sales" && ctx.input.shipment_kind === "outbound") ||
       (ctx.slice.order.order_kind === "purchase" && ctx.input.shipment_kind === "inbound") ||
       (ctx.slice.order.order_kind === "return" && ctx.input.shipment_kind === "return") ||
       (ctx.slice.order.order_kind === "service" && ctx.input.shipment_kind === "custody_out")), { root: "context" }),
  ],
  createLinks: [
    { link: "resource", targetType: Asset, targetIdField: "asset_id" },
    { link: "facility", targetType: "directory.Facility", targetIdField: "facility_id" },
    { link: "provider", targetType: "directory.Party", targetIdField: "provider_id" },
    { link: "receiver", targetType: "directory.Party", targetIdField: "receiver_id" },
    { link: "fulfils", targetType: Order, targetIdField: "order_id" },
  ],
  effect: { kind: "upsert_input_object", type: Shipment, objectIdField: "id", writeMode: { kind: "create_only" } },
  writes: [{ type: Shipment, change: "created" }],
})
export const DispatchShipment = Norn.action({
  version, scopeRequired: scope, access, idempotent: true, ledgered: true,
  id: "commerce.shipment.dispatch", title: "Dispatch a prepared shipment", input: Id, output: Id,
  slice: [{ name: "shipment", type: Shipment, key: { input: "id" } }],
  effect: { kind: "fire_transition", type: Shipment, objectIdField: "id", lifecycle: "status", transition: "dispatch" },
  writes: [{ type: Shipment, change: "modified" }],
})

const DeliverInput = Schema.Struct({ id: Schema.String, asset_id: Schema.String })
const DeliverySlice = [
  { name: "shipment", type: Shipment, key: { input: "id" } },
  { name: "asset", type: Asset, key: { input: "asset_id" } },
] as const
const DeliveryContext = Schema.Struct({ slice: Schema.Struct({ shipment: ShipmentRead, asset: AssetRead }) })
const ConsumeProductionStock = Norn.decision({
  id: "commerce.shipment.consume_stock", title: "Deduct consumed production stock on delivery", version,
  contract: "decide", scopeRequired: scope,
  input: Schema.Struct({
    slice: Schema.Struct({ shipment: ShipmentRead, asset: AssetRead }),
    event: Schema.Struct({ input: DeliverInput, actor: Schema.String, operationId: Schema.String }),
  }),
  output: Schema.Struct({
    facts: Schema.Array(Schema.Struct({
      op: Schema.Literal("set"), objectType: Schema.Literal("commerce.Asset"), key: Schema.String,
      property: Schema.Literal("quantity"), value: Decimal,
    })),
    commands: Schema.Array(Empty), timers: Schema.Array(Empty),
  }),
}, ctx => ({
  facts: (ctx.slice.shipment.shipment_kind === "production_consume"
    ? [{
        op: "set", objectType: "commerce.Asset", key: ctx.slice.asset.id, property: "quantity",
        value: ctx.slice.asset.quantity - ctx.slice.shipment.quantity,
      } as const]
    : null) ?? [],
  commands: [], timers: [],
}))
export const DeliverShipment = Norn.action({
  version, scopeRequired: scope, access, idempotent: true, ledgered: true,
  id: "commerce.shipment.deliver", title: "Record delivery of a shipment", input: DeliverInput, output: Id,
  slice: DeliverySlice,
  preconditions: [Norn.expression(DeliveryContext, ctx =>
    ctx.slice.shipment.asset_id === ctx.slice.asset.id && !ctx.slice.asset.customer_custody &&
    (ctx.slice.asset.asset_status === "available" || ctx.slice.asset.asset_status === "reserved") &&
    (ctx.slice.shipment.shipment_kind !== "production_consume" ||
      (ctx.slice.shipment.quantity > 0 && ctx.slice.asset.quantity >= ctx.slice.shipment.quantity)), { root: "context" })],
  effect: { kind: "fire_transition", type: Shipment, objectIdField: "id", lifecycle: "status", transition: "deliver" },
  synchronousRule: ConsumeProductionStock,
  writes: [{ type: Shipment, change: "modified" }, { type: Asset, change: "modified" }],
})

const CustodyTransition = Schema.Struct({
  op: Schema.Literal("transition"), objectType: Schema.Literal("commerce.Asset"), key: Schema.String,
  lifecycle: Schema.Literal("asset_status"), transition: Schema.Literals(["custody_in", "custody_out"]),
})
export const PostCustody = Norn.decision({
  id: "commerce.shipment.post_custody", title: "Apply the custody handover with delivery", version,
  contract: "decide", scopeRequired: scope,
  input: Schema.Struct({
    slice: Schema.Struct({ shipment: ShipmentRead, asset: AssetRead }),
    event: Schema.Struct({ input: DeliverInput, actor: Schema.String, operationId: Schema.String }),
  }),
  output: Schema.Struct({ facts: Schema.Array(CustodyTransition), commands: Schema.Array(Empty), timers: Schema.Array(Empty) }),
}, ctx => ({
  facts: [{
    op: "transition", objectType: "commerce.Asset", key: ctx.slice.asset.id, lifecycle: "asset_status",
    transition: ctx.slice.shipment.shipment_kind === "custody_in" ? "custody_in" : "custody_out",
  }],
  commands: [], timers: [],
}))
export const DeliverCustody = Norn.action({
  version, scopeRequired: scope, access, idempotent: true, ledgered: true,
  id: "commerce.shipment.deliver_custody", title: "Complete a customer-asset custody handover",
  input: DeliverInput, output: Id, slice: DeliverySlice,
  preconditions: [Norn.expression(DeliveryContext, ctx =>
    ctx.slice.shipment.asset_id === ctx.slice.asset.id && ctx.slice.asset.customer_custody &&
    ((ctx.slice.shipment.shipment_kind === "custody_in" && ctx.slice.asset.asset_status === "available") ||
     (ctx.slice.shipment.shipment_kind === "custody_out" && ctx.slice.asset.asset_status === "in_custody")),
    { root: "context" })],
  effect: { kind: "fire_transition", type: Shipment, objectIdField: "id", lifecycle: "status", transition: "deliver" },
  synchronousRule: PostCustody,
  writes: [{ type: Shipment, change: "modified" }, { type: Asset, change: "modified" }],
})

const ReverseInput = Schema.Struct({
  id: Schema.String, reversal_id: Schema.String, shipment_no: Schema.String, occurred_at: Norn.timestamp("utc"),
  facility_id: Schema.String, asset_id: Schema.String, provider_id: Schema.String, receiver_id: Schema.String,
})
const ReversalValues = Schema.Struct({
  id: Schema.String, shipment_no: Schema.String, shipment_kind: Schema.Literals(shipmentKinds),
  facility_id: Schema.String, asset_id: Schema.String, provider_id: Schema.String, receiver_id: Schema.String,
  action: Schema.Literals(eventActions), occurred_at: Norn.timestamp("utc"), quantity: Decimal,
  unit: Schema.String, is_reversal: Schema.Boolean, status: Schema.Literal("delivered"),
})
export const RecordReversal = Norn.decision({
  id: "commerce.shipment.record_reversal", title: "Record a compensating shipment as the original is reversed", version,
  contract: "decide", scopeRequired: scope,
  input: Schema.Struct({
    slice: Schema.Struct({
      original: ShipmentRead, asset: AssetRead, facility: FacilityRead, provider: PartyRead, receiver: PartyRead,
    }),
    event: Schema.Struct({ input: ReverseInput, actor: Schema.String, operationId: Schema.String }),
  }),
  output: Schema.Struct({
    facts: Schema.Array(Schema.Struct({
      op: Schema.Literal("create"), objectType: Schema.Literal("commerce.Shipment"), key: Schema.String, values: ReversalValues,
    })),
    commands: Schema.Array(Empty), timers: Schema.Array(Empty),
  }),
}, ctx => ({
  facts: [{
    op: "create", objectType: "commerce.Shipment", key: ctx.event.input.reversal_id,
    values: {
      id: ctx.event.input.reversal_id, shipment_no: ctx.event.input.shipment_no,
      shipment_kind: ctx.slice.original.shipment_kind, occurred_at: ctx.event.input.occurred_at,
      facility_id: ctx.slice.original.facility_id, asset_id: ctx.slice.original.asset_id,
      provider_id: ctx.slice.original.receiver_id, receiver_id: ctx.slice.original.provider_id,
      action: ctx.slice.original.action, quantity: ctx.slice.original.quantity, unit: ctx.slice.original.unit ?? "",
      is_reversal: true, status: "delivered",
    },
  }],
  commands: [], timers: [],
}))
const ReversalSource = { objectType: "commerce.Shipment", idField: "reversal_id" } as const
export const ReverseShipment = Norn.action({
  version, scopeRequired: scope, access, idempotent: true, ledgered: true,
  id: "commerce.shipment.reverse", title: "Record an exact reversal of a delivered shipment", input: ReverseInput, output: Id,
  dependencies: [PartyPin, FacilityPin],
  slice: [
    { name: "original", type: Shipment, key: { input: "id" } },
    { name: "asset", type: Asset, key: { input: "asset_id" } },
    { name: "facility", type: "directory.Facility", key: { input: "facility_id" } },
    { name: "provider", type: "directory.Party", key: { input: "provider_id" } },
    { name: "receiver", type: "directory.Party", key: { input: "receiver_id" } },
  ],
  preconditions: [Norn.expression(Schema.Struct({
    input: ReverseInput, slice: Schema.Struct({ original: ShipmentRead, asset: AssetRead }),
  }), ctx =>
    ctx.slice.original.status === "delivered" && !ctx.slice.original.is_reversal && !ctx.slice.asset.customer_custody &&
    ctx.slice.original.shipment_kind !== "production_consume" &&
    ctx.input.reversal_id !== ctx.slice.original.id && ctx.input.asset_id === ctx.slice.original.asset_id &&
    ctx.input.facility_id === ctx.slice.original.facility_id && ctx.input.provider_id === ctx.slice.original.receiver_id &&
    ctx.input.receiver_id === ctx.slice.original.provider_id &&
    Norn.timestampAtOrBefore(ctx.slice.original.occurred_at, ctx.input.occurred_at), { root: "context" })],
  createLinks: [
    { source: ReversalSource, link: "resource", targetType: Asset, targetIdField: "asset_id" },
    { source: ReversalSource, link: "facility", targetType: "directory.Facility", targetIdField: "facility_id" },
    { source: ReversalSource, link: "provider", targetType: "directory.Party", targetIdField: "provider_id" },
    { source: ReversalSource, link: "receiver", targetType: "directory.Party", targetIdField: "receiver_id" },
    { source: ReversalSource, link: "reverses", targetType: Shipment, targetIdField: "id" },
  ],
  synchronousRule: RecordReversal,
  effect: { kind: "fire_transition", type: Shipment, objectIdField: "id", lifecycle: "status", transition: "reverse" },
  writes: [{ type: Shipment, change: "created" }, { type: Shipment, change: "modified" }],
})

const ApprovalInput = Schema.Struct({
  id: Schema.String, approval_scope: Schema.Literals(approvalScopes), subject_ref: Schema.String,
  facility_id: Schema.String, requester_principal: Schema.String, amount: Decimal, currency: Schema.String,
})
export const RequestApproval = Norn.action({
  version, scopeRequired: scope, access, idempotent: true, ledgered: true,
  id: "commerce.commitment_approval.request", title: "Request commitment approval", input: ApprovalInput, output: Id,
  dependencies: [FacilityPin, CurrencyPin], fromCaller: ["requester_principal"],
  slice: [{ name: "facility", type: "directory.Facility", key: { input: "facility_id" } }],
  preconditions: [Norn.expression(Schema.Struct({
    input: ApprovalInput, slice: Schema.Struct({ facility: Schema.Struct({ active: Schema.Boolean }) }),
  }), ctx => ctx.slice.facility.active && ctx.input.subject_ref.trim() !== "" && ctx.input.amount >= 0, { root: "context" })],
  createLinks: [{ link: "facility", targetType: "directory.Facility", targetIdField: "facility_id" }],
  effect: { kind: "upsert_input_object", type: CommitmentApproval, objectIdField: "id", writeMode: { kind: "create_only" } },
  writes: [{ type: CommitmentApproval, change: "created" }],
})
const ApprovalDecisionInput = Schema.Struct({ id: Schema.String, approver_principal: Schema.String, rationale: Schema.String })
const ApprovalRationale = Norn.expression(Schema.Struct({ input: ApprovalDecisionInput }),
  ctx => ctx.input.rationale.trim() !== "")
export const ApproveCommitment = Norn.action({
  version, scopeRequired: scope, access, idempotent: true, ledgered: true,
  id: "commerce.commitment_approval.approve", title: "Independently approve a commitment",
  input: ApprovalDecisionInput, output: Id, fromCaller: ["approver_principal"], independentOf: ["requester_principal"],
  preconditions: [ApprovalRationale],
  effect: {
    kind: "fire_transition", type: CommitmentApproval, objectIdField: "id", lifecycle: "decision", transition: "approve",
    setFields: { approver_principal: "approver_principal", rationale: "rationale" },
  },
  writes: [{ type: CommitmentApproval, change: "modified" }],
})
export const RejectCommitment = Norn.action({
  version, scopeRequired: scope, access, idempotent: true, ledgered: true,
  id: "commerce.commitment_approval.reject", title: "Independently reject a commitment",
  input: ApprovalDecisionInput, output: Id, fromCaller: ["approver_principal"], independentOf: ["requester_principal"],
  preconditions: [ApprovalRationale],
  effect: {
    kind: "fire_transition", type: CommitmentApproval, objectIdField: "id", lifecycle: "decision", transition: "reject",
    setFields: { approver_principal: "approver_principal", rationale: "rationale" },
  },
  writes: [{ type: CommitmentApproval, change: "modified" }],
})

const allCommerceReaders = ["commerce_operator", "commerce_approver", "warehouse_operator", "auditor"] as const
const orderOperators = ["commerce_operator"] as const
const shipmentOperators = ["warehouse_operator"] as const
const approvalOperators = ["commerce_approver"] as const

export const CommerceAccess = Norn.access({
  id: "commerce.access", title: "Scoped commerce and warehouse access", version,
  rules: [
    { ruleId: "read_product", resourceType: Product, actions: ["norn.read"], scope: policyScope,
      allOf: [{ role: { anyOf: ["commerce_operator", "commerce_approver", "warehouse_operator", "auditor", "member"] } }] },
    { ruleId: "read_asset", resourceType: Asset, actions: ["norn.read"], scope: policyScope,
      allOf: [{ role: { anyOf: allCommerceReaders } }] },
    { ruleId: "read_order", resourceType: Order, actions: ["norn.read"], scope: policyScope,
      allOf: [{ role: { anyOf: allCommerceReaders } }] },
    { ruleId: "read_line", resourceType: OrderLine, actions: ["norn.read"], scope: policyScope,
      allOf: [{ role: { anyOf: allCommerceReaders } }] },
    { ruleId: "read_shipment", resourceType: Shipment, actions: ["norn.read"], scope: policyScope,
      allOf: [{ role: { anyOf: allCommerceReaders } }] },
    { ruleId: "read_approval", resourceType: CommitmentApproval, actions: ["norn.read"], scope: policyScope,
      allOf: [{ role: { anyOf: allCommerceReaders } }] },
    { ruleId: "slice_party", resourceType: "directory.Party", actions: ["norn.read.slice"], scope: policyScope,
      allOf: [{ role: { anyOf: ["commerce_operator", "warehouse_operator"] } }] },
    { ruleId: "slice_facility", resourceType: "directory.Facility", actions: ["norn.read.slice"], scope: policyScope,
      allOf: [{ role: { anyOf: ["commerce_operator", "warehouse_operator"] } }] },
    { ruleId: "slice_agreement", resourceType: "directory.Agreement", actions: ["norn.read.slice"], scope: policyScope,
      allOf: [{ role: { anyOf: orderOperators } }] },
    { ruleId: "register_product", resourceType: Product, actions: [RegisterProduct], scope: policyScope,
      allOf: [{ role: { anyOf: orderOperators } }] },
    { ruleId: "manage_asset", resourceType: Asset, actions: [ReceiveAsset, ReserveAsset, ReleaseAsset, RetireAsset, DeliverShipment, DeliverCustody], scope: policyScope,
      allOf: [{ role: { anyOf: shipmentOperators } }] },
    { ruleId: "manage_order", resourceType: Order, actions: [CreateOrder, PromiseOrder, PromisePrepaidOrder, FulfilOrder, CancelOrder], scope: policyScope,
      allOf: [{ role: { anyOf: orderOperators } }] },
    { ruleId: "manage_line", resourceType: OrderLine, actions: [AddOrderLine, PromiseOrderLine, FulfilOrderLine], scope: policyScope,
      allOf: [{ role: { anyOf: orderOperators } }] },
    { ruleId: "manage_shipment", resourceType: Shipment, actions: [PrepareShipment, PrepareOrderShipment, DispatchShipment, DeliverShipment, DeliverCustody, ReverseShipment], scope: policyScope,
      allOf: [{ role: { anyOf: shipmentOperators } }] },
    { ruleId: "request_approval", resourceType: CommitmentApproval, actions: [RequestApproval], scope: policyScope,
      allOf: [{ role: { anyOf: orderOperators } }] },
    { ruleId: "decide_approval", resourceType: CommitmentApproval, actions: [ApproveCommitment, RejectCommitment], scope: policyScope,
      allOf: [{ role: { anyOf: approvalOperators } }] },
  ],
})
