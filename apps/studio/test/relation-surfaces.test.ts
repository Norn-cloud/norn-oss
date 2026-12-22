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
  const columns = (section: string) => h.view(section, "@", app).matrices[0]!.actions.map(action => action.label)
  expect(columns("people")).toEqual(columns("security"))
  const grid = h.view("grants", "@", app)
  for (const row of grid.matrices[0]!.rows)
    expect(grid.fields.filter(field => field.hint === row.id).map(field => field.label)).toEqual(grid.matrices[0]!.actions.map(action => action.label))
  expect(grid.matrices[0]!.actions.find(action => action.id === "auditor")).toMatchObject({ label: "Auditor · Requests" })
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

test("two roles with one name are told apart wherever access is granted or read", () => using(async h => {
  await h.run("apps", "+records", "create", { title: "Orders", workflow: "approval" })
  const page = h.view("security", "policy:audit", app)
  const labels = page.fields.map(field => field.label)
  expect(labels.filter((label, index) => labels.indexOf(label) !== index)).toEqual([])
  expect(labels).toContain("Approve · Reviewer (Requests)")
  expect(labels).toContain("Approve · Reviewer (Orders)")
  expect(h.view("security", "@", app).notes).toContain("Reviewer (Requests) can approve in Requests.")
  expect(h.view("security", "@", app).notes.some(note => note.startsWith("Reviewer (Orders) "))).toBe(false)
}), 60_000)

test("a policy whose members come from the model is not called missing", () => {
  const h = studioHarness()
  return (async () => {
    await h.run("apps", "+records", "create", { title: "Requests", workflow: "approval" })
    await h.run("ontology", "+", "save", { namespace: "quality", access: "__new__", accessId: "reader", readerRoles: ns + "_editor" })
    await h.run("ontology", "quality/object/+", "save", { name: "Inspection" })
    await h.run("ontology", "quality/object/Inspection/implements/+", "create", { interface: "core.Process" })
    const page = h.view("security", "@", "domain/quality")
    expect(page.notes.some(note => note.includes("not declared yet"))).toBe(false)
    expect(page.notes).toContain("Actions on Quality run under the policy quality.reader. Its members come from the model: Editor. Add it here to grant single actions, reveals or conditions.")
    expect(page.matrices[0]!.rows[0]!.detail).toBe(ns + "_editor · reader")
  })().finally(() => h.close())
}, 60_000)
