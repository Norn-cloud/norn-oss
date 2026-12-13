import { Norn } from "@norn/authoring"
import { Schema } from "effect"

const version = "1.0.0"
const scope = ["orgId", "environmentId"] as const
const policyScope = { dimensions: ["org", "environment"] } as const
const access = { artifactId: "work.access.policy", version }
const partyPin = { artifactId: "directory.Party.entity", version, kind: "entity" } as const
const agreementPin = { artifactId: "directory.Agreement.entity", version, kind: "entity" } as const
const facilityPin = { artifactId: "directory.Facility.entity", version, kind: "entity" } as const
const inspectionPin = { artifactId: "gov.Inspection.entity", version: "0.1.0", kind: "entity" } as const
const markingsPin = { artifactId: "directory.ifc.markings", version, kind: "entity" } as const
const unitsPin = { artifactId: "core.units", version: "1.0.0", kind: "entity" } as const
const Id = Schema.Struct({ id: Schema.String })
const one = { to: "one", from: "many", required: true } as const
const code = Norn.ref("core.code")
const instant = Norn.ref("core.time.instant")
const date = Norn.ref("iso8601.date")
const money = Norn.decimal(6)
const netPay = Norn.ref("core.money_amount", { unitSource: ["currency"], additivity: { kind: "additive" } })
const hours = Norn.decimal(4, { unit: { system: "ucum", code: "h" }, additivity: { kind: "additive" } })
const leaveDays = Norn.decimal(4, { unit: { system: "ucum", code: "d" }, additivity: { kind: "additive" } })

const effortKinds = ["shift", "repair", "production", "melt", "task"] as const
const entryKinds = ["attendance", "leave_accrual", "leave_debit", "leave_correction", "overtime"] as const
const approvalKinds = ["leave", "shift_swap", "roster", "attendance_exception"] as const
const inspectionKinds = ["repair", "quality", "safety"] as const
const inspectionOutcomes = ["passed", "failed", "conditional"] as const
const policyKinds = ["labour", "leave_accrual", "payroll", "commission"] as const

export const EffortKind = Norn.vocabulary({ name: "work.effort_kind", title: "Work effort kind", version, values: effortKinds })
export const EntryKind = Norn.vocabulary({ name: "work.entry_kind", title: "Time entry kind", version, values: entryKinds })
export const WorkApprovalKind = Norn.vocabulary({ name: "work.work_approval_kind", title: "Work approval kind", version, values: approvalKinds })
export const WorkInspectionKind = Norn.vocabulary({ name: "work.work_inspection_kind", title: "Work inspection kind", version, values: inspectionKinds })
export const WorkPolicyKind = Norn.vocabulary({ name: "work.work_policy_kind", title: "Work policy kind", version, values: policyKinds })

const timezone = Schema.NullOr(Norn.ref("core.time.iana_timezone"))

const WorkEffortInput = Schema.Struct({
  id: Schema.String,
  effort_code: Schema.String,
  effort_kind: Schema.Literals(effortKinds),
  facility_id: Schema.String,
  branch_code: Schema.String,
  assigned_party_id: Schema.String,
  starts_at: Norn.timestamp("utc"),
  ends_at: Norn.timestamp("utc"),
  timezone: Schema.NullOr(Schema.String),
  prepared_by: Schema.String,
})

export const WorkEffort = Norn.type({
  name: "work.WorkEffort", title: "Work effort", version, role: "happening",
  implements: ["core.TimeInterval"], consumption: "affine",
  dependencies: [partyPin, facilityPin],
  properties: Schema.Struct({
    id: Schema.String,
    effort_code: code,
    effort_kind: Norn.ref("work.effort_kind"),
    facility_id: Schema.String,
    branch_code: code,
    assigned_party_id: Schema.String,
    starts_at: instant,
    ends_at: instant,
    timezone,
    status: Schema.Literals(["planned", "in_progress", "completed", "cancelled"]),
    prepared_by: Schema.String,
  }),
  defaults: { status: "planned" },
  protected: ["prepared_by"],
  identity: [{ name: "primary", properties: ["id"] }],
  links: [
    { id: "facility", target: "directory.Facility", cardinality: one },
    { id: "assigned_party", target: "directory.Party", cardinality: one },
  ],
  lifecycles: [{
    property: "status", initial: ["planned"], terminal: ["completed", "cancelled"],
    immutable: ["completed", "cancelled"],
    endings: { completed: "completed", cancelled: "cancelled" },
    transitions: [
      { id: "start", from: ["planned"], to: "in_progress" },
      { id: "complete", from: ["in_progress"], to: "completed" },
      { id: "cancel", from: ["planned", "in_progress"], to: "cancelled" },
    ],
  }],
})

const TimeEntryInput = Schema.Struct({
  id: Schema.String,
  party_id: Schema.String,
  facility_id: Schema.String,
  branch_code: Schema.String,
  effort_id: Schema.optionalKey(Schema.NullOr(Schema.String)),
  entry_kind: Schema.Literals(entryKinds),
  starts_at: Norn.timestamp("utc"),
  ends_at: Norn.timestamp("utc"),
  timezone: Schema.NullOr(Schema.String),
  hours,
  leave_days_delta: leaveDays,
  recorded_by: Schema.String,
})

export const TimeEntry = Norn.type({
  name: "work.TimeEntry", title: "Time entry", version, role: "happening",
  implements: ["core.TimeInterval"], immutable: true,
  dependencies: [partyPin, facilityPin, unitsPin],
  properties: Schema.Struct({
    id: Schema.String,
    party_id: Schema.String,
    facility_id: Schema.String,
    branch_code: code,
    effort_id: Schema.NullOr(Schema.String),
    entry_kind: Norn.ref("work.entry_kind"),
    starts_at: instant,
    ends_at: instant,
    timezone,
    hours,
    leave_days_delta: leaveDays,
    recorded_by: Schema.String,
  }),
  protected: ["recorded_by"],
  identity: [{ name: "primary", properties: ["id"] }],
  links: [
    { id: "party", target: "directory.Party", cardinality: one },
    { id: "facility", target: "directory.Facility", cardinality: one },
  ],
})

const PayrollRunInput = Schema.Struct({
  id: Schema.String,
  run_code: Schema.String,
  period_start: Norn.date(),
  period_end: Norn.date(),
  facility_id: Schema.String,
  provider_id: Schema.String,
  receiver_id: Schema.String,
  due_at: Norn.timestamp("utc"),
  quantity: money,
  currency: Schema.String,
  prepared_by: Schema.String,
})

const PayrollRunFields = Schema.Struct({
  id: Schema.String,
  run_code: code,
  period_start: date,
  period_end: date,
  facility_id: Schema.String,
  provider_id: Schema.String,
  receiver_id: Schema.String,
  status: Schema.Literals(["requested", "promised", "fulfilled", "cancelled", "breached"]),
  approval_state: Schema.Literals(["pending", "approved"]),
  due_at: Norn.ref("iso8601.timestamp"),
  quantity: Norn.ref("core.quantity"),
  unit: Schema.NullOr(Norn.ref("ucum.unit_code")),
  currency: Schema.NullOr(code),
  prepared_by: Schema.String,
  approved_by: Schema.String,
})

export const PayrollRun = Norn.type({
  name: "work.PayrollRun", title: "Payroll run", version, role: "happening",
  implements: ["core.Commitment"], consumption: "affine",
  dependencies: [partyPin, facilityPin], properties: PayrollRunFields,
  defaults: { status: "requested", approval_state: "pending", approved_by: "" },
  protected: ["prepared_by"],
  identity: [{ name: "primary", properties: ["id"] }],
  links: [
    { id: "facility", target: "directory.Facility", cardinality: one },
    { id: "provider", target: "directory.Party", cardinality: one },
    { id: "receiver", target: "directory.Party", cardinality: one },
    { id: "resource", target: "core.Resource", cardinality: { to: "one", from: "many" } },
  ],
  lifecycles: [{
    property: "approval_state", initial: ["pending"], terminal: ["approved"],
    endings: { approved: "completed" },
    transitions: [{ id: "approve", from: ["pending"], to: "approved" }],
  }],
})

// Keep the spendable balance payroll-only. Auditors could otherwise recover a
// payslip amount by comparing two reads of the run after successive claims.
export const PayrollRunBudget = Norn.type({
  name: "work.PayrollRunBudget", title: "Payroll run capacity", version, implements: ["core.Resource"],
  dependencies: [partyPin],
  properties: Schema.Struct({
    id: Schema.String, resource_code: code, quantity: Norn.ref("core.quantity"),
    remaining_amount: money, currency: Schema.NullOr(code),
    unit: Schema.NullOr(Norn.ref("ucum.unit_code")),
    valuation_method: Schema.NullOr(Schema.Literals(["fifo", "moving_average"])),
  }),
  identity: [{ name: "primary", properties: ["id"] }],
  immutableAfterCreate: ["resource_code", "quantity", "currency"],
  links: [
    { id: "owner", target: "directory.Party", cardinality: { to: "one", from: "many" } },
    { id: "custodian", target: "directory.Party", cardinality: { to: "one", from: "many" } },
  ],
})

const PayslipInput = Schema.Struct({
  id: Schema.String,
  payroll_run_id: Schema.String,
  employment_agreement_id: Schema.String,
  employee_id: Schema.String,
  employer_id: Schema.String,
  branch_code: Schema.String,
  gross_amount: Norn.decimal(6),
  deductions_amount: Norn.decimal(6),
  commission_amount: Norn.decimal(6),
  advance_recovery_amount: Norn.decimal(6),
  amount: Norn.decimal(6),
  currency: Schema.String,
  due_date: Norn.date(),
})

export const Payslip = Norn.type({
  name: "work.Payslip", title: "Payslip", version, implements: ["core.Claim"], consumption: "affine",
  dependencies: [partyPin, agreementPin, markingsPin],
  properties: Schema.Struct({
    id: Schema.String,
    payroll_run_id: Schema.String,
    employment_agreement_id: Schema.NullOr(Schema.String),
    employee_id: Schema.String,
    employer_id: Schema.String,
    branch_code: code,
    gross_amount: money,
    deductions_amount: money,
    commission_amount: money,
    advance_recovery_amount: money,
    amount: netPay,
    currency: code,
    due_date: date,
    status: Schema.Literals(["draft", "approved", "paid"]),
  }),
  defaults: { status: "approved" },
  propertyMarkings: {
    gross_amount: ["payroll_comp"],
    deductions_amount: ["payroll_comp"],
    commission_amount: ["payroll_comp"],
    advance_recovery_amount: ["payroll_comp"],
    amount: ["payroll_comp"],
  },
  identity: [
    { name: "primary", properties: ["id"] },
    { name: "employee_per_run", properties: ["payroll_run_id", "employee_id"] },
  ],
  links: [
    { id: "creditor", target: "directory.Party", cardinality: one },
    { id: "debtor", target: "directory.Party", cardinality: one },
    { id: "arises_from", target: PayrollRun, cardinality: one },
    { id: "employment_agreement", target: "directory.Agreement", cardinality: { to: "one", from: "many" } },
  ],
  lifecycles: [{
    property: "status", initial: ["draft", "approved"], terminal: ["paid"], immutable: ["paid"],
    endings: { paid: "completed" },
    transitions: [
      { id: "approve", from: ["draft"], to: "approved" },
      { id: "pay", from: ["approved"], to: "paid" },
    ],
  }],
})

const ApprovalInput = Schema.Struct({
  id: Schema.String,
  approval_kind: Schema.Literals(approvalKinds),
  subject_ref: Schema.String,
  branch_code: Schema.String,
  requester_principal: Schema.String,
  rationale: Schema.NullOr(Schema.String),
})

export const WorkApproval = Norn.type({
  name: "work.WorkApproval", title: "Work approval", version, extends: "gov.Approval", consumption: "affine",
  properties: Schema.Struct({
    id: Schema.String,
    subject_ref: Schema.String,
    requester_principal: Schema.String,
    rationale: Schema.NullOr(Schema.String),
    approval_kind: Norn.ref("work.work_approval_kind"),
    branch_code: code,
    approver_principal: Schema.String,
    decision: Schema.Literals(["pending", "approved", "rejected"]),
  }),
  defaults: { approver_principal: "", decision: "pending" },
  protected: ["requester_principal"],
  lifecycles: [{
    property: "decision", initial: ["pending"], terminal: ["approved", "rejected"],
    immutable: ["approved", "rejected"],
    endings: { approved: "completed", rejected: "cancelled" },
    transitions: [
      { id: "approve", from: ["pending"], to: "approved" },
      { id: "reject", from: ["pending"], to: "rejected" },
    ],
  }],
})

const InspectionInput = Schema.Struct({
  id: Schema.String,
  inspector_principal: Schema.String,
  target_ref: Schema.String,
  outcome: Schema.Literals(inspectionOutcomes),
  inspection_kind: Schema.Literals(inspectionKinds),
  branch_code: Schema.String,
})

export const WorkInspection = Norn.type({
  name: "work.WorkInspection", title: "Work inspection", version, extends: "gov.Inspection",
  immutable: true, dependencies: [inspectionPin],
  properties: Schema.Struct({
    id: Schema.String,
    inspector_principal: Schema.String,
    target_ref: Schema.String,
    outcome: Schema.Literals(inspectionOutcomes),
    inspection_kind: Norn.ref("work.work_inspection_kind"),
    branch_code: code,
  }),
  protected: ["inspector_principal"],
})

const WorkPolicyInput = Schema.Struct({
  id: Schema.String,
  policy_kind: Schema.Literals(policyKinds),
  authority: Schema.String,
  modality: Schema.Literals(["obligation", "permission", "prohibition"]),
  summary: Schema.String,
  branch_code: Schema.String,
  active: Schema.Boolean,
})

export const WorkPolicy = Norn.type({
  name: "work.WorkPolicy", title: "Work policy", version, extends: "gov.Norm",
  properties: Schema.Struct({
    id: Schema.String,
    authority: Schema.String,
    modality: Schema.Literals(["obligation", "permission", "prohibition"]),
    summary: Schema.String,
    active: Schema.Boolean,
    policy_kind: Norn.ref("work.work_policy_kind"),
    branch_code: code,
  }),
})

export const PayrollIndependence = Norn.law("independent_approver", {
  on: PayrollRun,
  must: run => run.approved_by !== run.prepared_by &&
    (run.approval_state !== "approved" || run.approved_by !== "") &&
    ((run.status !== "promised" && run.status !== "fulfilled") || run.approval_state === "approved"),
  because: "A promise requires an approver independent of the preparer.",
})

export const PayrollPeriod = Norn.law("ordered_period", {
  on: PayrollRun,
  must: run => Norn.daysBetween(run.period_start, run.period_end) >= 0,
  because: "A payroll period ends on or after its first day.",
})

export const ApprovalIndependence = Norn.law("independent_approver", {
  on: WorkApproval,
  must: approval => approval.approver_principal !== approval.requester_principal &&
    (approval.decision === "pending" || approval.approver_principal !== ""),
  because: "A decision requires an approver independent of the requester.",
})

export const PayslipNetPay = Norn.law("net_pay", {
  on: Payslip,
  must: slip => slip.gross_amount >= 0 && slip.commission_amount >= 0 &&
    slip.deductions_amount >= 0 && slip.advance_recovery_amount >= 0 &&
    slip.amount === slip.gross_amount + slip.commission_amount - slip.deductions_amount - slip.advance_recovery_amount,
  because: "Net pay equals gross pay plus commissions less deductions and advance recovery.",
})

export const PlanEffort = Norn.action({
  id: "work.work_effort.plan", title: "Plan a work effort", version, scopeRequired: scope, access,
  input: WorkEffortInput, output: Id, fromCaller: ["prepared_by"], idempotent: true, ledgered: true,
  slice: [
    { name: "facility", type: "directory.Facility", key: { input: "facility_id" } },
    { name: "party", type: "directory.Party", key: { input: "assigned_party_id" } },
  ],
  createLinks: [
    { link: "facility", targetType: "directory.Facility", targetIdField: "facility_id" },
    { link: "assigned_party", targetType: "directory.Party", targetIdField: "assigned_party_id" },
  ],
  effect: { kind: "upsert_input_object", type: WorkEffort, objectIdField: "id", writeMode: { kind: "create_only" } },
  writes: [{ type: WorkEffort, change: "created" }],
})

export const StartEffort = Norn.action({
  id: "work.work_effort.start", title: "Start a work effort", version, scopeRequired: scope, access,
  input: Id, output: Id, independentOf: ["prepared_by"], idempotent: true, ledgered: true,
  slice: [{ name: "effort", type: WorkEffort, key: { input: "id" } }],
  effect: { kind: "fire_transition", type: WorkEffort, objectIdField: "id", lifecycle: "status", transition: "start" },
  writes: [{ type: WorkEffort, change: "modified" }],
})

export const CompleteEffort = Norn.action({
  id: "work.work_effort.complete", title: "Complete a work effort", version, scopeRequired: scope, access,
  input: Id, output: Id, independentOf: ["prepared_by"], idempotent: true, ledgered: true,
  slice: [{ name: "effort", type: WorkEffort, key: { input: "id" } }],
  effect: { kind: "fire_transition", type: WorkEffort, objectIdField: "id", lifecycle: "status", transition: "complete" },
  writes: [{ type: WorkEffort, change: "modified" }],
})

export const CancelEffort = Norn.action({
  id: "work.work_effort.cancel", title: "Cancel a work effort", version, scopeRequired: scope, access,
  input: Id, output: Id, independentOf: ["prepared_by"], idempotent: true, ledgered: true,
  slice: [{ name: "effort", type: WorkEffort, key: { input: "id" } }],
  effect: { kind: "fire_transition", type: WorkEffort, objectIdField: "id", lifecycle: "status", transition: "cancel" },
  writes: [{ type: WorkEffort, change: "modified" }],
})

export const RecordTime = Norn.action({
  id: "work.time_entry.record", title: "Record a time entry", version, scopeRequired: scope, access,
  input: TimeEntryInput, output: Id, fromCaller: ["recorded_by"], idempotent: true, ledgered: true,
  dependencies: [unitsPin],
  slice: [
    { name: "party", type: "directory.Party", key: { input: "party_id" } },
    { name: "facility", type: "directory.Facility", key: { input: "facility_id" } },
  ],
  createLinks: [
    { link: "party", targetType: "directory.Party", targetIdField: "party_id" },
    { link: "facility", targetType: "directory.Facility", targetIdField: "facility_id" },
  ],
  effect: { kind: "upsert_input_object", type: TimeEntry, objectIdField: "id", writeMode: { kind: "create_only" } },
  writes: [{ type: TimeEntry, change: "created" }],
})

const Empty = Schema.Struct({})
const PayrollPartySlice = Schema.Struct({
  id: Schema.String, party_code: Schema.String, display_name: Schema.String, kind: Schema.String,
  org_unit_id: Schema.optionalKey(Schema.NullOr(Schema.String)), active: Schema.Boolean,
})
const EmploymentSlice = Schema.Struct({
  id: Schema.String, title: Schema.String, agreement_kind: Schema.String, status: Schema.String,
  party_id: Schema.String, counterparty_id: Schema.String, currency: Schema.String, committed_amount: money,
  facility_id: Schema.optionalKey(Schema.NullOr(Schema.String)),
  effective_from: Norn.date(), effective_to: Schema.NullOr(Norn.date()),
})
const PayrollFacilitySlice = Schema.Struct({
  id: Schema.String, site_code: Schema.String, facility_code: Schema.String, display_name: Schema.String,
  facility_kind: Schema.String, org_unit_id: Schema.String, active: Schema.Boolean,
  gln: Schema.optionalKey(Schema.NullOr(Schema.String)),
  unlocode: Schema.optionalKey(Schema.NullOr(Schema.String)),
  latitude: Schema.optionalKey(Schema.NullOr(money)),
  longitude: Schema.optionalKey(Schema.NullOr(money)),
  altitude_m: Schema.optionalKey(Schema.NullOr(Norn.decimal(6))),
  accuracy_m: Schema.optionalKey(Schema.NullOr(Norn.decimal(6))),
  shape: Schema.optionalKey(Schema.NullOr(Schema.String)),
  h3_cell: Schema.optionalKey(Schema.NullOr(Schema.String)),
})
const PayrollBudgetValues = Schema.Struct({
  id: Schema.String, resource_code: Schema.String, quantity: money, remaining_amount: money, currency: Schema.String,
})
const OpenPayrollBudget = Norn.decision({
  id: "work.payroll_run.open_budget", title: "Open payroll capacity for a run",
  version, contract: "decide", scopeRequired: scope,
  input: Schema.Struct({
    slice: Schema.Struct({ facility: PayrollFacilitySlice, provider: PayrollPartySlice, receiver: PayrollPartySlice }),
    event: Schema.Struct({ input: PayrollRunInput, actor: Schema.String, operationId: Schema.String }),
  }),
  output: Schema.Struct({
    facts: Schema.Array(Schema.Struct({
      op: Schema.Literal("create"), objectType: Schema.Literal("work.PayrollRunBudget"),
      key: Schema.String, values: PayrollBudgetValues,
    })),
    commands: Schema.Array(Empty),
    timers: Schema.Array(Empty),
  }),
}, ctx => ({
  facts: [{ op: "create", objectType: "work.PayrollRunBudget", key: ctx.event.input.id,
    values: { id: ctx.event.input.id, resource_code: ctx.event.input.run_code, currency: ctx.event.input.currency,
      quantity: ctx.event.input.quantity, remaining_amount: ctx.event.input.quantity } }],
  commands: [],
  timers: [],
}))

export const PreparePayroll = Norn.action({
  id: "work.payroll_run.prepare", title: "Prepare a payroll run", version, scopeRequired: scope, access,
  input: PayrollRunInput, output: Id, fromCaller: ["prepared_by"], idempotent: true, ledgered: true,
  slice: [
    { name: "facility", type: "directory.Facility", key: { input: "facility_id" } },
    { name: "provider", type: "directory.Party", key: { input: "provider_id" } },
    { name: "receiver", type: "directory.Party", key: { input: "receiver_id" } },
  ],
  preconditions: [Norn.expression(Schema.Struct({
    input: PayrollRunInput, slice: Schema.Struct({
      provider: Schema.Struct({ kind: Schema.String }),
      receiver: Schema.Struct({ kind: Schema.String }),
    }),
  }), ctx => ctx.input.quantity > 0 &&
    ctx.slice.provider.kind === "organization" && ctx.slice.receiver.kind === "organization")],
  createLinks: [
    { link: "facility", targetType: "directory.Facility", targetIdField: "facility_id" },
    { link: "provider", targetType: "directory.Party", targetIdField: "provider_id" },
    { link: "receiver", targetType: "directory.Party", targetIdField: "receiver_id" },
  ],
  effect: { kind: "upsert_input_object", type: PayrollRun, objectIdField: "id", writeMode: { kind: "create_only" } },
  synchronousRule: OpenPayrollBudget,
  writes: [{ type: PayrollRun, change: "created" }, { type: PayrollRunBudget, change: "created" }],
})

const ApprovePayrollInput = Schema.Struct({ id: Schema.String, approved_by: Schema.String })
const PayrollRunSlice = Schema.Struct({
  id: Schema.String,
  run_code: Schema.String,
  period_start: Norn.date(),
  period_end: Norn.date(),
  facility_id: Schema.String,
  provider_id: Schema.String,
  receiver_id: Schema.String,
  status: Schema.String,
  approval_state: Schema.String,
  due_at: Norn.timestamp("utc"),
  quantity: money,
  unit: Schema.optionalKey(Schema.NullOr(Schema.String)),
  currency: Schema.NullOr(Schema.String),
  prepared_by: Schema.String,
  approved_by: Schema.String,
})

export const MarkPayrollApproved = Norn.decision({
  id: "work.payroll_run.mark_approved", title: "Record the payroll approval transition",
  version, contract: "decide", scopeRequired: scope,
  input: Schema.Struct({
    slice: Schema.Struct({ run: PayrollRunSlice }),
    event: Schema.Struct({ input: ApprovePayrollInput, actor: Schema.String, operationId: Schema.String }),
  }),
  output: Schema.Struct({
    facts: Schema.Array(Schema.Struct({
      op: Schema.Literal("transition"), objectType: Schema.Literal("work.PayrollRun"), key: Schema.String,
      lifecycle: Schema.Literal("approval_state"), transition: Schema.Literal("approve"),
    })),
    commands: Schema.Array(Empty),
    timers: Schema.Array(Empty),
  }),
}, ctx => ({
  facts: [{ op: "transition", objectType: "work.PayrollRun", key: ctx.event.input.id,
    lifecycle: "approval_state", transition: "approve" }],
  commands: [],
  timers: [],
}))

export const ApprovePayroll = Norn.action({
  id: "work.payroll_run.approve", title: "Approve a payroll run", version, scopeRequired: scope, access,
  input: ApprovePayrollInput, output: Id, fromCaller: ["approved_by"], idempotent: true, ledgered: true,
  slice: [{ name: "run", type: PayrollRun, key: { input: "id" } }],
  preconditions: [Norn.expression(Schema.Struct({
    input: ApprovePayrollInput, slice: Schema.Struct({ run: Schema.Struct({ prepared_by: Schema.String }) }),
  }), ctx => ctx.input.approved_by !== ctx.slice.run.prepared_by)],
  effect: { kind: "fire_transition", type: PayrollRun, objectIdField: "id", lifecycle: "status", transition: "promise",
    setFields: { approved_by: "approved_by" } },
  synchronousRule: MarkPayrollApproved,
  writes: [{ type: PayrollRun, change: "modified" }],
})

const PayrollBudgetSlice = Schema.Struct({
  id: Schema.String, resource_code: Schema.String, quantity: money, remaining_amount: money, currency: Schema.String,
  unit: Schema.optionalKey(Schema.NullOr(Schema.String)),
  valuation_method: Schema.optionalKey(Schema.NullOr(Schema.String)),
})
export const ConsumePayrollBudget = Norn.decision({
  id: "work.payslip.consume_payroll_budget", title: "Reserve payroll budget for the issued claim",
  version, contract: "decide", scopeRequired: scope,
  input: Schema.Struct({
    slice: Schema.Struct({
      run: PayrollRunSlice, budget: PayrollBudgetSlice, employee: PayrollPartySlice, employer: PayrollPartySlice,
      employment: EmploymentSlice,
    }),
    event: Schema.Struct({ input: PayslipInput, actor: Schema.String, operationId: Schema.String }),
  }),
  output: Schema.Struct({
    facts: Schema.Array(Schema.Struct({
      op: Schema.Literal("set"), objectType: Schema.Literal("work.PayrollRunBudget"), key: Schema.String,
      property: Schema.Literal("remaining_amount"), value: money,
    })),
    commands: Schema.Array(Empty),
    timers: Schema.Array(Empty),
  }),
}, ctx => ({
  facts: [{ op: "set", objectType: "work.PayrollRunBudget", key: ctx.slice.budget.id,
    property: "remaining_amount", value: ctx.slice.budget.remaining_amount - ctx.event.input.amount }],
  commands: [],
  timers: [],
}))

export const IssuePayslip = Norn.action({
  id: "work.payslip.issue", title: "Issue an approved payslip", version, scopeRequired: scope, access,
  input: PayslipInput, output: Id, idempotent: true, ledgered: true,
  dependencies: [agreementPin],
  slice: [
    { name: "run", type: PayrollRun, key: { input: "payroll_run_id" } },
    { name: "budget", type: PayrollRunBudget, key: { input: "payroll_run_id" } },
    { name: "employee", type: "directory.Party", key: { input: "employee_id" } },
    { name: "employer", type: "directory.Party", key: { input: "employer_id" } },
    { name: "employment", type: "directory.Agreement", key: { input: "employment_agreement_id" } },
  ],
  preconditions: [Norn.expression(Schema.Struct({
    input: PayslipInput, slice: Schema.Struct({
      run: Schema.Struct({ status: Schema.String, currency: Schema.NullOr(Schema.String), provider_id: Schema.String, period_start: Norn.date(), period_end: Norn.date() }),
      budget: Schema.Struct({ remaining_amount: money }),
      employee: Schema.Struct({ kind: Schema.String, active: Schema.Boolean }),
      employment: EmploymentSlice,
    }),
  }), ctx => (ctx.slice.run.status === "promised" || ctx.slice.run.status === "fulfilled") &&
    ctx.input.amount > 0 && ctx.input.amount <= ctx.slice.budget.remaining_amount &&
    ctx.input.employee_id !== ctx.slice.run.provider_id &&
    ctx.slice.employee.kind === "person" && ctx.slice.employee.active &&
    ctx.slice.employment.agreement_kind === "employment" && ctx.slice.employment.status === "active" &&
    Norn.daysBetween(ctx.slice.employment.effective_from, ctx.slice.run.period_end) >= 0 &&
    (ctx.slice.employment.effective_to === null || Norn.daysBetween(ctx.slice.run.period_start, ctx.slice.employment.effective_to ?? ctx.slice.run.period_start) >= 0) &&
    ((ctx.slice.employment.party_id === ctx.input.employer_id && ctx.slice.employment.counterparty_id === ctx.input.employee_id) ||
     (ctx.slice.employment.party_id === ctx.input.employee_id && ctx.slice.employment.counterparty_id === ctx.input.employer_id)) &&
    ctx.input.currency === (ctx.slice.run.currency ?? "") && ctx.input.employer_id === ctx.slice.run.provider_id)],
  createLinks: [
    { link: "creditor", targetType: "directory.Party", targetIdField: "employee_id" },
    { link: "debtor", targetType: "directory.Party", targetIdField: "employer_id" },
    { link: "arises_from", targetType: PayrollRun, targetIdField: "payroll_run_id" },
    { link: "employment_agreement", targetType: "directory.Agreement", targetIdField: "employment_agreement_id" },
  ],
  effect: { kind: "upsert_input_object", type: Payslip, objectIdField: "id", writeMode: { kind: "create_only" } },
  synchronousRule: ConsumePayrollBudget,
  writes: [{ type: Payslip, change: "created" }, { type: PayrollRunBudget, change: "modified" }],
})

export const RequestApproval = Norn.action({
  id: "work.work_approval.request", title: "Request a work approval", version, scopeRequired: scope, access,
  input: ApprovalInput, output: Id, fromCaller: ["requester_principal"], idempotent: true, ledgered: true,
  effect: { kind: "upsert_input_object", type: WorkApproval, objectIdField: "id", writeMode: { kind: "create_only" } },
  writes: [{ type: WorkApproval, change: "created" }],
})

const DecideInput = Schema.Struct({ id: Schema.String, approver_principal: Schema.String })
const IndependentDecision = Norn.expression(Schema.Struct({
  input: DecideInput,
  slice: Schema.Struct({ approval: Schema.Struct({ requester_principal: Schema.String }) }),
}), ctx => ctx.input.approver_principal !== ctx.slice.approval.requester_principal)

export const ApproveWork = Norn.action({
  id: "work.work_approval.approve", title: "Approve a work request", version, scopeRequired: scope, access,
  input: DecideInput, output: Id, fromCaller: ["approver_principal"], independentOf: ["requester_principal"], idempotent: true, ledgered: true,
  slice: [{ name: "approval", type: WorkApproval, key: { input: "id" } }],
  preconditions: [IndependentDecision],
  effect: { kind: "fire_transition", type: WorkApproval, objectIdField: "id", lifecycle: "decision", transition: "approve",
    setFields: { approver_principal: "approver_principal" } },
  writes: [{ type: WorkApproval, change: "modified" }],
})

export const RejectWork = Norn.action({
  id: "work.work_approval.reject", title: "Reject a work request", version, scopeRequired: scope, access,
  input: DecideInput, output: Id, fromCaller: ["approver_principal"], independentOf: ["requester_principal"], idempotent: true, ledgered: true,
  slice: [{ name: "approval", type: WorkApproval, key: { input: "id" } }],
  preconditions: [IndependentDecision],
  effect: { kind: "fire_transition", type: WorkApproval, objectIdField: "id", lifecycle: "decision", transition: "reject",
    setFields: { approver_principal: "approver_principal" } },
  writes: [{ type: WorkApproval, change: "modified" }],
})

export const RecordWorkInspection = Norn.action({
  id: "work.work_inspection.record", title: "Record a work inspection", version, scopeRequired: scope, access,
  input: InspectionInput, output: Id, fromCaller: ["inspector_principal"], idempotent: true, ledgered: true,
  effect: { kind: "upsert_input_object", type: WorkInspection, objectIdField: "id", writeMode: { kind: "create_only" } },
  writes: [{ type: WorkInspection, change: "created" }],
})

export const PublishWorkPolicy = Norn.action({
  id: "work.work_policy.publish", title: "Publish a work policy", version, scopeRequired: scope, access,
  input: WorkPolicyInput, output: Id, idempotent: true, ledgered: true,
  effect: { kind: "upsert_input_object", type: WorkPolicy, objectIdField: "id", writeMode: { kind: "create_only" } },
  writes: [{ type: WorkPolicy, change: "created" }],
})

const administrators = { role: { anyOf: ["hr_admin", "payroll_admin"] } } as const
const readers = { role: { anyOf: ["hr_admin", "payroll_admin", "hr_auditor", "auditor"] } } as const
const branchSlices = { role: { anyOf: ["hr_admin", "payroll_admin", "branch_manager"] } } as const
const payrollAdmins = { role: { anyOf: ["payroll_admin"] } } as const

export const WorkHRAccess = Norn.access({
  id: "work.access", title: "Scoped work and payroll access", version,
  rules: [
    { ruleId: "read_effort", resourceType: WorkEffort, actions: ["norn.read"], scope: policyScope, allOf: [readers] },
    { ruleId: "read_time", resourceType: TimeEntry, actions: ["norn.read"], scope: policyScope, allOf: [readers] },
    { ruleId: "read_payroll", resourceType: PayrollRun, actions: ["norn.read"], scope: policyScope, allOf: [readers] },
    { ruleId: "read_payroll_budget", resourceType: PayrollRunBudget, actions: ["norn.read"], scope: policyScope, allOf: [payrollAdmins] },
    { ruleId: "read_payslip", resourceType: Payslip, actions: ["norn.read"], scope: policyScope, allOf: [readers] },
    { ruleId: "read_approval", resourceType: WorkApproval, actions: ["norn.read"], scope: policyScope, allOf: [readers] },
    { ruleId: "read_inspection", resourceType: WorkInspection, actions: ["norn.read"], scope: policyScope,
      allOf: [{ role: { anyOf: ["hr_admin", "hr_auditor", "auditor"] } }] },
    { ruleId: "read_policy", resourceType: WorkPolicy, actions: ["norn.read"], scope: policyScope, allOf: [readers] },
    { ruleId: "slice_effort", resourceType: WorkEffort, actions: ["norn.read.slice"], scope: policyScope, allOf: [branchSlices] },
    { ruleId: "slice_time", resourceType: TimeEntry, actions: ["norn.read.slice"], scope: policyScope, allOf: [branchSlices] },
    { ruleId: "slice_payroll", resourceType: PayrollRun, actions: ["norn.read.slice"], scope: policyScope, allOf: [administrators] },
    { ruleId: "slice_payroll_budget", resourceType: PayrollRunBudget, actions: ["norn.read.slice"], scope: policyScope, allOf: [payrollAdmins] },
    { ruleId: "slice_payslip", resourceType: Payslip, actions: ["norn.read.slice"], scope: policyScope, allOf: [branchSlices] },
    { ruleId: "slice_approval", resourceType: WorkApproval, actions: ["norn.read.slice"], scope: policyScope, allOf: [administrators] },
    { ruleId: "slice_inspection", resourceType: WorkInspection, actions: ["norn.read.slice"], scope: policyScope,
      allOf: [{ role: { anyOf: ["hr_admin", "work_inspector", "branch_manager"] } }] },
    { ruleId: "slice_policy", resourceType: WorkPolicy, actions: ["norn.read.slice"], scope: policyScope, allOf: [administrators] },
    { ruleId: "slice_party", resourceType: "directory.Party", actions: ["norn.read.slice"], scope: policyScope, allOf: [administrators] },
    { ruleId: "slice_employment", resourceType: "directory.Agreement", actions: ["norn.read.slice"], scope: policyScope, allOf: [payrollAdmins] },
    { ruleId: "slice_facility", resourceType: "directory.Facility", actions: ["norn.read.slice"], scope: policyScope, allOf: [administrators] },
    { ruleId: "write_effort", resourceType: WorkEffort, actions: [PlanEffort, StartEffort, CompleteEffort, CancelEffort], scope: policyScope, allOf: [administrators] },
    { ruleId: "record_time", resourceType: TimeEntry, actions: [RecordTime], scope: policyScope, allOf: [administrators] },
    { ruleId: "write_payroll", resourceType: PayrollRun, actions: [PreparePayroll, ApprovePayroll], scope: policyScope, allOf: [payrollAdmins] },
    { ruleId: "write_payroll_budget", resourceType: PayrollRunBudget, actions: [PreparePayroll, IssuePayslip],
      scope: policyScope, allOf: [payrollAdmins] },
    { ruleId: "issue_payslip", resourceType: Payslip, actions: [IssuePayslip], scope: policyScope, allOf: [payrollAdmins] },
    { ruleId: "write_approval", resourceType: WorkApproval, actions: [RequestApproval, ApproveWork, RejectWork], scope: policyScope, allOf: [administrators] },
    { ruleId: "record_inspection", resourceType: WorkInspection, actions: [RecordWorkInspection], scope: policyScope,
      allOf: [{ role: { anyOf: ["work_inspector", "hr_admin"] } }] },
    { ruleId: "publish_policy", resourceType: WorkPolicy, actions: [PublishWorkPolicy], scope: policyScope, allOf: [administrators] },
  ],
})
