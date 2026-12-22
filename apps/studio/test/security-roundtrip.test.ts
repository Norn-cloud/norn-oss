import { expect, test } from "bun:test"
import { readFileSync } from "node:fs"
import { join } from "node:path"
import type { DraftDeclaration } from "../exact/studio-schema.ts"
import { typedSecurity } from "../scripts/security-source.ts"
import { checkSecurity, readSecurity, securityCatalogs, separationSummary } from "../exact/security-model.ts"
import { projectOf } from "../scripts/studio-ontology.ts"
import { compileSource as compile, rebuildFixture as fixture } from "./native-compile.ts"
import { draftRelation } from "../scripts/studio-compile.ts"
import { exactDir, studioHarness } from "./studio-harness.ts"

const target = /export const RequestsPolicy = Norn\.access\(purchasing, \{[\s\S]*?\n\}\)\n/
const text = { kind: "text", maxBytes: 256 } as const
const action = (id: string, ...bindings: [string, string, string][]): DraftDeclaration =>
  ({ kind: "action", id, spec: { bindings: bindings.map(([name, mode, object]) => ({ name, mode, object })) } })

function studioProject(independent = false, twoPin = false) {
  const project = projectOf([])
  project.duties.push({ id: "member", label: "Member" }, { id: "manager", label: "Manager" })
  const object = (name: string, fields: { name: string; type: typeof text; marking?: string }[]) =>
    ({ name, fields, links: [], implements: [], unique: [], ownedRows: [] })
  project.domains = [{ namespace: "purchasing", version: "1.0.0", scope: ["org", "environment"], access: "purchasing.requests",
    objects: [object("Supplier", []), object("PurchaseRequest", [{ name: "requester", type: text }, ...(independent ? [{ name: "reviewer", type: text }, { name: "witness", type: text }] : []),
        { name: "internal_note", type: text, marking: "purchasing.internal_note" }]),
      object("DeliveryNotice", [])],
    interfaces: [], settings: [], declarations: [
      action("supplier_create", ["supplier", "produce", "Supplier"]),
      action("request_create", ["supplier", "pin", "Supplier"], ["request", "produce", "PurchaseRequest"]),
      action("request_submit", ["request", "pin", "PurchaseRequest"]),
      twoPin ? action("request_approve", ["supplier", "pin", "Supplier"], ["request", "pin", "PurchaseRequest"]) : action("request_approve", ["request", "pin", "PurchaseRequest"]),
      action("request_reject", ["request", "pin", "PurchaseRequest"]),
      action("acknowledge", ["notice", "pin", "DeliveryNotice"]),
      { kind: "policy", id: "requests", spec: { label: "Requests", readers: [], declassify: [],
        grants: [...["supplier_create", "request_create", "request_submit"].map(id => ({ role: "member", action: "purchasing." + id })),
          ...["request_approve", "request_reject", "acknowledge"].map(id => ({ role: "manager", action: "purchasing." + id }))],
        reveal: [{ role: "manager", marking: "internal_note" }] } },
      ...(twoPin ? ["request_reject"] : ["request_approve", "request_reject"]).map((id): DraftDeclaration => ({ kind: "separation", id: "maker_checker_" + id, owner: "purchasing." + id,
        spec: { rule: "makerChecker", requesterField: "requester" } })),
      ...(independent ? [{ kind: "separation", id: "independent_actor_request_approve", owner: "purchasing.request_approve",
        spec: { rule: "independentActor", ...(twoPin ? { binding: "request" } : {}), actorFields: ["requester", "reviewer", "witness"] } } satisfies DraftDeclaration] : []),
    ] }]
  return project
}

test("Studio access declarations lower to the rebuild target's policy byte for byte", () => {
  const original = readFileSync(join(fixture, "src/model.ts"), "utf8")
  expect(original).toMatch(target)
  const project = studioProject()
  const lowered = typedSecurity(project, project.domains!)
  expect(lowered.statements.match(/Norn\.access\(/g)?.length).toBe(1)
  const statement = lowered.statements.replace("export const security0_requests = Norn.access(domain0,", "export const RequestsPolicy = Norn.access(purchasing,")
  const rebuilt = compile(original.replace(target, statement))
  const expected = compile(original)
  const policy = (artifacts: { artifactId: string }[]) => JSON.stringify(artifacts.find(item => item.artifactId === "purchasing.requests.policy"))
  expect(policy(rebuilt)).toBe(policy(expected))
  expect(JSON.stringify(rebuilt)).toBe(JSON.stringify(expected))
}, 60_000)

test("a three-person independence rule lowers exactly and reads in order", () => {
  const original = readFileSync(join(fixture, "src/model.ts"), "utf8")
  const widened = original.replace("    requester: T.text({ maxBytes: 256 }),\n", "    requester: T.text({ maxBytes: 256 }),\n    reviewer: T.text({ maxBytes: 256 }),\n    witness: T.text({ maxBytes: 256 }),\n")
  const targetSource = widened.replace('  reveal: { manager: ["purchasing.internal_note"] },\n',
    '  separationOfDuties: [{ kind: "independentActor", action: Approve, actorFields: ["requester", "reviewer", "witness"] }],\n  reveal: { manager: ["purchasing.internal_note"] },\n')
  expect(targetSource).not.toBe(widened)
  const project = studioProject(true)
  const statement = typedSecurity(project, project.domains!).statements
    .replace("export const security0_requests = Norn.access(domain0,", "export const RequestsPolicy = Norn.access(purchasing,")
  expect(JSON.stringify(compile(widened.replace(target, statement)))).toBe(JSON.stringify(compile(targetSource)))
  const rule = readSecurity(project).separations.find(item => item.id === "independent_actor_request_approve")!
  expect(separationSummary(rule, securityCatalogs(project).find(item => item.namespace === "purchasing")))
    .toBe("Request Approve must be done by someone independent of Requester, Reviewer and Witness.")
}, 60_000)

test("an action with two pins separates people recorded on the binding the author chose", () => {
  const original = readFileSync(join(fixture, "src/model.ts"), "utf8")
  const widened = original
    .replace("    requester: T.text({ maxBytes: 256 }),\n", "    requester: T.text({ maxBytes: 256 }),\n    reviewer: T.text({ maxBytes: 256 }),\n    witness: T.text({ maxBytes: 256 }),\n")
    .replace('  id: "request_approve",\n  pins: { request: PurchaseRequest },', '  id: "request_approve",\n  pins: { supplier: Supplier, request: PurchaseRequest },')
  const policy = (duty: string) => widened.replace(target, `export const RequestsPolicy = Norn.access(purchasing, {
  id: "requests",
  grants: {
    member: [CreateSupplier, CreateRequest, Submit],
    manager: [Approve, Reject, Acknowledge],
  },
  abac: {
    makerChecker: [
      { action: Reject, requesterField: "requester" },
    ],
  },
  separationOfDuties: [{ kind: "independentActor", action: Approve, ${duty}actorFields: ["requester", "reviewer", "witness"] }],
  reveal: { manager: ["purchasing.internal_note"] },
})
`)
  const targetSource = policy('resource: PurchaseRequest, binding: "request", ')
  expect(targetSource).toContain("pins: { supplier: Supplier, request: PurchaseRequest }")
  const project = studioProject(true, true)
  const statement = typedSecurity(project, project.domains!).statements
    .replace("export const security0_requests = Norn.access(domain0,", "export const RequestsPolicy = Norn.access(purchasing,")
  expect(statement).toContain('binding: "request"')
  expect(JSON.stringify(compile(widened.replace(target, statement)))).toBe(JSON.stringify(compile(targetSource)))
  const rule = readSecurity(project).separations.find(item => item.id === "independent_actor_request_approve")!
  expect(separationSummary(rule, securityCatalogs(project).find(item => item.namespace === "purchasing")))
    .toBe("Request Approve must be done by someone independent of Requester, Reviewer and Witness.")
  const unbound = studioProject(true, true)
  const separation = unbound.domains![0]!.declarations.find(item => item.id === "independent_actor_request_approve")!
  separation.spec = { rule: "independentActor", actorFields: ["requester", "reviewer", "witness"] }
  expect(() => checkSecurity(unbound)).toThrow("Choose text fields of Supplier that record earlier actors.")
  expect(() => compile(policy(""))).toThrow(/actorField \\"requester\\" is not a required text property of purchasing\.Supplier/)
  const misbound = studioProject(true, true)
  misbound.domains![0]!.declarations.find(item => item.id === "independent_actor_request_approve")!.spec =
    { rule: "independentActor", binding: "notice", actorFields: ["requester"] }
  expect(() => checkSecurity(misbound)).toThrow("Request Approve has no existing binding named notice.")
  expect(() => compile(policy('binding: "notice", '))).toThrow(/no non-produce binding named \\"notice\\"/)
  const checker = studioProject(false, true)
  checker.domains![0]!.declarations.push({ kind: "separation", id: "maker_checker_request_approve", owner: "purchasing.request_approve",
    spec: { rule: "makerChecker", requesterField: "requester" } })
  expect(() => checkSecurity(checker)).toThrow("Choose a text field of Supplier that records who asked.")
  expect(() => compile(policy('binding: "request", ').replace('      { action: Reject, requesterField: "requester" },', '      { action: Approve, requesterField: "requester" },\n      { action: Reject, requesterField: "requester" },'))).toThrow(/NORN-V2-ACCESS[\s\S]*purchasing\.Supplier/)
}, 120_000)

test("marking the title field also masks the catalogue label the cell stores beside it", async () => {
  const h = studioHarness()
  try {
    await h.run("apps", "+records", "create", { title: "Requests", workflow: "approval" })
    const labels = () => draftRelation(exactDir, h.project()).objects.find(object => object.id === "company_requests.Record")!.fields.filter(field => field.markings.length).map(field => field.id).sort()
    expect(labels()).toEqual([])
    await h.run("model", "+", "save", { label: "Amount", kind: "int" }, "requests")
    await h.run("markings", "+", "save", { label: "Private", key: "private", "field:Record:amount": "yes" }, "requests")
    expect(labels()).toEqual(["amount"])
    await h.run("markings", "marking:private", "save", { "field:Record:name": "yes" }, "requests")
    expect(labels()).toEqual(["amount", "label", "name"])
  } finally { h.close() }
}, 60_000)
