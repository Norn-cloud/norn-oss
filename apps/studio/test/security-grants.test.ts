import { expect, test } from "bun:test"
import { existsSync } from "node:fs"
import { homedir } from "node:os"
import { join } from "node:path"
import { securityDomain } from "../exact/security-model.ts"
import { modelProgram } from "../scripts/model-source.ts"
import { runScenario } from "../scripts/security-disclosure.ts"
import { securityLowering } from "../scripts/security-source.ts"
import { projectOf } from "../scripts/studio-ontology.ts"
import { makeDesign } from "../scripts/studio-project.ts"

const pinned = join(homedir(), ".cache/norn-tools/cli-b60067dbcc")
if (existsSync(join(pinned, "norn")) || !Bun.which("norn", { PATH: process.env.PATH ?? "" }))
  process.env.PATH = pinned + ":" + (process.env.PATH ?? "")

function project() {
  const result = projectOf([makeDesign("records", "Requests", "Operations", "requests")])
  const source = result.objects[0]!.source
  result.duties.push({ id: "duty_auditor", label: "Auditor" }, { id: "duty_clerk", label: "Clerk" },
    { id: "duty_scoped", label: "Scoped" }, { id: "duty_nobody", label: "Nobody" })
  securityDomain(result, source).declarations.push(
    { kind: "policy", id: "audit", spec: { label: "Audit", readers: [], reveal: [], declassify: [],
      grants: [{ role: "duty_auditor", action: source + ".approve" }] } },
    { kind: "policy", id: "intake", spec: { label: "Intake", readers: ["duty_scoped"], reveal: [], declassify: [],
      grants: [{ role: "duty_clerk", action: source + ".submit" }, { role: "duty_scoped", action: source + ".approve", when: [{ field: "name", equals: "Alpha" }] }] } },
  )
  return { project: result, source }
}

const roles = ["company_requests_editor", "company_requests_reviewer", "duty_auditor", "duty_clerk", "duty_scoped", "duty_nobody"]
const actions = ["create", "submit", "approve"] as const
const admitted = new Set([
  "company_requests_editor:create", "company_requests_editor:submit", "company_requests_reviewer:approve",
  "duty_auditor:approve", "duty_clerk:submit",
])

test("the merged permissions policy admits exactly the generated and declared grants", () => {
  const { project: draft, source } = project()
  const editor = { userId: "u1", roles: ["company_requests_editor"] }
  const steps: object[] = []
  const attempts: { at: number; key: string }[] = []
  let key = 0
  const step = (actionId: string, actor: object, record: string, revision: number, input: object, ok = true) => {
    steps.push({ op: "action", actionId: source + "." + actionId, idempotencyKey: "grants-" + ++key, actor,
      input: { ids: { record, event: record + "-" + revision }, input }, expect: { ok } })
    return steps.length - 1
  }
  for (const role of roles) for (const action of actions) {
    const actor = { userId: "u2", roles: [role] }
    const record = role.replace(/^company_requests_|^duty_/, "") + "-" + action
    if (action === "create") {
      attempts.push({ at: step("create", actor, record, 1, { reference: record, name: "Beta" }), key: role + ":" + action })
      continue
    }
    step("create", editor, record, 1, { reference: record, name: "Beta" })
    if (action === "approve") step("submit", editor, record, 2, { previous: 1 })
    const revision = action === "approve" ? 3 : 2
    attempts.push({ at: step(action, actor, record, revision, { previous: revision - 1 }), key: role + ":" + action })
  }
  step("create", editor, "scoped-alpha", 1, { reference: "scoped-alpha", name: "Alpha" })
  step("submit", editor, "scoped-alpha", 2, { previous: 1 })
  const alpha = step("approve", { userId: "u2", roles: ["duty_scoped"] }, "scoped-alpha", 3, { previous: 2 })
  const reported = runScenario(modelProgram(draft.objects, securityLowering(draft)), steps)
  const setup = reported.filter((_, index) => index !== alpha && !attempts.some(item => item.at === index))
  expect(setup.every(item => item.passed)).toBe(true)
  const outcome = (index: number) => reported[index]!.passed ? "admitted" : /refused \((403|404)\)/.test(reported[index]!.error ?? "") ? "refused" : reported[index]!.error
  expect(Object.fromEntries(attempts.map(item => [item.key, outcome(item.at)])))
    .toEqual(Object.fromEntries(attempts.map(item => [item.key, admitted.has(item.key) ? "admitted" : "refused"])))
  expect(outcome(alpha)).toBe("admitted")
}, 120_000)
