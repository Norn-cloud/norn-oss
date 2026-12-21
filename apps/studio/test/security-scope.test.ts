import { expect, test } from "bun:test"
import { existsSync } from "node:fs"
import { homedir } from "node:os"
import { join } from "node:path"
import { checkSecurity, securityDomain } from "../exact/security-model.ts"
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
  const object = result.objects[0]!
  object.model.fields.push(
    { key: "company", label: "Company", kind: "text", required: true },
    { key: "branch", label: "Branch", kind: "text", required: true },
  )
  result.duties.push({ id: "duty_branch_lead", label: "Branch lead" })
  securityDomain(result, object.source).declarations.push({ kind: "policy", id: "branch_leads", spec: {
    label: "Branch leads", readers: ["duty_branch_lead"], reveal: [], declassify: [],
    grants: [{ role: "duty_branch_lead", action: object.source + ".approve",
      when: [{ field: "company", equals: "north" }, { field: "branch", equals: "east" }] }],
  } })
  return { project: result, source: object.source }
}

const editor = { userId: "u1", roles: ["company_requests_editor"] }
const lead = { userId: "u2", roles: ["duty_branch_lead"] }
let key = 0
const step = (actionId: string, actor: object, record: string, revision: number, input: object, ok: boolean) => ({
  op: "action", actionId, idempotencyKey: "scope-" + ++key, actor,
  input: { ids: { record, event: record + "-" + revision }, input }, expect: { ok },
})

test("a grant keyed on company and branch admits the in-scope approval and refuses the others", () => {
  const { project: draft, source } = project()
  expect(checkSecurity(draft).policies).toHaveLength(1)
  const records = [["in-scope", "north", "east", true], ["other-branch", "north", "west", false], ["other-company", "south", "east", false]] as const
  const steps = records.flatMap(([id, company, branch, admitted]) => [
    step(source + ".create", editor, id, 1, { reference: id, name: id, company, branch }, true),
    step(source + ".submit", editor, id, 2, { previous: 1 }, true),
    step(source + ".approve", lead, id, 3, { previous: 2 }, admitted),
  ])
  const reported = runScenario(modelProgram(draft.objects, securityLowering(draft)), steps)
  expect(reported.map(item => [item.passed, item.error ?? ""])).toEqual(steps.map(() => [true, ""]))
  const probe = steps.map(item => item.actionId.endsWith(".approve") ? { ...item, expect: { ok: true } } : item)
  const outcomes = runScenario(modelProgram(draft.objects, securityLowering(draft)), probe).filter((_, index) => probe[index]!.actionId.endsWith(".approve"))
  expect(outcomes.map(item => item.passed ? "admitted" : /refused \(403\) action\.permission_denied/.test(item.error ?? "") ? "refused" : item.error))
    .toEqual(["admitted", "refused", "refused"])
}, 60_000)
