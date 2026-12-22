import { expect, test } from "bun:test"
import type { Blueprint, DraftDeclaration } from "../exact/studio-schema.ts"
import { projectObjectGovernance } from "../exact/object-governance.ts"
import { compileProject } from "../scripts/studio-compile.ts"
import { studioHarness } from "./studio-harness.ts"
import { definitionsDir, typedAccess } from "./typed-access-fixture.ts"

const app = "requests", ns = "company_requests"
type Harness = ReturnType<typeof studioHarness>

async function audited() {
  const h = studioHarness()
  await h.run("apps", "+records", "create", { title: "Requests", workflow: "approval" })
  await h.run("security", "+role", "create-role", { label: "Auditor", key: "auditor" }, app)
  await h.run("markings", "+", "save", { label: "Private name", key: "private_name", "field:Record:name": "yes" }, app)
  await h.run("security", "+policy", "create-policy", { label: "Audit", key: "audit" }, app)
  await h.run("security", "policy:audit", "save", { ["act:auditor:" + ns + ".approve"]: "yes", "reveal:auditor:private_name": "yes" }, app)
  return h
}
const using = async (run: (h: Harness) => Promise<void>) => { const h = await audited(); try { await run(h) } finally { h.close() } }

test("a record policy page states what the compiled policy grants", () => using(async h => {
  const page = h.view("security", "policy:audit", app)
  expect(page.notes).toContain("Auditor can approve in Requests.")
  expect(page.notes).toContain("Auditor can read Requests records.")
  expect(page.notes).toContain("Auditor can see Private name unmasked.")
  expect(page.notes.some(note => note.startsWith("Reviewer "))).toBe(false)
  expect(page.rows.find(row => row.id === "policy:audit")!.detail).toBe("1 action grant · 1 reader")
}), 60_000)

test("duties, people, groups and the duty grid name access that comes only from a policy", () => using(async h => {
  const reach = "Auditor · auditor · Requests"
  const duty = h.view("roles", "company:auditor", app)
  expect(duty.notes).toContain("Used by · Requests")
  expect(duty.notes.find(note => note.startsWith("Can · "))).toContain("Approve in Requests")
  expect(duty.controls.some(control => control.id === "remove")).toBe(false)
  expect(h.view("roles", "", app).rows.find(row => row.id === "company:auditor")!.label).toBe(reach)
  const people = h.view("people", "+", app)
  expect(people.fields.find(field => field.key === "duty")!.options.find(option => option.id === "auditor")!.label).toBe(reach)
  expect(people.notes.find(note => note.startsWith("Company authority · "))).toContain("Auditor · Requests")
  await h.run("groups", "+", "save", { label: "Reviewers", key: "reviewers" }, app)
  expect(h.view("groups", "reviewers", app).fields.find(field => field.key === "duty")!.options.find(option => option.id === "auditor")!.label).toBe(reach)
  const grid = h.view("grants", "@", app)
  expect(grid.matrices[0]!.actions.find(action => action.id === "auditor")).toMatchObject({ label: reach })
  expect(grid.matrices[0]!.actions.find(action => action.id === "auditor")!.detail).toContain("Approve in Requests")
}), 60_000)

test("a workflow duty lists the separation the cell applies, and an unused duty can go", () => using(async h => {
  await h.run("workflow", "approve", "save", { independent: "yes" }, app)
  const reviewer = h.view("roles", "", app).rows.find(row => row.id === "role:reviewer")!
  expect(reviewer.detail).toBe("Approve in Requests, never on a record they created or last edited · Read Requests records · Read Step Event records")
  await h.run("roles", "+company", "create-duty", { label: "Spare", key: "spare" }, app)
  const spare = h.view("roles", "company:duty_spare", app)
  expect(spare.notes).toContain("Used by · no access")
  expect(spare.controls.some(control => control.id === "remove")).toBe(true)
}), 60_000)

const marking = (id: string, fields: { object: string; field: string }[]): DraftDeclaration =>
  ({ kind: "marking", id, spec: { label: id, severity: "high", mask: { kind: "redacted" }, fields, confidentialOutcomes: [] } })

test("object governance lists markings on the whole record and inherited fields", () => {
  const project: Blueprint = typedAccess("depot", [marking("codes", [{ object: "Parcel", field: "code" }]), marking("whole", [{ object: "Parcel", field: "label" }])])
  const domain = project.domains![0]!, parcel = domain.objects[0]!
  domain.objects.push({ ...parcel, name: "Child", fields: [], links: [], unique: [], extends: "depot.Parcel", markings: ["depot.whole"] })
  const audit = domain.declarations.find(item => item.id === "audit")!
  audit.spec = { ...audit.spec, reveal: [{ role: "duty_viewer", marking: "whole" }] }
  const artifacts = JSON.parse(compileProject(definitionsDir, { id: "company", environmentId: "dev" }, project, []).artifacts)
  const governance = projectObjectGovernance(artifacts, { id: "depot.Child", label: "Child", fields: [] })
  expect(governance.markedFields.map(field => [field.fieldLabel, field.marking, field.revealedBy])).toEqual([
    ["Every record", "depot.whole", "Duty viewer"], ["Code", "depot.codes", ""], ["Label", "depot.whole", "Duty viewer"]])
  expect(governance.columns.map(column => column.id)).toContain("reveal:depot.whole")
}, 60_000)
