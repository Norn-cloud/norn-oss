import assert from "node:assert/strict"
import type { AppDesign, ScenarioAction } from "../exact/blueprint.ts"
import { modelNamespace } from "../exact/blueprint.ts"
import { runScenario, sampleScenario, type ScenarioPerson } from "./studio-scenario.ts"

const app: AppDesign = {
  id: "model-smoke", source: "company_leave_request", name: "Leave request",
  bindings: { editor: "company_hr_editor", reviewer: "company_hr_approver" },
  title: "Model smoke", space: "work", accent: "indigo", size: 12, kind: "records",
  model: {
    fields: [
      { key: "name", label: "Name", kind: "text", required: true },
      { key: "amount", label: "Amount", kind: "int", required: false },
      { key: "active", label: "Active", kind: "bool", required: false },
      { key: "recorded_on", label: "Recorded on", kind: "date", required: true },
    ],
    roles: [
      { key: "editor", label: "Editor", create: true, edit: true },
      { key: "reviewer", label: "Reviewer", create: false, edit: false },
    ],
    rules: [{ key: "allowed_name", label: "Name is allowed", on: "create", field: "name", operator: "ne", value: "blocked" }],
    initial: "draft",
    steps: [
      { key: "submit", label: "Submit", from: "draft", to: "pending", role: "editor", independent: false },
      { key: "approve", label: "Approve", from: "pending", to: "approved", role: "reviewer", independent: true },
    ],
  },
  pipeline: null,
  destinations: {},
}

const people: ScenarioPerson[] = [
  { id: "alice", roles: ["editor"] },
  { id: "bob", roles: ["reviewer"] },
  { id: "eve", roles: [] },
]
const actions = sampleScenario(app, people)
const fieldValues = { name: "blocked", amount: "0", active: "false", recorded_on: "2026-01-15" }
const checks: ScenarioAction[] = [
  ...actions,
  { action: "create", user: "alice", expect: `${modelNamespace(app)}.allowed_name`, values: { reference: "blocked-1", ...fieldValues } },
  { action: "create", user: "bob", expect: "denied", values: { reference: "denied-1", name: "Denied", amount: "0", active: "false", recorded_on: "2026-01-15" } },
]
const outcomes = runScenario(app, checks, people)
assert.equal(outcomes.length, checks.length)
assert.match(outcomes[0] ?? "", /Create · alice · Allowed/)
assert(outcomes.some(outcome => outcome.includes("Approve · bob · Allowed")))
assert(outcomes.some(outcome => outcome.includes("Permission denied")))
assert(outcomes.some(outcome => outcome.includes("Refused · Name is allowed")))
assert(!outcomes.join().includes(modelNamespace(app)))
process.stdout.write(`Native scenario checks passed (${outcomes.length} governed actions).\n`)
