import { expect, test } from "bun:test"
import type { Blueprint, DraftDeclaration } from "../exact/studio-schema.ts"
import { constraintChanges, relationChanges, type Condition, type Tuple } from "../exact/access-relation.ts"
import { securityImpact } from "../scripts/security-impact.ts"
import { draftRelation } from "../scripts/studio-compile.ts"
import { projectOf } from "../scripts/studio-ontology.ts"
import { makeDesign } from "../scripts/studio-project.ts"
import { packWorkspace } from "./pack-workspace.ts"
import { definitionsDir, typedAccess } from "./typed-access-fixture.ts"

const people = [{ id: "kim", name: "Kim" }, { id: "sam", name: "Sam" }]
const cash = (): Blueprint => projectOf([makeDesign("cash-count", "Cash count", "Finance", "")],
  [{ user: "kim", duty: "cashier" }, { user: "sam", duty: "supervisor" }])
const views = (source: string, tills: string, joint = "") => source.replace("{ E, Norn, T }", "{ Agg, E, Norn, T }") + `
export const managers = Norn.access(treasury, { id: "managers", roles: ["supervisor"], reveal: { supervisor: ["treasury.blind_count"] } })
export const joint = Norn.access(treasury, { id: "joint", roles: ["cashier"], reveal: { supervisor: ["treasury.blind_count"]${joint} } })
export const counters = Norn.access(treasury, { id: "counters", roles: ["cashier"], reveal: { cashier: ["treasury.blind_count"] } })
export const tills = Norn.view(treasury, { id: "tills", from: CashAccount, access: "treasury.${tills}", groupBy: ["account_kind"],
  select: { kind: row => row.account_kind, top: Agg.max("expected_balance") }, orderBy: [{ column: "kind" }], limit: { default: 10, max: 24 } })
`

test("a pack edited on disk is never answered from an older relation", () => {
  const pack = packWorkspace()
  try {
    const project = cash()
    expect(draftRelation(pack.dir, project).grants.some(grant => grant.role === "cashier" && grant.target === "treasury.close_shift")).toBe(false)
    pack.write(pack.source.replace("cashier: [submitCount],", "cashier: [submitCount, closeShift],"))
    expect(draftRelation(pack.dir, project).grants.some(grant => grant.role === "cashier" && grant.target === "treasury.close_shift")).toBe(true)
  } finally { pack.close() }
}, 120_000)

test("widening names every view a role or person newly opens or sees unmasked", () => {
  const pack = packWorkspace()
  try {
    const project = cash()
    const side = (source: string) => { pack.write(source); return { project, relation: draftRelation(pack.dir, project) } }
    const plain = side(pack.source), managed = side(views(pack.source, "managers"))
    const joint = side(views(pack.source, "joint")), cleared = side(views(pack.source, "joint", `, cashier: ["treasury.blind_count"]`))
    const added = securityImpact(plain, managed, people)
    expect(added.widening).toContain("Gain · Role Supervisor · can open view Tills in Cash count")
    expect(added.widening).toContain("Gain · Sam · can open view Tills in Cash count")
    const moved = securityImpact(managed, joint, people)
    expect(moved.widening).toEqual(["Gain · Kim · can open view Tills in Cash count", "Gain · Role Cashier · can open view Tills in Cash count"])
    const taken = securityImpact(managed, side(views(pack.source, "counters")), people)
    expect(taken.narrowing).toContain("Lose · Sam · can open view Tills in Cash count")
    expect(taken.narrowing).toContain("Lose · Sam · can see Blind Count unmasked in view Tills")
    const revealed = securityImpact(joint, cleared, people)
    expect(revealed.widening).toContain("Gain · Role Cashier · can see Blind Count unmasked in view Tills")
    expect(revealed.widening.some(line => line.startsWith("Gain · Role Supervisor"))).toBe(false)
  } finally { pack.close() }
}, 120_000)

const text = { kind: "text", maxBytes: 120 } as const
const marking = (id: string, fields: { object: string; field: string }[]): DraftDeclaration =>
  ({ kind: "marking", id, spec: { label: id, severity: "high", mask: { kind: "redacted" }, fields, confidentialOutcomes: [] } })
const family = (subtype: boolean) => {
  const project = typedAccess("depot", [marking("codes", [{ object: "Parcel", field: "code" }])])
  const parcel = project.domains![0]!.objects[0]!
  project.domains![0]!.objects.push(subtype ? { ...parcel, name: "Child", fields: [], links: [], unique: [], extends: "depot.Parcel" }
    : { ...parcel, name: "Child", fields: parcel.fields.map(field => ({ ...field, type: text })), links: [] })
  return project
}

test("dropping extends reports the inherited marking it removes", () => {
  const before = draftRelation(definitionsDir, family(true)), after = draftRelation(definitionsDir, family(false))
  expect(before.objects.find(object => object.id === "depot.Child")!.fields.find(field => field.id === "code")!.markings).toEqual(["depot.codes"])
  expect(constraintChanges(before, after).filter(item => item.kind === "drop").map(item => item.constraint.target)).toEqual(["depot.Child.code"])
  const impact = securityImpact({ project: family(true), relation: before }, { project: family(false), relation: after }, people)
  expect(impact.widening).toEqual(["Remove · Code on Child carries codes"])
}, 120_000)

test("a changed grant is one line that states the real before and after", () => {
  const when = (value: string): Condition => ({ field: "status", op: "eq", value })
  const tuple = (...conditions: Condition[]): Tuple => ({ principal: "role:auditor", capability: "run", target: "depot.approve", conditions })
  const changes = (before: Tuple[], after: Tuple[]) => relationChanges(before, after).map(change => ({ kind: change.kind, before: change.before, after: change.after }))
  expect(changes([tuple()], [tuple(when("open"))])).toEqual([{ kind: "tighten", before: [[]], after: [[when("open")]] }])
  expect(changes([tuple(when("open"))], [tuple()])).toEqual([{ kind: "loosen", before: [[when("open")]], after: [[]] }])
  expect(changes([tuple()], [tuple(), tuple(when("open"))])).toEqual([])
  expect(changes([tuple(), tuple(when("open"))], [tuple()])).toEqual([])
  expect(changes([tuple(when("open"))], [tuple(when("held"))])).toEqual([
    { kind: "loosen", before: [[when("open")]], after: [[when("held")]] }, { kind: "tighten", before: [[when("open")]], after: [[when("held")]] }])
})
