import { Schema } from "effect"
import { Norn } from "@norn/authoring"

const ApprovalDecision = Schema.Literals(["approved", "rejected", "pending"])

export const Approval = Norn.type({
  name: "gov.Approval",
  role: "thing",
  title: "Approval",
  version: "0.1.0",
  description: "Governed authorization or sign-off decision by an independent principal (ODRL / LKIF).",
  properties: Schema.Struct({
    id: Schema.String,
    subject_ref: Schema.String,
    requester_principal: Schema.String,
    approver_principal: Schema.String,
    decision: ApprovalDecision,
    rationale: Schema.NullOr(Schema.String),
  }),
  identity: [{ name: "primary", properties: ["id"] }],
})

export const ApprovalIndependentApprover = Norn.law("independent_approver", {
  on: Approval,
  must: (self) => self.requester_principal !== self.approver_principal,
  because: "Basic separation of duties: a principal cannot approve their own request (#47).",
})

export const Attestation = Norn.type({
  name: "gov.Attestation",
  role: "thing",
  title: "Attestation",
  version: "0.1.0",
  description: "Signed factual attestation bound to an evidence digest (W3C PROV-O).",
  properties: Schema.Struct({
    id: Schema.String,
    subject_ref: Schema.String,
    attestor_principal: Schema.String,
    evidence_digest: Schema.String,
  }),
  identity: [{ name: "primary", properties: ["id"] }],
})

export const Inspection = Norn.type({
  name: "gov.Inspection",
  role: "thing",
  title: "Inspection",
  version: "0.1.0",
  description: "Structured compliance or quality inspection event.",
  properties: Schema.Struct({
    id: Schema.String,
    inspector_principal: Schema.String,
    target_ref: Schema.String,
    outcome: Schema.Literals(["passed", "failed", "conditional"]),
  }),
  identity: [{ name: "primary", properties: ["id"] }],
})

export const AuditFinding = Norn.type({
  name: "gov.AuditFinding",
  role: "thing",
  title: "Audit finding",
  version: "0.1.0",
  description: "Recorded audit or conflict-of-interest finding produced by an inspection.",
  properties: Schema.Struct({
    id: Schema.String,
    severity: Schema.Literals(["info", "warning", "high", "critical"]),
    code: Schema.String,
    summary: Schema.String,
  }),
  identity: [{ name: "primary", properties: ["id"] }],
  links: [
    { id: "inspection", description: "Source inspection.", target: Inspection, cardinality: { to: "one", from: "many" } },
  ],
})

export const Consent = Norn.type({
  name: "gov.Consent",
  role: "thing",
  title: "Consent",
  version: "0.1.0",
  description: "Recorded data-subject or stakeholder consent (W3C DPV 2.1).",
  properties: Schema.Struct({
    id: Schema.String,
    subject_principal: Schema.String,
    purpose: Schema.String,
    status: Schema.Literals(["granted", "withdrawn", "expired"]),
  }),
  identity: [{ name: "primary", properties: ["id"] }],
})

export const Norm = Norn.type({
  name: "gov.Norm",
  role: "thing",
  title: "Norm",
  version: "0.1.0",
  description: "Declarative obligation, permission, or prohibition attached by a normative overlay (ODRL 2.2 / LegalRuleML).",
  properties: Schema.Struct({
    id: Schema.String,
    modality: Schema.Literals(["obligation", "permission", "prohibition"]),
    authority: Schema.String,
    summary: Schema.String,
  }),
  identity: [{ name: "primary", properties: ["id"] }],
})

export const PolicyException = Norn.type({
  name: "gov.PolicyException",
  role: "thing",
  title: "Policy exception",
  version: "0.1.0",
  description: "Time-bounded governed exception to a defeasible norm or policy.",
  properties: Schema.Struct({
    id: Schema.String,
    policy_id: Schema.String,
    approver_principal: Schema.String,
    rationale: Schema.String,
    expires_at: Schema.NullOr(Schema.String),
  }),
  identity: [{ name: "primary", properties: ["id"] }],
})

const RecordApprovalInput = Schema.Struct({
  id: Schema.String,
  subject_ref: Schema.String,
  requester_principal: Schema.String,
  approver_principal: Schema.String,
  decision: ApprovalDecision,
  rationale: Schema.NullOr(Schema.String),
})

export const RecordApproval = Norn.action({
  id: "gov.approval.record",
  title: "Record an independent approval",
  version: "0.1.0",
  scopeRequired: ["orgId", "environmentId"],
  idempotent: true,
  ledgered: true,
  input: RecordApprovalInput,
  output: Schema.Struct({ id: Schema.String }),
  preconditions: [
    Norn.expression(
      Schema.Struct({ input: RecordApprovalInput }),
      (ctx) => ctx.input.requester_principal !== ctx.input.approver_principal,
      { root: "context" },
    ),
  ],
  writes: [{ type: Approval, change: "created" }],
  effect: { kind: "upsert_input_object", type: Approval, objectIdField: "id", writeMode: { kind: "create_only" } },
})
