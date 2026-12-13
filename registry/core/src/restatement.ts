import { Schema } from "effect"
import { Norn } from "@norn/authoring"

const Slot = Schema.Struct({
  id: Schema.String,
  status: Schema.Literals(["building", "ready", "approved", "active"]),
  reason: Schema.String,
  slice_ids: Schema.String,
  active: Schema.String, active_digest: Schema.String,
  candidate: Schema.String, candidate_digest: Schema.String,
})

export const RestatementEvidence = Norn.interfaceType({
  name: "core.analytics.RestatementEvidence", title: "Complete analytical restatement evidence", version: "0.1.0",
  properties: Slot,
  invariants: [{ id: "complete_candidate", message: "Approval requires a complete staged analytical generation.",
      classification: "integrity",
      rule: { ruleId: "complete_candidate", ruleVersion: "3", params: {}, output: { kind: "bool" },
        slice: [{ name: "self", objectType: "core.analytics.RestatementEvidence", key: "triggerObject" }],
        program: { params: [], body: { lets: [
          {id: 0, ty: {kind: "text", maxBytes: 1}, op: {kind: "const", value: {kind: "text", value: ""}}},
          {id: 1, ty: {kind: "text", maxBytes: 65536}, op: {kind: "read", path: {alias: "self", property: "reason"}}},
          {id: 2, ty: {kind: "bool"}, op: {kind: "bin", fun: "ne", lhs: 1, rhs: 0}},
          {id: 3, ty: {kind: "text", maxBytes: 65536}, op: {kind: "read", path: {alias: "self", property: "slice_ids"}}},
          {id: 4, ty: {kind: "bool"}, op: {kind: "bin", fun: "ne", lhs: 3, rhs: 0}},
          {id: 5, ty: {kind: "bool"}, op: {kind: "bin", fun: "and", lhs: 2, rhs: 4}},
          {id: 6, ty: {kind: "text", maxBytes: 65536}, op: {kind: "read", path: {alias: "self", property: "candidate"}}},
          {id: 7, ty: {kind: "bool"}, op: {kind: "bin", fun: "ne", lhs: 6, rhs: 0}},
          {id: 8, ty: {kind: "bool"}, op: {kind: "bin", fun: "and", lhs: 5, rhs: 7}},
          {id: 9, ty: {kind: "text", maxBytes: 65536}, op: {kind: "read", path: {alias: "self", property: "candidate_digest"}}},
          {id: 10, ty: {kind: "bool"}, op: {kind: "bin", fun: "ne", lhs: 9, rhs: 0}},
          {id: 11, ty: {kind: "bool"}, op: {kind: "bin", fun: "and", lhs: 8, rhs: 10}},
          {id: 12, ty: {kind: "enum", values: ["building", "ready", "approved", "active"]}, op: {kind: "read", path: {alias: "self", property: "status"}}},
          {id: 13, ty: {kind: "enum", values: ["building", "ready", "approved", "active"]}, op: {kind: "const", value: {kind: "enum", value: "building"}}},
          {id: 14, ty: {kind: "bool"}, op: {kind: "bin", fun: "eq", lhs: 12, rhs: 13}},
          {id: 15, ty: {kind: "bool"}, op: {kind: "bin", fun: "or", lhs: 14, rhs: 11}},
        ], result: 15 } },
      },
  }],
})

const staged = { params: [], body: { lets: [
  {id: 0, ty: {kind: "text", maxBytes: 1}, op: {kind: "const", value: {kind: "text", value: ""}}},
  {id: 1, ty: {kind: "text", maxBytes: 65536}, op: {kind: "read", path: {alias: "self", property: "candidate"}}},
  {id: 2, ty: {kind: "bool"}, op: {kind: "bin", fun: "ne", lhs: 1, rhs: 0}},
  {id: 3, ty: {kind: "text", maxBytes: 65536}, op: {kind: "read", path: {alias: "self", property: "candidate_digest"}}},
  {id: 4, ty: {kind: "bool"}, op: {kind: "bin", fun: "ne", lhs: 3, rhs: 0}},
  {id: 5, ty: {kind: "bool"}, op: {kind: "bin", fun: "and", lhs: 2, rhs: 4}},
], result: 5 } } as const

export const Restatement = Norn.type({
  name: "core.analytics.Restatement", title: "Analytical restatement", version: "0.1.0",
  properties: Slot, implements: [RestatementEvidence], identity: [{ name: "primary", properties: ["id"] }],
  defaults: { status: "building", active: "", active_digest: "", candidate: "", candidate_digest: "" },
  lifecycles: [{ property: "status", initial: ["building"], terminal: [], immutable: ["ready", "approved"], transitions: [
    { id: "stage", from: ["building"], to: "ready", guards: [staged] },
    { id: "rebuild", from: ["active"], to: "building" },
    { id: "approve", from: ["ready"], to: "approved",
      guards: [{ params: [], body: { lets: [
        {id: 0, ty: {kind: "text", maxBytes: 1}, op: {kind: "const", value: {kind: "text", value: ""}}},
        {id: 1, ty: {kind: "text", maxBytes: 65536}, op: {kind: "read", path: {alias: "self", property: "reason"}}},
        {id: 2, ty: {kind: "bool"}, op: {kind: "bin", fun: "ne", lhs: 1, rhs: 0}},
        {id: 3, ty: {kind: "text", maxBytes: 65536}, op: {kind: "read", path: {alias: "self", property: "slice_ids"}}},
        {id: 4, ty: {kind: "bool"}, op: {kind: "bin", fun: "ne", lhs: 3, rhs: 0}},
        {id: 5, ty: {kind: "bool"}, op: {kind: "bin", fun: "and", lhs: 2, rhs: 4}},
        {id: 6, ty: {kind: "text", maxBytes: 65536}, op: {kind: "read", path: {alias: "self", property: "candidate"}}},
        {id: 7, ty: {kind: "bool"}, op: {kind: "bin", fun: "ne", lhs: 6, rhs: 0}},
        {id: 8, ty: {kind: "bool"}, op: {kind: "bin", fun: "and", lhs: 5, rhs: 7}},
        {id: 9, ty: {kind: "text", maxBytes: 65536}, op: {kind: "read", path: {alias: "self", property: "candidate_digest"}}},
        {id: 10, ty: {kind: "bool"}, op: {kind: "bin", fun: "ne", lhs: 9, rhs: 0}},
        {id: 11, ty: {kind: "bool"}, op: {kind: "bin", fun: "and", lhs: 8, rhs: 10}},
      ], result: 11 } }] },
    { id: "activate", from: ["approved"], to: "active",
      guards: [staged] },
  ] }],
})

export const ApproveRestatement = Norn.action({
  id: "core.analytics.restatement.approve", title: "Approve analytical restatement", version: "0.1.0",
  scopeRequired: ["orgId", "environmentId"], idempotent: true, ledgered: true,
  input: Schema.Struct({ id: Schema.String }), output: Schema.Struct({ id: Schema.String }),
  writes: [{ type: Restatement, change: "modified" }],
  effect: { kind: "fire_transition", type: Restatement, objectIdField: "id", lifecycle: "status", transition: "approve" },
})

export const ActivateRestatement = Norn.action({
  id: "core.analytics.restatement.activate", title: "Activate complete analytical restatement", version: "0.1.0",
  scopeRequired: ["orgId", "environmentId"], idempotent: true, ledgered: true,
  input: Schema.Struct({ id: Schema.String }), output: Schema.Struct({ id: Schema.String }),
  writes: [{ type: Restatement, change: "modified" }],
  effect: { kind: "fire_transition", type: Restatement, objectIdField: "id", lifecycle: "status", transition: "activate" },
})

export const RestatementPolicy = Norn.law({
  id: "core.analytics.restatement_policy.law", title: "Approve complete restatement generations", version: "0.1.0",
  law: { lawVersion: "0.1", id: "core.analytics.restatement_policy", owner: "core.analytics",
    severity: "error", rationale: "RESTATE-HISTORY-1 / OUTPUT-ATOMIC: the host stages every authenticated slice before reviewer approval; activation selects the complete bundle without rewriting posted history.",
    provenance: { source: "authoring_sdk", sourcePath: "registry/core/src/restatement.ts" },
    scope: { root: { kind: "entity", id: "core.analytics.Restatement" }, objectTypes: ["core.analytics.Restatement"] },
    subject: "core.analytics.Restatement", modality: { kind: "always" },
    response: { kind: "invariant", objectType: "core.analytics.Restatement", invariantId: "complete_candidate" },
  },
  dependencies: [{ artifactId: "core.analytics.Restatement.entity", kind: "entity", version: "0.1.0", required: true }],
})

export const RestatementAccess = Norn.access({
  id: "core.analytics.restatement.access", title: "Analytical restatement reviewer", version: "0.1.0",
  rules: [{ ruleId: "reviewer", actions: ["norn.read", ApproveRestatement, ActivateRestatement], resourceType: Restatement,
    scope: { dimensions: ["org", "environment"] }, allOf: [{ role: { anyOf: ["AnalyticsReviewer"] } }],
  }],
})
