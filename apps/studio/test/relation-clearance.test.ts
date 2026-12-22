import { expect, test } from "bun:test"
import type { DraftDeclaration } from "../exact/studio-schema.ts"
import { admits, settled } from "../exact/access-relation.ts"
import { relationAccess } from "../exact/records.ts"
import { relationText } from "../exact/security-model.ts"
import { securityImpact } from "../scripts/security-impact.ts"
import { actionSummary } from "../scripts/studio-action-overview.ts"
import { draftRelation } from "../scripts/studio-compile.ts"
import { definitionsDir, typedAccess } from "./typed-access-fixture.ts"

const separation: DraftDeclaration = { kind: "separation", id: "apart", owner: "depot.approve", spec: { rule: "independentActor", actorFields: ["opened_by"] } }
const marking = (...fields: string[]): DraftDeclaration => ({ kind: "marking", id: "opener",
  spec: { label: "Opener", severity: "high", mask: { kind: "redacted" }, fields: fields.map(field => ({ object: "Parcel", field })), confidentialOutcomes: [] } })

function drafted(...extra: DraftDeclaration[]) {
  const project = typedAccess("depot", extra)
  if (extra.some(item => item.kind === "marking")) {
    const audit = project.domains![0]!.declarations.find(item => item.id === "audit")!
    audit.spec = { ...audit.spec, reveal: [{ role: "duty_viewer", marking: "opener" }] }
  }
  project.assignments.push({ user: "kim", duty: "duty_clerk" }, { user: "pat", duty: "duty_clerk" }, { user: "pat", duty: "duty_viewer" })
  return { project, relation: draftRelation(definitionsDir, project) }
}
const record = { opened_by: "user:sam", code: "open" }

test("nobody runs an action whose separation rule reads a marked field while it writes unmarked ones", () => {
  const open = drafted(separation), sealed = drafted(separation, marking("opened_by"))
  expect(admits(open.relation, ["duty_clerk"], "run", "depot.approve", record, "user:kim")).toBe(true)
  for (const roles of [["duty_clerk"], ["duty_clerk", "duty_viewer"]])
    expect(admits(sealed.relation, roles, "run", "depot.approve", record, "user:kim")).toBe(false)
  expect(admits(sealed.relation, ["duty_clerk"], "run", "depot.ship", record, "user:kim")).toBe(true)
  expect(settled(sealed.relation).some(grant => grant.target === "depot.approve")).toBe(false)
  expect(relationText(sealed.project, sealed.relation).blocked("depot.approve")).toMatch(/^Nobody can approve: its separation rule reads .*, which carries Opener, and it writes fields without that marking, so the cell refuses everyone\.$/)
  expect(relationText(open.project, open.relation).blocked("depot.approve")).toBe("")
  const impact = securityImpact(open, sealed, [{ id: "kim", name: "Kim" }])
  expect(impact.narrowing.some(line => line.startsWith("Lose · Kim · can approve"))).toBe(true)
  expect(securityImpact(sealed, open, [{ id: "kim", name: "Kim" }]).widening.some(line => line.startsWith("Gain · Kim · can approve"))).toBe(true)
}, 60_000)

test("a separation rule on a marked field admits only people who may see it", () => {
  const { project, relation } = drafted(separation, marking("opened_by", "label"))
  expect(admits(relation, ["duty_clerk"], "run", "depot.approve", record, "user:kim")).toBe(false)
  expect(admits(relation, ["duty_clerk", "duty_viewer"], "run", "depot.approve", record, "user:pat")).toBe(true)
  expect(admits(relation, ["duty_clerk", "duty_viewer"], "run", "depot.approve", record, "user:sam")).toBe(false)
  const words = relationText(project, relation)
  const phrase = (roles: string[]) => settled(relation, roles).filter(grant => grant.target === "depot.approve" && grant.role === "duty_clerk").map(grant => words.phrase(grant))
  expect(phrase(["duty_clerk"])[0]).toEndWith("and the caller may see Opener")
  expect(phrase(["duty_clerk", "duty_viewer"])[0]).not.toContain("may see")
  expect(relationAccess("depot", relation)!.grants.filter(grant => grant.action === "depot.approve" && grant.role === "duty_clerk"))
    .toEqual([{ role: "duty_clerk", action: "depot.approve", when: [], cleared: [["duty_viewer"]] }])
}, 60_000)

test("the action overview names the marking that closes an action to everyone", () => {
  const { project } = drafted(separation, marking("opened_by"))
  const domain = project.domains![0]!, action = domain.declarations.find(item => item.id === "approve")!.spec
  const summary = (arabic: boolean) => actionSummary(project, definitionsDir, domain, action as Parameters<typeof actionSummary>[3], "approve", arabic)
  expect(summary(false)).toStartWith("The cell refuses everyone, because the separation rule reads Opened by, marked Opener, and the action writes unmarked fields.")
  expect(summary(true)).toContain("Opener")
}, 60_000)
