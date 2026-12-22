import { expect, test } from "bun:test"
import { securityDomain } from "../exact/security-model.ts"
import { modelRole } from "../exact/blueprint.ts"
import { recordsAdapter, relationAccess } from "../exact/records.ts"
import { draftRelation } from "../scripts/studio-compile.ts"
import { projectOf, resolveApps } from "../scripts/studio-ontology.ts"
import { makeDesign } from "../scripts/studio-project.ts"
import { allowedEndpoints } from "../scripts/studio-permissions.ts"
import { definitionsDir, typedAccess } from "./typed-access-fixture.ts"

function records() {
  const project = projectOf([makeDesign("records", "Requests", "Operations", "requests")])
  const source = project.objects[0]!.source
  project.duties.push({ id: "duty_auditor", label: "Auditor" }, { id: "duty_scoped", label: "Scoped" })
  securityDomain(project, source).declarations.push(
    { kind: "policy", id: "audit", spec: { label: "Audit", readers: [], reveal: [], declassify: [],
      grants: [{ role: "duty_auditor", action: source + ".approve" }] } },
    { kind: "policy", id: "intake", spec: { label: "Intake", readers: [], reveal: [], declassify: [],
      grants: [{ role: "duty_scoped", action: source + ".approve", when: [{ field: "name", equals: "Alpha" }] }] } },
  )
  return { project, source }
}

test("Work offers a record step to a role granted it only through an authored policy", async () => {
  const { project, source } = records()
  const app = resolveApps(project)[0]!
  const access = relationAccess(source, draftRelation(definitionsDir, project))
  const offered = async (roles: string[], actor: string, name: string, adapter = recordsAdapter(app, access)) => {
    const page = await adapter.load({ actor: "user:" + actor, roles, practice: false, read: async () => [{ id: "r1", version: 3, state: "pending",
      values: { name, stage: "pending", created_by: "user:alice", updated_by: "user:alice", revision: 3 } }] })
    return page.rows[0]!.offers.map(offer => offer.id)
  }
  expect(await offered(["duty_auditor"], "bob", "Beta")).toEqual(["approve"])
  expect(await offered(["duty_auditor"], "alice", "Beta")).toEqual([])
  expect(await offered(["duty_scoped"], "bob", "Alpha")).toEqual(["approve"])
  expect(await offered(["duty_scoped"], "bob", "Beta")).toEqual([])
  expect(await offered(["duty_auditor"], "bob", "Beta", recordsAdapter(app))).toEqual([])
}, 60_000)

test("Work names a private field, offers its reveal, and never edits over a value the person cannot see", async () => {
  const { project, source } = records()
  const app = resolveApps(project)[0]!
  const amount = { key: "amount", label: "Amount", kind: "int" as const, required: true }
  app.model.fields.push(amount)
  const show = async (row: { values: Record<string, unknown>; masked?: string[]; revealable?: string[] }) => {
    const page = await recordsAdapter(app).load({ actor: "user:alice", practice: false,
      roles: app.model.roles.map(role => modelRole(app, role.key)), read: async () => [{ id: "r1", version: 4, state: "", ...row,
        values: { name: "Alpha", stage: app.model.initial, created_by: "user:bob", updated_by: "user:bob", revision: 1, ...row.values } }] })
    const item = page.rows[0]!
    return { fact: item.facts.find(fact => fact.label === "Amount")?.value, reveals: item.reveals ?? [], edits: item.offers.some(offer => offer.id === "edit-record") }
  }
  expect(await show({ values: { amount: 7 } })).toEqual({ fact: "7", reveals: [], edits: true })
  expect(await show({ values: {}, masked: ["amount"] })).toEqual({ fact: "Private", reveals: [], edits: false })
  expect(await show({ values: {}, masked: ["amount", "label"], revealable: ["amount", "label"] })).toEqual({ fact: "Private", edits: false,
    reveals: [{ label: "Reveal Amount", objectType: source + ".Record", id: "r1", version: 4, property: "amount", purpose: "Review Amount" }] })
  expect(await show({ values: { amount: 7 }, masked: [], revealable: [] })).toEqual({ fact: "7", reveals: [], edits: true })
}, 60_000)

test("the gateway admits actions and object reads from the compiled relation", () => {
  const relation = draftRelation(definitionsDir, typedAccess("alpha.sub"))
  const project = projectOf([])
  const allowed = (role: string) => allowedEndpoints(project, [role], relation, () => { throw Error("No finance object") })
  expect(allowed("duty_clerk")("/v2/actions/alpha.sub.approve")).toBe(true)
  expect(allowed("duty_clerk")("/v2/actions/alpha.sub.ship")).toBe(true)
  expect(allowed("duty_auditor")("/v2/actions/alpha.sub.approve")).toBe(true)
  expect(allowed("duty_auditor")("/v2/actions/alpha.sub.ship")).toBe(false)
  expect(allowed("duty_viewer")("/v2/actions/alpha.sub.approve")).toBe(false)
  expect(allowed("duty_viewer")("/v1/objects/alpha.sub.Parcel")).toBe(true)
  expect(allowed("duty_viewer")("/v1/objects/alpha.sub.Parcel/p1")).toBe(true)
  expect(allowed("duty_viewer")("/v1/objects/alpha.Parcel")).toBe(false)
  expect(allowed("duty_auditor")("/v1/objects/alpha.sub.Parcel")).toBe(false)
}, 60_000)
