import { Norn } from "@norn/authoring"
import { Schema } from "effect"

const version = "1.0.0"
const scope = ["orgId", "environmentId"] as const
const policyScope = { dimensions: ["org", "environment"] } as const
const access = { artifactId: "treasury.access.policy", version }
const Id = Schema.Struct({ id: Schema.String })
const Empty = Schema.Struct({})
const Money = Norn.decimal(6)
const CashAmount = Norn.ref("treasury.cash_amount")
const CashVariance = Norn.ref("treasury.cash_variance")
const Currency = Norn.ref("iso4217.currency_code")
const accountKinds = ["bank", "cash_till", "petty_cash", "collection", "owner_current", "vault"] as const
const shiftStatuses = ["open", "counted", "closed"] as const
const payoutStages = ["draft", "approved", "dispatched", "settled", "failed", "cancelled"] as const
const commitmentStatuses = ["requested", "promised", "fulfilled", "cancelled", "breached"] as const
const directions = ["credit", "debit"] as const
const outcomes = ["conditional", "passed", "failed"] as const
const toOne = { to: "one", from: "many", required: true } as const

const party = "directory.Party"
const facility = "directory.Facility"
const partyPin = { artifactId: "directory.Party.entity", kind: "entity", version } as const
const facilityPin = { artifactId: "directory.Facility.entity", kind: "entity", version } as const
const markingsPin = { artifactId: "directory.ifc.markings", kind: "entity", version } as const

const AccountFields = Schema.Struct({
  id: Schema.String,
  resource_code: Norn.ref("core.code"),
  account_kind: Schema.Literals(accountKinds),
  owner_id: Schema.String,
  custodian_id: Schema.String,
  facility_id: Schema.String,
  currency: Norn.ref("core.code"),
  currency_code: Currency,
  quantity: Norn.ref("core.quantity"),
  unit: Schema.NullOr(Norn.ref("ucum.unit_code")),
  valuation_method: Schema.NullOr(Schema.Literals(["fifo", "moving_average"])),
  assigned_cashier_id: Schema.NullOr(Schema.String),
  expected_balance: CashAmount,
  shift_number: Schema.Int,
  shift_status: Schema.Literals(shiftStatuses),
})

export const FinancialAccount = Norn.type({
  name: "treasury.FinancialAccount", title: "Financial account", version,
  implements: ["core.HoldableResource"], dependencies: [partyPin, facilityPin],
  properties: AccountFields,
  immutableAfterCreate: ["resource_code", "currency", "currency_code"],
  defaults: { quantity: 0, expected_balance: "0", shift_number: 0, shift_status: "closed" },
  identity: [{ name: "primary", properties: ["id"] }, { name: "code", properties: ["resource_code"] }],
  links: [
    { id: "owner", target: party, cardinality: toOne },
    { id: "custodian", target: party, cardinality: toOne },
    { id: "facility", target: facility, cardinality: toOne },
    { id: "holds", target: "core.Hold", cardinality: { to: "many", from: "one" } },
  ],
  lifecycles: [{
    property: "shift_status", initial: ["closed"], terminal: [],
    transitions: [
      { id: "open", from: ["closed"], to: "open" },
      { id: "count", from: ["open"], to: "counted" },
      { id: "close", from: ["counted"], to: "closed" },
    ],
  }],
})

// Keep the monetary reference independent of the classified cash-shift
// workflow. Beta 6 refuses link creation when an action reads a marked record.
const FinancialAccountResource = Norn.type({
  name: "treasury.FinancialAccountResource", title: "Financial account monetary resource", version,
  implements: ["core.Resource"], immutable: true, dependencies: [partyPin],
  properties: Schema.Struct({
    id: Schema.String, resource_code: Norn.ref("core.code"), quantity: Norn.ref("core.quantity"),
    unit: Schema.NullOr(Norn.ref("ucum.unit_code")), currency: Norn.ref("core.code"),
    valuation_method: Schema.NullOr(Schema.Literals(["fifo", "moving_average"])),
  }),
  identity: [{ name: "primary", properties: ["id"] }],
  links: [
    { id: "owner", target: party, cardinality: { to: "one", from: "many" } },
    { id: "custodian", target: party, cardinality: { to: "one", from: "many" } },
  ],
})

const StatementFields = Schema.Struct({
  id: Schema.String,
  financial_account_id: Schema.String,
  source_system: Schema.String,
  source_ref: Schema.String,
  dispatch_ref: Schema.NullOr(Schema.String),
  observed_at: Norn.ref("iso8601.timestamp"),
  recorded_at: Norn.ref("iso8601.timestamp"),
  recorded_by: Schema.String,
  booking_date: Norn.ref("iso8601.date"),
  amount: Money,
  currency: Currency,
  direction: Schema.Literals(directions),
  observation_id: Schema.String,
  source_record: Schema.String,
  phenomenon_time: Schema.NullOr(Norn.json()),
  result_time: Schema.NullOr(Schema.Int),
  knowledge_frontier: Schema.NullOr(Schema.Int),
  issuer: Schema.String,
  source_version: Schema.String,
  digest: Schema.String,
  accepted_at: Schema.Int,
})

export const BankStatementLine = Norn.type({
  name: "treasury.BankStatementLine", title: "Bank statement evidence", version,
  implements: ["core.Observation"], immutable: true,
  properties: StatementFields,
  identity: [
    { name: "primary", properties: ["id"] },
    { name: "provider_source_once", properties: ["source_system", "source_ref"] },
  ],
})

export const ObservationRecordedInOrder = Norn.law("observation_recorded_in_order", {
  on: BankStatementLine,
  must: row => row.source_system.trim() !== "" && row.source_ref.trim() !== "" &&
    Norn.timestampAtOrBefore(row.observed_at, row.recorded_at),
  because: "An observation identifies its source, and cannot occur after it is recorded.",
})

const PayoutFields = Schema.Struct({
  id: Schema.String,
  payout_ref: Norn.ref("core.code"),
  dispatch_ref: Schema.NullOr(Norn.ref("core.code")),
  dispatched_at: Schema.NullOr(Norn.ref("iso8601.timestamp")),
  dispatched_by: Schema.NullOr(Schema.String),
  financial_account_id: Norn.ref("core.code"),
  provider_id: Norn.ref("core.code"),
  receiver_id: Norn.ref("core.code"),
  status: Schema.Literals(commitmentStatuses),
  payout_stage: Schema.Literals(payoutStages),
  due_at: Norn.ref("iso8601.timestamp"),
  quantity: Norn.ref("core.quantity"),
  unit: Schema.NullOr(Norn.ref("ucum.unit_code")),
  currency: Norn.ref("core.code"),
  destination_hash: Schema.String,
  requested_by: Schema.String,
  approved_by: Schema.NullOr(Schema.String),
  settlement_evidence_id: Schema.NullOr(Schema.String),
})

export const PayoutCommitment = Norn.type({
  name: "treasury.PayoutCommitment", title: "Payout commitment", version, implements: ["core.Commitment"],
  consumption: "affine", properties: PayoutFields, dependencies: [partyPin],
  protected: ["requested_by"],
  origins: { approved_by: "actor", dispatched_by: "actor" },
  immutableAfterCreate: ["provider_id", "receiver_id", "financial_account_id", "due_at", "quantity", "currency", "destination_hash"],
  defaults: { status: "requested", payout_stage: "draft" },
  identity: [{ name: "primary", properties: ["id"] }, { name: "reference", properties: ["payout_ref"] }],
  links: [
    { id: "provider", target: party, cardinality: toOne },
    { id: "receiver", target: party, cardinality: toOne },
    { id: "resource", target: FinancialAccountResource, cardinality: toOne },
  ],
  lifecycles: [{
    property: "payout_stage", initial: ["draft"], terminal: ["settled", "failed", "cancelled"],
    immutable: ["settled", "failed", "cancelled"],
    endings: { settled: "completed", failed: "breached_visible", cancelled: "cancelled" },
    transitions: [
      { id: "approve", from: ["draft"], to: "approved" },
      { id: "dispatch", from: ["approved"], to: "dispatched" },
      { id: "settle", from: ["dispatched"], to: "settled" },
      { id: "fail", from: ["dispatched"], to: "failed" },
      { id: "cancel", from: ["draft", "approved"], to: "cancelled" },
    ],
  }],
})

export const PayoutStatesAgree = Norn.law("payout_states_agree", {
  on: PayoutCommitment,
  must: p =>
    (p.status === "requested" && p.payout_stage === "draft") ||
    (p.status === "promised" && (p.payout_stage === "approved" || p.payout_stage === "dispatched")) ||
    (p.status === "fulfilled" && p.payout_stage === "settled") ||
    (p.status === "breached" && p.payout_stage === "failed") ||
    (p.status === "cancelled" && p.payout_stage === "cancelled"),
  because: "An operational stage always agrees with the commitment lifecycle.",
})

export const PayoutSeparationOfDuties = Norn.law("payout_separation_of_duties", {
  on: PayoutCommitment,
  must: p => (p.approved_by === null && (p.payout_stage === "draft" || p.payout_stage === "cancelled")) ||
    (p.approved_by !== null && p.approved_by !== p.requested_by),
  because: "The requester cannot approve their own payout.",
})

const CashCountFields = Schema.Struct({
  id: Schema.String,
  financial_account_id: Schema.String,
  facility_id: Schema.String,
  shift_number: Schema.Int,
  assigned_cashier_id: Schema.String,
  inspector_principal: Schema.String,
  reconciler_principal: Schema.NullOr(Schema.String),
  target_ref: Schema.String,
  counted_amount: CashAmount,
  expected_amount_snapshot: Schema.NullOr(CashAmount),
  variance_amount: Schema.NullOr(CashVariance),
  currency: Currency,
  outcome: Schema.Literals(outcomes),
  count_status: Schema.Literals(["submitted", "reconciled", "closed"]),
})

export const CashCountInspection = Norn.type({
  name: "treasury.CashCountInspection", title: "Blind cash count inspection", version, extends: "gov.Inspection",
  consumption: "affine", properties: CashCountFields, dependencies: [markingsPin],
  protected: ["inspector_principal", "assigned_cashier_id"],
  origins: { reconciler_principal: "actor" },
  propertyMarkings: { expected_amount_snapshot: ["treasury_secret"], variance_amount: ["treasury_secret"],
    counted_amount: ["treasury_secret"], outcome: ["treasury_secret"] },
  defaults: { count_status: "submitted", outcome: "conditional" },
  identity: [{ name: "account_shift_once", properties: ["financial_account_id", "shift_number"] }],
  lifecycles: [{
    property: "count_status", initial: ["submitted"], terminal: ["closed"], immutable: ["closed"],
    endings: { closed: "completed" },
    transitions: [
      { id: "reconcile", from: ["submitted"], to: "reconciled" },
      { id: "close", from: ["reconciled"], to: "closed" },
    ],
  }],
})

const TreasuryRuleFields = Schema.Struct({
  id: Schema.String,
  authority: Schema.String,
  modality: Schema.Literals(["obligation", "permission", "prohibition"]),
  summary: Schema.String,
  entity_id: Schema.String,
  role_scope: Schema.String,
  single_approval_limit: Money,
  dual_approval_limit: Money,
  currency: Currency,
  active: Schema.Boolean,
})

export const TreasuryRule = Norn.type({
  name: "treasury.TreasuryRule", title: "Treasury spend rule", version, extends: "gov.Norm",
  properties: TreasuryRuleFields,
})

export const OrderedSpendLimits = Norn.law("ordered_spend_limits", {
  on: TreasuryRule,
  must: rule => rule.single_approval_limit >= 0 && rule.dual_approval_limit >= rule.single_approval_limit,
  because: "The single-approval limit cannot exceed the dual-approval limit.",
})

const RegisterAccountInput = Schema.Struct({
  id: Schema.String, resource_code: Schema.String, account_kind: Schema.Literals(accountKinds),
  owner_id: Schema.String, custodian_id: Schema.String, facility_id: Schema.String,
  currency: Schema.String, currency_code: Schema.String,
})
const AccountCurrency = Schema.Struct({ currency: Schema.String })
const AccountPartySlice = Schema.Struct({
  id: Schema.String, party_code: Schema.String, display_name: Schema.String, kind: Schema.String,
  org_unit_id: Schema.optionalKey(Schema.NullOr(Schema.String)), active: Schema.Boolean,
})
const AccountFacilitySlice = Schema.Struct({
  id: Schema.String, site_code: Schema.String, facility_code: Schema.String, display_name: Schema.String,
  facility_kind: Schema.String, org_unit_id: Schema.String, active: Schema.Boolean,
  gln: Schema.optionalKey(Schema.NullOr(Schema.String)),
  unlocode: Schema.optionalKey(Schema.NullOr(Schema.String)),
  latitude: Schema.optionalKey(Schema.NullOr(Money)),
  longitude: Schema.optionalKey(Schema.NullOr(Money)),
  altitude_m: Schema.optionalKey(Schema.NullOr(Norn.decimal(3))),
  accuracy_m: Schema.optionalKey(Schema.NullOr(Norn.decimal(3))),
  shape: Schema.optionalKey(Schema.NullOr(Schema.String)),
  h3_cell: Schema.optionalKey(Schema.NullOr(Schema.String)),
})
const RegisterAccountResource = Norn.decision({
  id: "treasury.account.register_resource", title: "Register the account's stable monetary resource",
  version, contract: "decide", scopeRequired: scope,
  input: Schema.Struct({
    slice: Schema.Struct({ owner: AccountPartySlice, custodian: AccountPartySlice, facility: AccountFacilitySlice }),
    event: Schema.Struct({ input: RegisterAccountInput, actor: Schema.String, operationId: Schema.String }),
  }),
  output: Schema.Struct({
    facts: Schema.Array(Schema.Struct({
      op: Schema.Literal("create"), objectType: Schema.Literal("treasury.FinancialAccountResource"), key: Schema.String,
      values: Schema.Struct({ id: Schema.String, resource_code: Schema.String, currency: Schema.String, quantity: Money }),
    })),
    commands: Schema.Array(Empty), timers: Schema.Array(Empty),
  }),
}, ctx => ({
  facts: [{ op: "create", objectType: "treasury.FinancialAccountResource", key: ctx.event.input.id,
    values: { id: ctx.event.input.id, resource_code: ctx.event.input.resource_code,
      currency: ctx.event.input.currency, quantity: 0 } }],
  commands: [], timers: [],
}))
const Shift = Schema.Struct({
  id: Schema.String, resource_code: Schema.String, account_kind: Schema.Literals(accountKinds),
  owner_id: Schema.String, custodian_id: Schema.String, facility_id: Schema.String,
  currency: Schema.String, currency_code: Schema.String, quantity: Money,
  unit: Schema.optionalKey(Schema.NullOr(Schema.String)),
  valuation_method: Schema.optionalKey(Schema.NullOr(Schema.String)),
  assigned_cashier_id: Schema.optionalKey(Schema.NullOr(Schema.String)), shift_number: Schema.Int,
  shift_status: Schema.Literals(shiftStatuses), expected_balance: Money,
})

export const RegisterAccount = Norn.action({
  version, scopeRequired: scope, access, idempotent: true, ledgered: true,
  id: "treasury.account.register", title: "Register a financial account",
  input: RegisterAccountInput, output: Id,
  derive: [{ field: "currency_code", inputRequired: false, expression: Norn.expression(RegisterAccountInput, i => i.currency) }],
  slice: [
    { name: "owner", type: party, key: { input: "owner_id" } },
    { name: "custodian", type: party, key: { input: "custodian_id" } },
    { name: "facility", type: facility, key: { input: "facility_id" } },
  ],
  createLinks: [
    { link: "owner", targetType: party, targetIdField: "owner_id" },
    { link: "custodian", targetType: party, targetIdField: "custodian_id" },
    { link: "facility", targetType: facility, targetIdField: "facility_id" },
  ],
  effect: { kind: "upsert_input_object", type: FinancialAccount, objectIdField: "id", writeMode: { kind: "create_only" } },
  synchronousRule: RegisterAccountResource,
  writes: [{ type: FinancialAccount, change: "created" }, { type: FinancialAccountResource, change: "created" }],
})

const OpenShiftInput = Schema.Struct({
  id: Schema.String, assigned_cashier_id: Schema.String, expected_balance: Money, shift_number: Schema.Int,
})
const ShiftSlice = Schema.Struct({ account: Shift })
export const OpenShift = Norn.action({
  version, scopeRequired: scope, access, idempotent: true, ledgered: true,
  id: "treasury.shift.open", title: "Open a blind cash shift",
  input: OpenShiftInput, output: Id,
  slice: [{ name: "account", type: FinancialAccount, key: { input: "id" } }],
  derive: [{
    field: "shift_number", inputRequired: false,
    expression: Norn.expression(Schema.Struct({ slice: ShiftSlice }), c => c.slice.account.shift_number + 1, { root: "context" }),
  }],
  preconditions: [Norn.expression(Schema.Struct({ input: OpenShiftInput, slice: ShiftSlice }), c =>
    (c.slice.account.account_kind === "cash_till" || c.slice.account.account_kind === "petty_cash" ||
      c.slice.account.account_kind === "vault") &&
    c.input.assigned_cashier_id.trim() !== "" && c.input.expected_balance >= 0)],
  effect: { kind: "fire_transition", type: FinancialAccount, objectIdField: "id", lifecycle: "shift_status", transition: "open",
    setFields: { assigned_cashier_id: "assigned_cashier_id", expected_balance: "expected_balance", shift_number: "shift_number" } },
  writes: [{ type: FinancialAccount, change: "modified" }],
})

const SubmitCountInput = Schema.Struct({
  id: Schema.String, financial_account_id: Schema.String, counted_amount: Money, inspector_principal: Schema.String,
  assigned_cashier_id: Schema.String, facility_id: Schema.String, shift_number: Schema.Int,
  currency: Schema.String, target_ref: Schema.String,
})

export const ApplyCount = Norn.decision({
  id: "treasury.count.mark_shift_counted", title: "Mark the inspected shift counted", version,
  contract: "decide", scopeRequired: scope,
  input: Schema.Struct({
    slice: ShiftSlice,
    event: Schema.Struct({ input: SubmitCountInput, actor: Schema.String, operationId: Schema.String }),
  }),
  output: Schema.Struct({
    facts: Schema.Array(Schema.Struct({
      op: Schema.Literals(["set", "transition"]),
      objectType: Schema.Literals(["treasury.FinancialAccount", "treasury.CashCountInspection"]), key: Schema.String,
      lifecycle: Schema.optionalKey(Schema.Literal("shift_status")), transition: Schema.optionalKey(Schema.Literal("count")),
      property: Schema.optionalKey(Schema.Literal("expected_amount_snapshot")), value: Schema.optionalKey(Money),
    })),
    commands: Schema.Array(Empty), timers: Schema.Array(Empty),
  }),
}, c => ({
  facts: [
    { op: "set", objectType: "treasury.CashCountInspection", key: c.event.input.id,
      property: "expected_amount_snapshot", value: c.slice.account.expected_balance },
    { op: "transition", objectType: "treasury.FinancialAccount", key: c.slice.account.id, lifecycle: "shift_status", transition: "count" },
  ],
  commands: [], timers: [],
}))

export const SubmitCount = Norn.action({
  version, scopeRequired: scope, access, idempotent: true, ledgered: true,
  id: "treasury.count.submit", title: "Submit a blind cash count",
  input: SubmitCountInput, output: Id, fromCaller: ["inspector_principal", "assigned_cashier_id"],
  slice: [{ name: "account", type: FinancialAccount, key: { input: "financial_account_id" } }],
  derive: [
    { field: "target_ref", inputRequired: false,
      expression: Norn.expression(SubmitCountInput, i => i.financial_account_id) },
    { field: "facility_id", inputRequired: false,
      expression: Norn.expression(Schema.Struct({ slice: ShiftSlice }), c => c.slice.account.facility_id, { root: "context" }) },
    { field: "shift_number", inputRequired: false,
      expression: Norn.expression(Schema.Struct({ slice: ShiftSlice }), c => c.slice.account.shift_number, { root: "context" }) },
    { field: "currency", inputRequired: false,
      expression: Norn.expression(Schema.Struct({ slice: ShiftSlice }), c => c.slice.account.currency, { root: "context" }) },
  ],
  preconditions: [Norn.expression(Schema.Struct({ input: SubmitCountInput, slice: ShiftSlice }), c =>
    c.slice.account.shift_status === "open" && c.input.inspector_principal === (c.slice.account.assigned_cashier_id ?? "") &&
    c.input.counted_amount >= 0)],
  effect: { kind: "upsert_input_object", type: CashCountInspection, objectIdField: "id", writeMode: { kind: "create_only" } },
  synchronousRule: ApplyCount,
  writes: [{ type: CashCountInspection, change: "created" }, { type: CashCountInspection, change: "modified" },
    { type: FinancialAccount, change: "modified" }],
})

const ReconcileInput = Schema.Struct({
  id: Schema.String, financial_account_id: Schema.String, reconciler_principal: Schema.String,
  variance_amount: Money, outcome: Schema.Literals(outcomes),
})
const ReconcileContext = Schema.Struct({
  input: ReconcileInput,
  slice: Schema.Struct({ count: Schema.Struct({
    financial_account_id: Schema.String, assigned_cashier_id: Schema.String, count_status: Schema.String,
    counted_amount: Money, expected_amount_snapshot: Schema.NullOr(Money),
  }) }),
})

export const ReconcileCount = Norn.action({
  version, scopeRequired: scope, access, idempotent: true, ledgered: true,
  id: "treasury.count.reconcile", title: "Reconcile the submitted cash count",
  input: ReconcileInput, output: Id, fromCaller: ["reconciler_principal"], independentOf: ["assigned_cashier_id"],
  slice: [{ name: "count", type: CashCountInspection, key: { input: "id" } }],
  preconditions: [Norn.expression(ReconcileContext, c =>
    c.input.financial_account_id === c.slice.count.financial_account_id &&
    c.slice.count.count_status === "submitted" &&
    c.input.reconciler_principal !== c.slice.count.assigned_cashier_id)],
  derive: [
    { field: "variance_amount", inputRequired: false,
      expression: Norn.expression(ReconcileContext, c => c.slice.count.counted_amount - (c.slice.count.expected_amount_snapshot ?? 0), { root: "context" }) },
    { field: "outcome", inputRequired: false,
      expression: Norn.expression(ReconcileContext, c => c.input.variance_amount === 0 ? "passed" : "failed", { root: "context" }) },
  ],
  effect: { kind: "fire_transition", type: CashCountInspection, objectIdField: "id", lifecycle: "count_status", transition: "reconcile",
    setFields: { reconciler_principal: "reconciler_principal", variance_amount: "variance_amount", outcome: "outcome" } },
  writes: [{ type: CashCountInspection, change: "modified" }],
})

const CloseShiftInput = Schema.Struct({ id: Schema.String, inspection_id: Schema.String })
const CloseShiftSlice = Schema.Struct({
  account: Shift,
  // Only the fields the close reads: the decision's declared slice is its
  // read lineage, so declaring treasury_secret fields would stamp them on
  // the account's shift_status.
  inspection: Schema.Struct({
    id: Schema.String, financial_account_id: Schema.String, shift_number: Schema.Int, count_status: Schema.String,
  }),
})
const CloseCountedAccount = Norn.decision({
  id: "treasury.shift.close_counted_account", title: "Close the account with its reconciled inspection",
  version, contract: "decide", scopeRequired: scope,
  input: Schema.Struct({
    slice: CloseShiftSlice,
    event: Schema.Struct({ input: CloseShiftInput, actor: Schema.String, operationId: Schema.String }),
  }),
  output: Schema.Struct({
    facts: Schema.Array(Schema.Struct({
      op: Schema.Literal("transition"), objectType: Schema.Literal("treasury.FinancialAccount"),
      key: Schema.String, lifecycle: Schema.Literal("shift_status"), transition: Schema.Literal("close"),
    })),
    commands: Schema.Array(Empty), timers: Schema.Array(Empty),
  }),
}, ctx => ({
  facts: [{ op: "transition", objectType: "treasury.FinancialAccount", key: ctx.slice.account.id,
    lifecycle: "shift_status", transition: "close" }],
  commands: [], timers: [],
}))
export const CloseShift = Norn.action({
  version, scopeRequired: scope, access, idempotent: true, ledgered: true,
  id: "treasury.shift.close", title: "Close an independently reconciled cash shift",
  input: CloseShiftInput, output: Id, independentOf: ["assigned_cashier_id"],
  slice: [
    { name: "account", type: FinancialAccount, key: { input: "id" } },
    { name: "inspection", type: CashCountInspection, key: { input: "inspection_id" } },
  ],
  preconditions: [Norn.expression(Schema.Struct({ input: CloseShiftInput, slice: CloseShiftSlice }), ctx =>
    ctx.slice.account.shift_status === "counted" &&
    ctx.slice.inspection.financial_account_id === ctx.input.id &&
    ctx.slice.inspection.shift_number === ctx.slice.account.shift_number &&
    ctx.slice.inspection.count_status === "reconciled")],
  effect: { kind: "fire_transition", type: CashCountInspection, objectIdField: "inspection_id",
    lifecycle: "count_status", transition: "close" },
  synchronousRule: CloseCountedAccount,
  writes: [{ type: CashCountInspection, change: "modified" }, { type: FinancialAccount, change: "modified" }],
})

const RequestPayoutInput = Schema.Struct({
  id: Schema.String, payout_ref: Schema.String, provider_id: Schema.String, receiver_id: Schema.String,
  financial_account_id: Schema.String, due_at: Norn.timestamp("utc"), quantity: Money, currency: Schema.String,
  destination_hash: Schema.String, requested_by: Schema.String,
})
export const RequestPayout = Norn.action({
  version, scopeRequired: scope, access, idempotent: true, ledgered: true,
  id: "treasury.payout.request", title: "Request a payout",
  input: RequestPayoutInput, output: Id, fromCaller: ["requested_by"],
  slice: [
    { name: "provider", type: party, key: { input: "provider_id" } },
    { name: "receiver", type: party, key: { input: "receiver_id" } },
    { name: "account", type: FinancialAccountResource, key: { input: "financial_account_id" } },
  ],
  createLinks: [
    { link: "provider", targetType: party, targetIdField: "provider_id" },
    { link: "receiver", targetType: party, targetIdField: "receiver_id" },
    { link: "resource", targetType: FinancialAccountResource, targetIdField: "financial_account_id" },
  ],
  preconditions: [Norn.expression(Schema.Struct({ input: RequestPayoutInput, slice: Schema.Struct({ account: AccountCurrency }) }), c =>
    c.input.currency !== "" && c.input.currency === c.slice.account.currency && c.input.quantity > 0 &&
    c.input.payout_ref.trim() !== "" && c.input.destination_hash.trim() !== "")],
  effect: { kind: "upsert_input_object", type: PayoutCommitment, objectIdField: "id", writeMode: { kind: "create_only" } },
  writes: [{ type: PayoutCommitment, change: "created" }],
})

const PayoutSnapshot = Schema.Struct({
  id: Schema.String, payout_ref: Schema.String, financial_account_id: Schema.String,
  provider_id: Schema.String, receiver_id: Schema.String, status: Schema.Literals(commitmentStatuses),
  payout_stage: Schema.Literals(payoutStages), due_at: Norn.timestamp("utc"), quantity: Money,
  currency: Schema.String, destination_hash: Schema.String, requested_by: Schema.String,
  unit: Schema.optionalKey(Schema.NullOr(Schema.String)),
  approved_by: Schema.optionalKey(Schema.NullOr(Schema.String)),
  dispatch_ref: Schema.optionalKey(Schema.NullOr(Schema.String)),
  dispatched_at: Schema.optionalKey(Schema.NullOr(Norn.timestamp("utc"))),
  dispatched_by: Schema.optionalKey(Schema.NullOr(Schema.String)),
  settlement_evidence_id: Schema.optionalKey(Schema.NullOr(Schema.String)),
})

const EvidenceSnapshot = Schema.Struct({
  id: Schema.String,
  financial_account_id: Schema.String,
  source_system: Schema.String,
  source_ref: Schema.String,
  dispatch_ref: Schema.optionalKey(Schema.NullOr(Schema.String)),
  observed_at: Norn.timestamp("utc"),
  recorded_at: Norn.timestamp("utc"),
  recorded_by: Schema.String,
  booking_date: Norn.date(),
  amount: Money,
  currency: Schema.String,
  direction: Schema.Literals(directions),
  observation_id: Schema.String,
  source_record: Schema.String,
  phenomenon_time: Schema.optionalKey(Schema.NullOr(Schema.Int)),
  result_time: Schema.NullOr(Schema.Int),
  knowledge_frontier: Schema.optionalKey(Schema.NullOr(Schema.Int)),
  issuer: Schema.String,
  source_version: Schema.String,
  digest: Schema.String,
  accepted_at: Schema.Int,
})

const statusTransitions = ["promise", "fulfil", "breach", "cancel"] as const
const StatusTransitionInput = Schema.Struct({ id: Schema.String, status_transition: Schema.String })
export const AdvanceCommitment = Norn.decision({
  id: "treasury.payout.advance_commitment", title: "Advance the native commitment lifecycle", version,
  contract: "decide", scopeRequired: scope,
  input: Schema.Struct({
    slice: Schema.Struct({ payout: PayoutSnapshot, evidence: Schema.optionalKey(EvidenceSnapshot) }),
    event: Schema.Struct({ input: Schema.Struct({ id: Schema.String, status_transition: Schema.Literals(statusTransitions),
      approved_by: Schema.optionalKey(Schema.String), settlement_evidence_id: Schema.optionalKey(Schema.String),
      settled_by: Schema.optionalKey(Schema.String) }), actor: Schema.String, operationId: Schema.String }),
  }),
  output: Schema.Struct({
    facts: Schema.Array(Schema.Struct({ op: Schema.Literal("transition"), objectType: Schema.Literal("treasury.PayoutCommitment"),
      key: Schema.String, lifecycle: Schema.Literal("status"), transition: Schema.Literals(statusTransitions) })),
    commands: Schema.Array(Empty), timers: Schema.Array(Empty),
  }),
}, c => ({
  facts: [{ op: "transition", objectType: "treasury.PayoutCommitment", key: c.event.input.id,
    lifecycle: "status", transition: c.event.input.status_transition }],
  commands: [], timers: [],
}))

const payoutWrite = { type: PayoutCommitment, change: "modified" } as const
const payoutSlice = { name: "payout", type: PayoutCommitment, key: { input: "id" } } as const
const ApproveInput = Schema.Struct({ id: Schema.String, status_transition: Schema.String, approved_by: Schema.String })

export const ApprovePayout = Norn.action({
  version, scopeRequired: scope, access, idempotent: true, ledgered: true,
  id: "treasury.payout.approve", title: "Approve a payout from a different requester",
  input: ApproveInput, output: Id, fromCaller: ["approved_by"], independentOf: ["requested_by"], slice: [payoutSlice],
  derive: [{ field: "status_transition", inputRequired: false, expression: Norn.expression(Id, () => "promise") }],
  preconditions: [Norn.expression(Schema.Struct({ input: ApproveInput,
    slice: Schema.Struct({ payout: Schema.Struct({ requested_by: Schema.String }) }) }), c =>
    c.input.approved_by !== c.slice.payout.requested_by)],
  effect: { kind: "fire_transition", type: PayoutCommitment, objectIdField: "id", lifecycle: "payout_stage", transition: "approve",
    setFields: { approved_by: "approved_by" } },
  synchronousRule: AdvanceCommitment, writes: [payoutWrite],
})

const DispatchInput = Schema.Struct({
  id: Schema.String, dispatch_ref: Schema.String, observed_at: Norn.timestamp("utc"), booking_date: Norn.date(),
  currency: Schema.String, digest: Schema.String, dispatch_line_id: Schema.String, dispatched_by: Schema.String,
  recorded_at: Norn.timestamp("utc"), accepted_at: Schema.Int,
})
const DispatchSlice = Schema.Struct({
  payout: PayoutSnapshot,
})
export const RecordDispatchEvidence = Norn.decision({
  id: "treasury.payout.record_dispatch", title: "Record the unique payout dispatch as evidence", version,
  contract: "decide", scopeRequired: scope,
  input: Schema.Struct({
    slice: DispatchSlice,
    event: Schema.Struct({ input: DispatchInput, actor: Schema.String, operationId: Schema.String }),
  }),
  output: Schema.Struct({
    facts: Schema.Array(Schema.Struct({ op: Schema.Literal("create"), objectType: Schema.Literal("treasury.BankStatementLine"),
      key: Schema.String, values: EvidenceSnapshot })),
    commands: Schema.Array(Empty), timers: Schema.Array(Empty),
  }),
}, c => ({
  facts: [{ op: "create", objectType: "treasury.BankStatementLine", key: c.event.input.dispatch_line_id,
    values: {
      id: c.event.input.dispatch_line_id, source_system: "dispatch", issuer: "dispatch", source_version: "1",
      source_ref: c.event.input.dispatch_ref, dispatch_ref: c.event.input.dispatch_ref,
      financial_account_id: c.slice.payout.financial_account_id, currency: c.slice.payout.currency,
      amount: c.slice.payout.quantity, direction: "debit", booking_date: c.event.input.booking_date,
      observed_at: c.event.input.observed_at, recorded_at: c.event.input.recorded_at, recorded_by: c.event.input.dispatched_by,
      observation_id: c.event.input.dispatch_line_id, source_record: c.event.input.dispatch_ref,
      result_time: c.event.input.accepted_at, accepted_at: c.event.input.accepted_at,
      phenomenon_time: null, knowledge_frontier: null, digest: c.event.input.digest,
    } }],
  commands: [], timers: [],
}))

const recordedAt = { field: "recorded_at", inputRequired: false, expression: Norn.commitTime() } as const
const acceptedAt = { field: "accepted_at", inputRequired: false, expression: Norn.commitTimeMillis() } as const

export const DispatchPayout = Norn.action({
  version, scopeRequired: scope, access, idempotent: true, ledgered: true,
  id: "treasury.payout.dispatch", title: "Dispatch an approved payout",
  input: DispatchInput, output: Id, fromCaller: ["dispatched_by"], independentOf: ["requested_by"], slice: [payoutSlice],
  derive: [
    recordedAt, acceptedAt,
    { field: "dispatch_line_id", inputRequired: false, expression: Norn.expression(Id, i => "dispatch:" + i.id) },
  ],
  preconditions: [Norn.expression(Schema.Struct({ input: DispatchInput, slice: DispatchSlice }), c =>
    c.input.currency !== "" && c.input.currency === c.slice.payout.currency &&
    c.input.dispatch_ref.trim() !== "" && c.input.digest.trim() !== "" &&
    Norn.timestampAtOrBefore(c.input.observed_at, c.input.recorded_at))],
  effect: { kind: "fire_transition", type: PayoutCommitment, objectIdField: "id", lifecycle: "payout_stage", transition: "dispatch",
    setFields: { dispatch_ref: "dispatch_ref", dispatched_at: "observed_at", dispatched_by: "dispatched_by" } },
  synchronousRule: RecordDispatchEvidence,
  writes: [payoutWrite, { type: BankStatementLine, change: "created" }],
})

const RecordLineInput = Schema.Struct({
  id: Schema.String, financial_account_id: Schema.String, source_system: Schema.String, source_ref: Schema.String,
  dispatch_ref: Schema.optionalKey(Schema.NullOr(Schema.String)), source_version: Schema.String, digest: Schema.String,
  booking_date: Norn.date(), observed_at: Norn.timestamp("utc"), recorded_at: Norn.timestamp("utc"), recorded_by: Schema.String,
  accepted_at: Schema.Int, result_time: Schema.Int, observation_id: Schema.String, source_record: Schema.String, issuer: Schema.String,
  currency: Schema.String, amount: Money, direction: Schema.Literals(directions),
})
export const RecordStatementLine = Norn.action({
  version, scopeRequired: scope, access, idempotent: true, ledgered: true,
  id: "treasury.statement.record", title: "Record bank or provider statement evidence",
  input: RecordLineInput, output: Id, fromCaller: ["recorded_by"],
  slice: [{ name: "account", type: FinancialAccountResource, key: { input: "financial_account_id" } }],
  derive: [
    recordedAt, acceptedAt,
    { field: "result_time", inputRequired: false, expression: Norn.commitTimeMillis() },
    { field: "observation_id", inputRequired: false, expression: Norn.expression(Id, i => i.id) },
    { field: "source_record", inputRequired: false, expression: Norn.expression(RecordLineInput, i => i.source_ref) },
    { field: "issuer", inputRequired: false, expression: Norn.expression(RecordLineInput, i => i.source_system) },
  ],
  preconditions: [
    Norn.expression(Schema.Struct({ input: RecordLineInput, slice: Schema.Struct({ account: AccountCurrency }) }), c =>
      c.input.currency !== "" && c.input.currency === c.slice.account.currency),
    Norn.expression(Schema.Struct({ input: RecordLineInput }), c => c.input.amount > 0),
    Norn.expression(Schema.Struct({ input: RecordLineInput }), c =>
      c.input.source_system !== "" && c.input.source_system !== "dispatch" && c.input.source_ref !== "" &&
      c.input.source_version !== "" && c.input.digest !== ""),
  ],
  effect: { kind: "upsert_input_object", type: BankStatementLine, objectIdField: "id", writeMode: { kind: "create_only" } },
  writes: [{ type: BankStatementLine, change: "created" }],
})

const SettleInput = Schema.Struct({
  id: Schema.String, status_transition: Schema.String, settlement_evidence_id: Schema.String, settled_by: Schema.String,
})
const SettlementSlice = Schema.Struct({
  payout: Schema.Struct({ financial_account_id: Schema.String, dispatch_ref: Schema.NullOr(Schema.String),
    dispatched_at: Schema.NullOr(Norn.timestamp("utc")), currency: Schema.String, quantity: Money,
    requested_by: Schema.String, dispatched_by: Schema.optionalKey(Schema.NullOr(Schema.String)) }),
  evidence: Schema.Struct({ financial_account_id: Schema.String, source_system: Schema.String,
    dispatch_ref: Schema.NullOr(Schema.String), direction: Schema.Literals(directions), currency: Schema.String, amount: Money,
    observed_at: Norn.timestamp("utc"), recorded_at: Norn.timestamp("utc"), recorded_by: Schema.String }),
})
export const SettlePayout = Norn.action({
  version, scopeRequired: scope, access, idempotent: true, ledgered: true,
  id: "treasury.payout.settle", title: "Settle a payout against independent statement evidence",
  input: SettleInput, output: Id, fromCaller: ["settled_by"],
  slice: [payoutSlice, { name: "evidence", type: BankStatementLine, key: { input: "settlement_evidence_id" } }],
  derive: [{ field: "status_transition", inputRequired: false, expression: Norn.expression(Id, () => "fulfil") }],
  preconditions: [
    Norn.expression(Schema.Struct({ slice: SettlementSlice }), c =>
      c.slice.payout.dispatch_ref !== null && (c.slice.payout.dispatch_ref ?? "") === (c.slice.evidence.dispatch_ref ?? "") &&
      c.slice.evidence.source_system !== "dispatch" && c.slice.evidence.direction === "debit" &&
      c.slice.evidence.recorded_by !== "" && (c.slice.payout.dispatched_by ?? "") !== "" &&
      c.slice.evidence.recorded_by !== c.slice.payout.requested_by &&
      c.slice.evidence.recorded_by !== (c.slice.payout.dispatched_by ?? "") &&
      c.slice.evidence.financial_account_id === c.slice.payout.financial_account_id &&
      c.slice.evidence.currency === c.slice.payout.currency && c.slice.evidence.amount === c.slice.payout.quantity &&
      c.slice.payout.dispatched_at !== null && Norn.timestampAtOrBefore(c.slice.payout.dispatched_at ?? c.slice.evidence.observed_at, c.slice.evidence.observed_at) &&
      Norn.timestampAtOrBefore(c.slice.evidence.observed_at, c.slice.evidence.recorded_at)),
    Norn.expression(Schema.Struct({ input: SettleInput, slice: SettlementSlice }), c =>
      c.slice.evidence.recorded_by !== c.input.settled_by),
  ],
  effect: { kind: "fire_transition", type: PayoutCommitment, objectIdField: "id", lifecycle: "payout_stage", transition: "settle",
    setFields: { settlement_evidence_id: "settlement_evidence_id" } },
  synchronousRule: AdvanceCommitment, writes: [payoutWrite],
})

export const FailPayout = Norn.action({
  version, scopeRequired: scope, access, idempotent: true, ledgered: true,
  id: "treasury.payout.fail", title: "Record a breached payout commitment",
  input: StatusTransitionInput, output: Id, slice: [payoutSlice],
  derive: [{ field: "status_transition", inputRequired: false, expression: Norn.expression(Id, () => "breach") }],
  effect: { kind: "fire_transition", type: PayoutCommitment, objectIdField: "id", lifecycle: "payout_stage", transition: "fail" },
  synchronousRule: AdvanceCommitment, writes: [payoutWrite],
})

export const CancelPayout = Norn.action({
  version, scopeRequired: scope, access, idempotent: true, ledgered: true,
  id: "treasury.payout.cancel", title: "Cancel an undispatched payout",
  input: StatusTransitionInput, output: Id, independentOf: ["requested_by"], slice: [payoutSlice],
  derive: [{ field: "status_transition", inputRequired: false, expression: Norn.expression(Id, () => "cancel") }],
  effect: { kind: "fire_transition", type: PayoutCommitment, objectIdField: "id", lifecycle: "payout_stage", transition: "cancel" },
  synchronousRule: AdvanceCommitment, writes: [payoutWrite],
})

const TreasuryRuleInput = Schema.Struct({
  id: Schema.String,
  authority: Schema.String,
  modality: Schema.Literals(["obligation", "permission", "prohibition"]),
  summary: Schema.String,
  entity_id: Schema.String,
  role_scope: Schema.String,
  single_approval_limit: Money,
  dual_approval_limit: Money,
  currency: Schema.String,
  active: Schema.Boolean,
})

export const RecordTreasuryRule = Norn.action({
  version, scopeRequired: scope, access, idempotent: true, ledgered: true,
  id: "treasury.rule.record", title: "Record a treasury spend rule",
  input: TreasuryRuleInput, output: Id,
  effect: { kind: "upsert_input_object", type: TreasuryRule, objectIdField: "id", writeMode: { kind: "create_only" } },
  writes: [{ type: TreasuryRule, change: "created" }],
})

const operator = "treasury_operator"
const approver = "treasury_approver"
const reconciler = "treasury_reconciler"
const cashier = "cashier"
const bankFeedIngester = "bank_feed_ingester"
const readers = [operator, approver, reconciler, "auditor"]

export const TreasuryAccess = Norn.access({
  id: "treasury.access", title: "Scoped treasury permissions", version,
  rules: [
    { ruleId: "slice_parties", resourceType: party, actions: ["norn.read.slice"], scope: policyScope,
      allOf: [{ role: { anyOf: [operator] } }] },
    { ruleId: "slice_facilities", resourceType: facility, actions: ["norn.read.slice"], scope: policyScope,
      allOf: [{ role: { anyOf: [operator] } }] },
    { ruleId: "slice_accounts", resourceType: FinancialAccount, actions: ["norn.read.slice"], scope: policyScope,
      allOf: [{ role: { anyOf: [operator, reconciler, cashier] } }] },
    { ruleId: "slice_account_resource", resourceType: FinancialAccountResource, actions: ["norn.read.slice"], scope: policyScope,
      allOf: [{ role: { anyOf: [operator, bankFeedIngester] } }] },
    { ruleId: "read_account_resource", resourceType: FinancialAccountResource, actions: ["norn.read"], scope: policyScope,
      allOf: [{ role: { anyOf: [reconciler] } }] },
    { ruleId: "read_counted_account", resourceType: FinancialAccount, actions: ["norn.read"], scope: policyScope,
      allOf: [{ role: { anyOf: [reconciler] } }, { resource: { name: "shift_status", op: "eq", value: "counted" } }] },
    { ruleId: "read_closed_account", resourceType: FinancialAccount, actions: ["norn.read"], scope: policyScope,
      allOf: [{ role: { anyOf: [reconciler] } }, { resource: { name: "shift_status", op: "eq", value: "closed" } }] },
    { ruleId: "slice_statements", resourceType: BankStatementLine, actions: ["norn.read.slice"], scope: policyScope,
      allOf: [{ role: { anyOf: [reconciler] } }] },
    { ruleId: "read_statements", resourceType: BankStatementLine, actions: ["norn.read"], scope: policyScope,
      allOf: [{ role: { anyOf: readers } }] },
    { ruleId: "slice_payouts", resourceType: PayoutCommitment, actions: ["norn.read.slice"], scope: policyScope,
      allOf: [{ role: { anyOf: [operator, approver, reconciler] } }] },
    { ruleId: "read_payouts", resourceType: PayoutCommitment, actions: ["norn.read"], scope: policyScope,
      allOf: [{ role: { anyOf: readers } }] },
    { ruleId: "slice_counts", resourceType: CashCountInspection, actions: ["norn.read.slice"], scope: policyScope,
      allOf: [{ role: { anyOf: [reconciler] } }] },
    { ruleId: "read_counts", resourceType: CashCountInspection, actions: ["norn.read"], scope: policyScope,
      allOf: [{ role: { anyOf: [reconciler, "auditor"] } }] },
    { ruleId: "read_rules", resourceType: TreasuryRule, actions: ["norn.read"], scope: policyScope,
      allOf: [{ role: { anyOf: readers } }] },
    { ruleId: "register_account", resourceType: FinancialAccount, actions: [RegisterAccount], scope: policyScope,
      allOf: [{ role: { anyOf: [operator] } }] },
    { ruleId: "register_account_resource", resourceType: FinancialAccountResource, actions: [RegisterAccount], scope: policyScope,
      allOf: [{ role: { anyOf: [operator] } }] },
    { ruleId: "manage_shift", resourceType: FinancialAccount, actions: [OpenShift, CloseShift], scope: policyScope,
      allOf: [{ role: { anyOf: [reconciler] } }] },
    { ruleId: "count_shift", resourceType: FinancialAccount, actions: [SubmitCount], scope: policyScope,
      allOf: [{ role: { anyOf: [cashier] } }] },
    { ruleId: "submit_count", resourceType: CashCountInspection, actions: [SubmitCount], scope: policyScope,
      allOf: [{ role: { anyOf: [cashier] } }] },
    { ruleId: "reconcile_count", resourceType: CashCountInspection, actions: [ReconcileCount, CloseShift], scope: policyScope,
      allOf: [{ role: { anyOf: [reconciler] } }] },
    { ruleId: "record_statement", resourceType: BankStatementLine, actions: [RecordStatementLine], scope: policyScope,
      allOf: [{ role: { anyOf: [bankFeedIngester] } }] },
    { ruleId: "record_dispatch", resourceType: BankStatementLine, actions: [DispatchPayout], scope: policyScope,
      allOf: [{ role: { anyOf: [operator] } }] },
    { ruleId: "operate_payout", resourceType: PayoutCommitment, actions: [RequestPayout, DispatchPayout, CancelPayout], scope: policyScope,
      allOf: [{ role: { anyOf: [operator] } }] },
    { ruleId: "approve_payout", resourceType: PayoutCommitment, actions: [ApprovePayout], scope: policyScope,
      allOf: [{ role: { anyOf: [approver] } }] },
    { ruleId: "resolve_payout", resourceType: PayoutCommitment, actions: [SettlePayout, FailPayout], scope: policyScope,
      allOf: [{ role: { anyOf: [reconciler] } }] },
    { ruleId: "record_rule", resourceType: TreasuryRule, actions: [RecordTreasuryRule], scope: policyScope,
      allOf: [{ role: { anyOf: [approver] } }] },
  ],
})
