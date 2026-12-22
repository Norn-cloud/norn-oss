import { expect, test } from "bun:test"
import type { Blueprint, DraftDeclaration, DraftDomain } from "../exact/studio-schema.ts"
import { checkSecurity, readSecurity, repairSecurity, securityDomain } from "../exact/security-model.ts"
import { domainProgram, modelProgram } from "../scripts/model-source.ts"
import { securityLowering, typedSecurity } from "../scripts/security-source.ts"
import { separationId } from "../scripts/studio-security.ts"
import { projectOf } from "../scripts/studio-ontology.ts"
import { makeDesign } from "../scripts/studio-project.ts"
import { compileSource } from "./native-compile.ts"
import { Database } from "bun:sqlite"
import { join } from "node:path"
import { studioHarness } from "./studio-harness.ts"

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

const without = (project: Blueprint, kind: string) => {
  for (const domain of project.domains ?? []) for (const item of domain.declarations)
    if (item.kind === "policy") (item.spec as { grants: unknown[] }).grants = kind === "grants" ? [] : (item.spec as { grants: unknown[] }).grants
  return project
}

test("a member must be a declared role", () => {
  const project = typed("inventory", [], [], { readerRoles: ["ghost"] })
  expect(() => checkSecurity(project)).toThrow("The domain inventory names ghost, which is not a declared role. Add the role in Roles and policies or remove it.")
})

test("a declared role still needs a member id", () => {
  const project = typed("inventory", [], [], { readerRoles: ["ops-lead"] })
  project.duties.push({ id: "ops-lead", label: "Ops lead" })
  expect(() => checkSecurity(project)).toThrow("The domain inventory names ops-lead, which is not a declared role. Add the role in Roles and policies or remove it.")
  expect(agree(project, typedSource(project))).toEqual(["refuses", "refuses"])
}, 120_000)

test("the access policy must be one of the domain's own policies", () => {
  for (const access of ["inventory.my-desk", "inventory.sub.desk", "other.desk", "desk"]) {
    const project = without(typed("inventory", [], [], { access }), "grants")
    expect(() => checkSecurity(project)).toThrow("The access policy of inventory must be one of its own policies, written inventory.<policy key>. " + access + " is not.")
  }
  const own = without(typed("inventory", [], [], { access: "inventory.counter" }), "grants")
  expect(() => checkSecurity(own)).not.toThrow()
})

test("a separation needs the policy that admits its action", () => {
  const project = without(typed("inventory", [], [{ kind: "separation", id: "maker_checker_approve", owner: "inventory.approve",
    spec: { rule: "makerChecker", requesterField: "opened_by" } }], { access: "inventory.counter" }), "grants")
  expect(() => checkSecurity(project)).toThrow("Separation rules live in inventory.counter, the policy that admits Approve. Add that policy first.")
})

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

test("a conditional grant for a member is refused because it would not bind", () => {
  const project = typed("inventory", [{ role: "clerk", action: "inventory.approve", when: [{ field: "status", equals: "open" }] }])
  expect(() => checkSecurity(project)).toThrow("Clerk already runs every action admitted through inventory.desk; the condition would not bind.")
})

test("separation ids hash the delimited rule, action and binding", () => {
  const id = (action: string, binding = "") => separationId("independentActor", action, binding)
  expect(id("purchasing.approve", "request")).not.toBe(id("purchasing.approve_request"))
  expect(id("purchasing.approve", "order_item")).not.toBe(id("purchasing.approve_order", "item"))
  expect(id("purchasing.approve")).not.toBe(id("sales.approve"))
  const long = "purchasing.an_action_with_a_rather_long_name_that_runs_past_the_key"
  expect(id(long, "binding")).not.toBe(id(long, "other"))
  for (const value of [id("purchasing.approve"), id(long, "binding")]) expect(value).toMatch(/^[a-z][a-z0-9_]{0,47}$/)
  expect(id("purchasing.approve")).toStartWith("independent_actor_approve_")
})

test("a maker-checker rule on an action that records its runner as the requester is refused", () => {
  const open = (source: string): DraftDeclaration => ({ kind: "action", id: "open", spec: { commands: [], inputs: [], guards: [], links: [], ownedRows: [], timers: [], transfers: [],
    bindings: [{ name: "parcel", mode: "produce", object: "Parcel" }],
    writes: [{ binding: "parcel", property: "opened_by", expression: { op: "ref", args: [source], type: "text" } }] } })
  const rule: DraftDeclaration = { kind: "separation", id: "maker_checker_open", owner: "inventory.open", spec: { rule: "makerChecker", requesterField: "opened_by" } }
  expect(() => checkSecurity(typed("inventory", [], [open("actor"), rule])))
    .toThrow("Open records the person running it in opened_by, so this maker-checker rule would refuse everyone. Separate a later action instead.")
  expect(() => checkSecurity(typed("inventory", [], [open("input.requester"), rule]))).not.toThrow()
})

test("a separation rule whose key is already taken by another rule is refused with its own message", async () => {
  const h = studioHarness()
  try {
    await h.run("apps", "+records", "create", { title: "Requests", workflow: "approval" })
    const choose = () => h.run("separation", "+", "choose", { action: "company_requests.approve" }, "requests")
    const save = () => h.run("separation", "new:company_requests.approve", "save", { rule: "makerChecker", field: "created_by" }, "requests")
    await choose()
    await save()
    const project = h.project()
    const rule = securityDomain(project, "company_requests").declarations.find(item => item.kind === "separation")!
    rule.owner = "company_requests.submit"
    h.store.save(h.host.editor, h.store.draft("alex").stamp, project)
    await choose()
    expect(await h.refused("separation", "new:company_requests.approve", "save", { rule: "makerChecker", field: "created_by" }, "requests"))
      .toBe("Another separation rule already uses the key " + rule.id + ". Delete or rename it before adding this rule.")
  } finally { h.close() }
}, 60_000)

test("a stored draft from before these rules is refused on load with a named reason and repaired on request", async () => {
  const h = studioHarness()
  try {
    await h.run("ontology", "+", "save", { namespace: "inventory", access: "__new__", accessId: "desk" })
    const project = h.project()
    Object.assign(project.domains!.find(domain => domain.namespace === "inventory")!, { access: "other.desk", readerRoles: ["ghost"] })
    const db = new Database(join(h.home, "studio.sqlite"))
    db.query("UPDATE draft SET content=? WHERE actor='alex'").run(JSON.stringify(project))
    db.close()
    const panel = h.view("security", "@", "domain/inventory")
    expect(panel.heading).toBe("This draft needs repair")
    expect(panel.notes[0]).toBe("The domain inventory names ghost, which is not a declared role. Add the role in Roles and policies or remove it.")
    expect(panel.controls.map(control => control.id)).toEqual(["repair-access", "discard-draft"])
    const repaired = await h.run("security", "@", "repair-access", {}, "domain/inventory")
    expect(repaired.message).toBe("Removed: Members of inventory that are not declared roles: ghost · The access policy other.desk of inventory. Review the release before publishing.")
    const domain = h.project().domains!.find(item => item.namespace === "inventory")!
    expect([domain.access, domain.readerRoles]).toEqual(["", []])
    expect(h.view("security", "@", "domain/inventory").heading).not.toBe("This draft needs repair")
  } finally { h.close() }
}, 60_000)

test("a draft whose separation rule is broken names the rule and offers no repair that cannot work", async () => {
  const h = studioHarness()
  try {
    await h.run("apps", "+records", "create", { title: "Requests", workflow: "approval" })
    await h.run("separation", "new:company_requests.approve", "save", { rule: "makerChecker", field: "created_by" }, "requests")
    const project = h.project()
    const rule = securityDomain(project, "company_requests").declarations.find(item => item.kind === "separation")!
    rule.spec = { rule: "makerChecker", requesterField: "gone" }
    const db = new Database(join(h.home, "studio.sqlite"))
    db.query("UPDATE draft SET content=? WHERE actor='alex'").run(JSON.stringify(project))
    db.close()
    const panel = h.view("security", "@", "requests")
    expect(panel.notes).toEqual(["Separation on Approve: Choose a text field of Record that records who asked.",
      "Separation rules and markings protect records, so Studio does not remove one to repair a draft. Discard returns to the published release."])
    expect(panel.controls.map(control => control.id)).toEqual(["discard-draft"])
  } finally { h.close() }
}, 60_000)

const guarded = (): DraftDeclaration[] => [
  { kind: "separation", id: "maker_checker_approve", owner: "inventory.approve", spec: { rule: "makerChecker", requesterField: "opened_by" } },
  { kind: "marking", id: "secret", spec: { label: "Secret", severity: "high", mask: { kind: "redacted" }, fields: [{ object: "Parcel", field: "code" }], confidentialOutcomes: ["inventory.approve"] } },
]
const policyOf = (id: string, spec: object): DraftDeclaration => ({ kind: "policy", id, spec: { label: "Policy " + id, readers: [], grants: [], reveal: [], declassify: [], ...spec } })

test("repair removes only the broken grants and keeps every valid separation, marking and confidential outcome", () => {
  const project = typed("inventory", [when("inventory.approve", "status", "open"), { role: "clerk", action: "inventory.approve", when: [{ field: "status", equals: "open" }] }],
    [...guarded(), policyOf("audit", { readers: ["auditor", "ghost"], reveal: [{ role: "auditor", marking: "secret" }, { role: "auditor", marking: "gone" }] }), policyOf("fine", { readers: ["auditor"] })])
  const before = structuredClone(project.domains![0]!.declarations)
  expect(() => checkSecurity(project)).toThrow()
  const removed = repairSecurity(project)
  expect(() => checkSecurity(project)).not.toThrow()
  const after = project.domains![0]!.declarations
  for (const item of before.filter(item => item.kind !== "policy" || item.id === "fine")) expect(after).toContainEqual(item)
  const spec = (id: string) => after.find(item => item.kind === "policy" && item.id === id)!.spec as { readers: unknown[]; reveal: unknown[]; grants: unknown[] }
  expect([spec("audit").readers, spec("audit").reveal]).toEqual([["auditor"], [{ role: "auditor", marking: "secret" }]])
  expect(spec("desk").grants).toEqual([{ role: "auditor", action: "inventory.approve" }, when("inventory.approve", "status", "open")])
  expect(removed).toEqual(["Policy desk · grant clerk inventory.approve when status is open", "Policy audit · reader ghost", "Policy audit · reveal auditor gone"])
})

test("repair refuses when a separation rule or marking is itself broken", () => {
  for (const [broken, name] of [
    [{ ...guarded()[0]!, spec: { rule: "makerChecker", requesterField: "missing" } }, "Separation rules and markings protect records"],
    [{ ...guarded()[1]!, spec: { ...guarded()[1]!.spec, fields: [{ object: "Parcel", field: "missing" }] } }, "Separation rules and markings protect records"],
  ] as const) {
    const project = typed("inventory", [], [broken as DraftDeclaration, policyOf("audit", { readers: ["ghost"] })])
    const before = structuredClone(project)
    expect(() => repairSecurity(project)).toThrow(name)
    expect(project).toEqual(before)
  }
  const orphaned = typed("inventory", [], guarded(), { access: "other.desk" })
  const before = structuredClone(orphaned)
  expect(() => repairSecurity(orphaned)).toThrow("Separation rules and markings protect records")
  expect(orphaned).toEqual(before)
})
