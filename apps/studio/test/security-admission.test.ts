import { expect, test } from "bun:test"
import type { Blueprint, DraftDeclaration, DraftDomain } from "../exact/studio-schema.ts"
import { checkSecurity, readSecurity, securityDomain } from "../exact/security-model.ts"
import { domainProgram, modelProgram } from "../scripts/model-source.ts"
import { securityLowering, typedSecurity } from "../scripts/security-source.ts"
import { separationId } from "../scripts/studio-security.ts"
import { projectOf } from "../scripts/studio-ontology.ts"
import { makeDesign } from "../scripts/studio-project.ts"
import { compileSource } from "./native-compile.ts"

type Verdict = "accepts" | "refuses"
const studio = (project: Blueprint): Verdict => { try { checkSecurity(project); return "accepts" } catch { return "refuses" } }
const native = (source: () => string): Verdict => {
  const program = source()
  try { compileSource(program); return "accepts" } catch { return "refuses" }
}
const typedSource = (project: Blueprint) => () => {
  const lowered = typedSecurity(project, project.domains!, readSecurity(project))
  return domainProgram(lowered.domains) + lowered.statements
}
const recordSource = (project: Blueprint) => () => modelProgram(project.objects, securityLowering(project, readSecurity(project)))
const agree = (project: Blueprint, source: () => string) => [studio(project), native(source)]

const text = (maxBytes: number) => ({ kind: "text", maxBytes }) as const
const action = (id: string, ...bindings: [string, string, string][]): DraftDeclaration =>
  ({ kind: "action", id, spec: { commands: [], inputs: [], writes: [], guards: [], links: [], ownedRows: [], timers: [], transfers: [],
    bindings: bindings.map(([name, mode, object]) => ({ name, mode, object })) } })

function typed(namespace = "inventory", grants: object[] = [], extra: DraftDeclaration[] = [], domain: Partial<DraftDomain> = {}) {
  const project = projectOf([])
  project.duties.push({ id: "clerk", label: "Clerk" }, { id: "auditor", label: "Auditor" })
  const object = (name: string, fields: { name: string; type: object }[]) => ({ name, fields, links: [], implements: ["core.Process"], unique: [], ownedRows: [] })
  project.domains = [{ namespace, version: "1.0.0", scope: ["org", "environment"], access: namespace + ".desk", readerRoles: ["clerk"],
    objects: [object("Parcel", [{ name: "code", type: text(8) }, { name: "opened_by", type: text(256) }, { name: "status", type: { kind: "enum", values: ["open", "shut"] } }]),
      object("Label", [{ name: "note", type: text(120) }])] as DraftDomain["objects"],
    interfaces: [], settings: [], declarations: [
      action("approve", ["parcel", "pin", "Parcel"]),
      action("stamp", ["label", "produce", "Label"]),
      { kind: "policy", id: "desk", spec: { label: "Desk", readers: [], grants: [{ role: "auditor", action: namespace + ".approve" }, ...grants], reveal: [], declassify: [] } },
      ...extra,
    ], ...domain }]
  return project
}

const when = (action: string, field: string, equals: string) => ({ role: "auditor", action, when: [{ field, equals }] })

test("a condition must name a value of a text or choice field", () => {
  for (const [value, verdict] of [["open", "accepts"], ["bogus", "refuses"]] as const) {
    const project = typed("inventory", [when("inventory.approve", "status", value)])
    expect(agree(project, typedSource(project))).toEqual([verdict, verdict])
  }
  for (const [value, verdict] of [["1234", "accepts"], ["123456789", "refuses"]] as const) {
    const project = typed("inventory", [when("inventory.approve", "code", value)])
    expect(agree(project, typedSource(project))).toEqual([verdict, verdict])
  }
}, 120_000)

test("a condition on an action that only creates names the object it creates", () => {
  for (const [field, verdict] of [["note", "accepts"], ["code", "refuses"]] as const) {
    const project = typed("inventory", [when("inventory.stamp", field, "1")])
    expect(agree(project, typedSource(project))).toEqual([verdict, verdict])
  }
}, 120_000)

test("independent actor fields are distinct", () => {
  for (const [fields, verdict] of [[["opened_by", "code"], "accepts"], [["opened_by", "opened_by"], "refuses"]] as const) {
    const project = typed("inventory", [], [{ kind: "separation", id: "independent_actor_approve", owner: "inventory.approve", spec: { rule: "independentActor", actorFields: [...fields] } }])
    expect(agree(project, typedSource(project))).toEqual([verdict, verdict])
  }
}, 120_000)

test("reader roles and the access policy use member ids", () => {
  const roles = typed("inventory", [], [], { readerRoles: ["ops-lead"] })
  expect(agree(roles, typedSource(roles))).toEqual(["refuses", "refuses"])
  const access = typed("inventory", [], [], { access: "inventory.my-desk" })
  expect(agree(access, typedSource(access))).toEqual(["refuses", "refuses"])
}, 120_000)

test("dotted namespaces take grants and separation", () => {
  const project = typed("inventory.parts", [], [{ kind: "separation", id: "maker_checker_approve", owner: "inventory.parts.approve", spec: { rule: "makerChecker", requesterField: "opened_by" } }])
  expect(agree(project, typedSource(project))).toEqual(["accepts", "accepts"])
}, 120_000)

test("a record app separates only actions that act on an existing record", () => {
  for (const [step, verdict] of [["approve", "accepts"], ["create", "refuses"]] as const) {
    const project = projectOf([makeDesign("records", "Requests", "Work", "requests", { label: "Title", review: true, objectKey: "requests" })])
    const ns = project.objects[0]!.source
    securityDomain(project, ns).declarations.push({ kind: "separation", id: "prior_approval_" + step, owner: ns + "." + step, spec: { rule: "priorApproval", approvalActions: [ns + ".submit"] } })
    expect(agree(project, recordSource(project))).toEqual([verdict, verdict])
  }
}, 120_000)

test("typed confidential outcomes are refused until Studio lowers them", () => {
  const project = typed("inventory", [], [{ kind: "marking", id: "code_mark", spec: { label: "Code", severity: "high", mask: { kind: "redacted" },
    fields: [{ object: "Parcel", field: "code" }], confidentialOutcomes: ["inventory.approve"] } }])
  expect(() => checkSecurity(project)).toThrow("Studio does not lower confidential outcomes for typed actions yet")
})

test("a conditional grant for a member is refused because it would not bind", () => {
  const project = typed("inventory", [{ role: "clerk", action: "inventory.approve", when: [{ field: "status", equals: "open" }] }])
  expect(() => checkSecurity(project)).toThrow("Clerk already runs every action admitted through inventory.desk; the condition would not bind.")
})

test("separation ids keep the whole action and the binding", () => {
  expect(separationId("independentActor", "purchasing.request_approve")).toBe("independent_actor_request_approve")
  expect(separationId("independentActor", "purchasing.request_reject")).toBe("independent_actor_request_reject")
  expect(separationId("independentActor", "purchasing.request_approve", "request")).toBe("independent_actor_request_approve_request")
  const long = separationId("independentActor", "purchasing.an_action_with_a_rather_long_name", "binding")
  expect(long).toMatch(/^[a-z][a-z0-9_]{0,47}$/)
  expect(long).not.toBe(separationId("independentActor", "purchasing.an_action_with_a_rather_long_name", "other"))
})
