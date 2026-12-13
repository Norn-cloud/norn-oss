import { Norn } from "@norn/authoring"
import { Schema } from "effect"

export const Expense = Norn.type({
  name: "expense.Expense",
  title: "Expense",
  version: "1.0.0",
  properties: Schema.Struct({
    expense_id: Schema.String,
    approver_confirmed: Schema.Boolean,
    status: Schema.Literals(["draft", "approved"]),
  }),
  defaults: { approver_confirmed: false, status: "draft" },
  lifecycles: [{
    property: "status",
    initial: ["draft"],
    terminal: ["approved"],
    transitions: [{ id: "approve", from: ["draft"], to: "approved" }],
  }],
})

export const Advance = Norn.type({
  name: "expense.Advance",
  title: "Cash advance",
  version: "1.0.0",
  properties: Schema.Struct({
    advance_id: Schema.String,
    issuer_confirmed: Schema.Boolean,
  }),
  defaults: { issuer_confirmed: false },
})

export const ApprovedByApprover = Norn.law("approved_by_approver", {
  on: Expense,
  must: (self) => self.status !== "approved" || self.approver_confirmed,
  because: "Only a holder of the approver role approves an expense.",
})

export const FiledByApprover = Norn.law("filed_by_approver", {
  on: Advance,
  must: (self) => self.issuer_confirmed,
  because: "Only a holder of the approver role files an advance.",
})

const ExpenseRef = Schema.Struct({ expense_id: Schema.String })
const AdvanceRef = Schema.Struct({ advance_id: Schema.String })
const Principal = Schema.Struct({
  isApprover: Schema.Boolean,
  financeRoles: Schema.Array(Schema.String),
  actorId: Schema.String,
})

export const ApprovalDecide = Norn.decision({
  id: "expense.approval.decide",
  title: "Confirm expense approver role",
  version: "1.0.0",
  contract: "decide",
  scopeRequired: ["orgId", "environmentId"],
  principalInputs: [
    { name: "isApprover", kind: { holdsRole: { role: "approver", at: "resource" } } },
    { name: "financeRoles", kind: { roleProfile: { profile: "finance" } } },
    { name: "actorId", kind: { attribute: { name: "id" } } },
  ],
  input: Schema.Struct({
    slice: Schema.Struct({}),
    event: Schema.Struct({ input: ExpenseRef, actor: Schema.String, operationId: Schema.String }),
    principal: Principal,
  }),
  output: Schema.Struct({
    facts: Schema.Array(Schema.Struct({
      op: Schema.Literal("set"),
      objectType: Schema.Literal("expense.Expense"),
      key: Schema.String,
      property: Schema.Literal("approver_confirmed"),
      value: Schema.Boolean,
    })),
    commands: Schema.Array(Schema.Struct({})),
    timers: Schema.Array(Schema.Struct({})),
  }),
}, (input) => ({
  facts: [{
    op: "set",
    objectType: "expense.Expense",
    key: input.event.input.expense_id,
    property: "approver_confirmed",
    value: input.principal.isApprover,
  }],
  commands: [],
  timers: [],
}))

export const AdvanceDecide = Norn.decision({
  id: "expense.advance.decide",
  title: "Confirm advance issuer role",
  version: "1.0.0",
  contract: "decide",
  scopeRequired: ["orgId", "environmentId"],
  principalInputs: [
    { name: "isApprover", kind: { holdsRole: { role: "approver", at: "resource" } } },
    { name: "financeRoles", kind: { roleProfile: { profile: "finance" } } },
    { name: "actorId", kind: { attribute: { name: "id" } } },
  ],
  input: Schema.Struct({
    slice: Schema.Struct({}),
    event: Schema.Struct({ input: AdvanceRef, actor: Schema.String, operationId: Schema.String }),
    principal: Principal,
  }),
  output: Schema.Struct({
    facts: Schema.Array(Schema.Struct({
      op: Schema.Literal("set"),
      objectType: Schema.Literal("expense.Advance"),
      key: Schema.String,
      property: Schema.Literal("issuer_confirmed"),
      value: Schema.Boolean,
    })),
    commands: Schema.Array(Schema.Struct({})),
    timers: Schema.Array(Schema.Struct({})),
  }),
}, (input) => ({
  facts: [{
    op: "set",
    objectType: "expense.Advance",
    key: input.event.input.advance_id,
    property: "issuer_confirmed",
    value: input.principal.isApprover,
  }],
  commands: [],
  timers: [],
}))

export const ApproveExpense = Norn.action({
  id: "expense.approve",
  title: "Approve an expense",
  version: "1.0.0",
  scopeRequired: ["orgId", "environmentId"],
  idempotent: true,
  ledgered: true,
  input: ExpenseRef,
  output: ExpenseRef,
  synchronousRule: ApprovalDecide,
  writes: [{ type: Expense, change: "modified" }],
  effect: {
    kind: "fire_transition",
    type: Expense,
    objectIdField: "expense_id",
    lifecycle: "status",
    transition: "approve",
  },
})

export const FileAdvance = Norn.action({
  id: "expense.advance.file",
  title: "File an advance",
  version: "1.0.0",
  scopeRequired: ["orgId", "environmentId"],
  idempotent: true,
  ledgered: true,
  input: AdvanceRef,
  output: AdvanceRef,
  synchronousRule: AdvanceDecide,
  writes: [{ type: Advance, change: "created" }, { type: Advance, change: "modified" }],
  effect: {
    kind: "upsert_input_object",
    type: Advance,
    objectIdField: "advance_id",
    writeMode: { kind: "create_only" },
  },
})

export const ExpenseAccess = Norn.access({
  id: "expense.access",
  title: "Expense principal catalog",
  version: "1.0.0",
  rules: [],
  principalCatalog: [
    { name: "approver", type: "bool", source: { kind: "role" } },
    { name: "finance", type: "stringSet", source: { kind: "roleProfile", roles: ["approver", "auditor"] } },
    { name: "id", type: "string", source: { kind: "attribute" } },
    { name: "level", type: "long", source: { kind: "attribute" } },
  ],
})
