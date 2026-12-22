import { expect, test } from "bun:test"
import type { DraftDeclaration } from "../exact/studio-schema.ts"
import { admits, holds } from "../exact/access-relation.ts"
import { projectObjectGovernance } from "../exact/object-governance.ts"
import { securityCatalogs } from "../exact/security-model.ts"
import { securityImpact } from "../scripts/security-impact.ts"
import { actionSummary } from "../scripts/studio-action-overview.ts"
import { actionSpec } from "../scripts/studio-actions.ts"
import { compileProject, draftRelation } from "../scripts/studio-compile.ts"
import { securityMatrix } from "../scripts/studio-security.ts"
import { definitionsDir, typedAccess, typedAction } from "./typed-access-fixture.ts"

const text = { kind: "text", maxBytes: 120 } as const
const load = (object: string): DraftDeclaration => {
  const action = typedAction("load")
  return { ...action, spec: { ...action.spec, bindings: [{ name: "parcel", mode: "pin", object: "Parcel" }, { name: "other", mode: "pin", object }] } }
}
const packed = (separated: boolean, object = "Crate", binding = "other", field = "packed_by") => {
  const project = typedAccess("depot", [load(object), ...(separated ? [{ kind: "separation", id: "packer", owner: "depot.load",
    spec: { rule: "independentActor", binding, actorFields: [field] } }] : [])])
  project.domains![0]!.objects.push({ name: "Crate", fields: ["id", "code", "label", "packed_by"].map(name => ({ name, type: text })),
    links: [], implements: ["canon.Catalog"], unique: [], ownedRows: [] })
  return project
}
const independent = { field: "packed_by", op: "ne", value: "subject_id", principal: true, binding: "other" }

test("separation on a second binding is a condition on every grant of the action", () => {
  const project = packed(true), relation = draftRelation(definitionsDir, project)
  expect(holds(relation, "duty_clerk", "run", "depot.load").map(grant => grant.conditions)).toEqual([[independent]])
  expect(holds(relation, "duty_clerk", "run", "depot.ship").map(grant => grant.conditions)).toEqual([[]])
  const matrix = securityMatrix(project, relation, securityCatalogs(project).find(item => item.namespace === "depot")!)
  const cell = matrix.rows.find(row => row.id === "role:duty_clerk")!.cells.find(item => item.id === "depot.load")!
  expect([cell.state, cell.detail]).toEqual(["constrained",
    "Clerk can load in Depot as a member of depot.reader, which runs every action it admits only when the caller is not the person in Packed By on the other."])
  const decide = (bound: Record<string, Record<string, unknown>>) => admits(relation, ["duty_clerk"], "run", "depot.load", { packed_by: "user:kim" }, "user:kim", bound)
  expect(decide({})).toBeUndefined()
  expect(decide({ other: { packed_by: "user:kim" } })).toBe(false)
  expect(decide({ other: {} })).toBe(false)
  expect(decide({ other: { packed_by: "user:sam" } })).toBe(true)
}, 60_000)

test("a second binding of the same type is told apart from the first", () => {
  const second = draftRelation(definitionsDir, packed(true, "Parcel", "other", "opened_by")), first = draftRelation(definitionsDir, packed(true, "Parcel", "parcel", "opened_by"))
  const { binding: _, ...primary } = { ...independent, field: "opened_by" }
  expect(holds(second, "duty_clerk", "run", "depot.load").map(grant => grant.conditions)).toEqual([[{ ...independent, field: "opened_by" }]])
  expect(holds(first, "duty_clerk", "run", "depot.load").map(grant => grant.conditions)).toEqual([[primary]])
}, 60_000)

test("removing it widens access and every page names the binding", () => {
  const before = packed(true), after = packed(false)
  const result = securityImpact({ project: before, relation: draftRelation(definitionsDir, before) }, { project: after, relation: draftRelation(definitionsDir, after) }, [])
  expect(result.widening).toContain("Loosen · Role Clerk · can load in Depot · was only when the caller is not the person in Packed By on the other, now always")
  const artifacts = JSON.parse(compileProject(definitionsDir, { id: "company", environmentId: "dev" }, before, []).artifacts)
  const governance = projectObjectGovernance(artifacts, { id: "depot.Parcel", label: "Parcel", fields: [] })
  expect(governance.roles.find(role => role.id === "duty_clerk")!.cells.find(cell => cell.id === "depot.load")!.condition)
    .toBe("only when the person recorded in packed by on the other is someone else")
  const domain = before.domains![0]!
  const summary = actionSummary(before, definitionsDir, domain, actionSpec(domain.declarations.find(item => item.id === "load")!), "load", false)
  expect(summary).toContain("a different person from Packed by on Other")
}, 60_000)
