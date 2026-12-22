import { expect, test } from "bun:test"
import { emptyGovernance, projectObjectGovernance } from "../exact/object-governance.ts"
import { projectOntology } from "../exact/objects.ts"
import { exploreOntology } from "../exact/ontology.ts"
import { uiLimits } from "../exact/cardinality.ts"
import { draftRelation } from "../scripts/studio-compile.ts"
import { claimLabels, claimWording } from "../exact/access-relation.ts"
import { messages } from "../scripts/exact-strings.ts"
import { definitionsDir, typedAccess } from "./typed-access-fixture.ts"

const contract = await Bun.file(new URL("../exact/object-governance.contract", import.meta.url)).text()
const artifacts: unknown[] = await Bun.file(new URL("./fixtures/object-governance.definitions.json", import.meta.url)).json()
const controls = await Bun.file(new URL("../exact/controls.contract", import.meta.url)).text()
const keys = (shape: string) => (shape === "DeclaredClaim" ? controls : contract).split(`\nshape ${shape}\n`)[1]!.split("\n\n")[0]!.split("\n")
  .map(line => line.trim().split(":")[0]!).sort()
const payee = projectOntology(artifacts).types.find(type => type.id === "bank.Payee")!
const governance = payee.governance!

test("projection keys match the contract shapes", () => {
  expect(Object.keys(governance).sort()).toEqual(keys("ObjectGovernanceData"))
  for (const [shape, rows] of [["GovernanceField", governance.markedFields], ["GovernanceColumn", governance.columns],
    ["GovernanceRole", governance.roles], ["GovernanceSeparation", governance.separations], ["GovernanceLaw", governance.laws],
    ["GovernanceAction", governance.actions], ["DeclaredClaim", governance.claims], ["GovernanceCell", governance.roles.flatMap(role => role.cells)]] as const)
    for (const row of rows) expect(Object.keys(row).sort()).toEqual(keys(shape))
  expect(Object.keys(emptyGovernance()).sort()).toEqual(keys("ObjectGovernanceData"))
})

test("a field is marked only when the admitted definition marks it", () => {
  expect(governance.markedFields.map(field => [field.field, field.marking, field.severity, field.mask]))
    .toEqual([["account_number", "bank.banking", "high", "redacted"]])
  expect(governance.markedFields.some(field => field.field === "iban")).toBe(false)
  const unmarked = projectObjectGovernance(artifacts, { id: "bank.Payee", label: "Payee",
    fields: [{ id: "iban", label: "Iban" }, { id: "salary", label: "Salary" }] })
  expect(unmarked.markedFields.map(field => field.field)).toEqual(["account_number"])
  const explored = exploreOntology([payee], uiLimits()).items[0]!
  expect(explored.fields.find(field => field.id === "iban")!.marking).toBe("")
  expect(explored.fields.find(field => field.id === "account_number")!.marking).toBe("bank.banking")
})

test("roles, reveal grants and bound actions come from the admitted policy", () => {
  expect(governance.roles.map(role => role.id)).toEqual(["approver", "auditor", "clerk"])
  const allowed = (role: string) => governance.roles.find(r => r.id === role)!.cells.filter(cell => cell.allowed).map(cell => cell.id)
  expect(allowed("approver")).toEqual(["read", "bank.approve", "bank.release", "reveal:bank.banking"])
  expect(allowed("clerk")).toEqual(["read", "bank.approve", "bank.release"])
  expect(allowed("auditor")).toEqual(["read"])
  expect(governance.markedFields[0]!.revealedBy).toBe("Approver")
  expect(governance.actions.map(action => [action.id, action.mode, action.policy]))
    .toEqual([["bank.approve", "pin", "bank.permissions"], ["bank.release", "pin", "bank.permissions"]])
  expect(governance.laws.map(law => [law.id, law.classification])).toEqual([["revision_positive", "integrity"]])
})

test("every separation check carries a plain-language sentence", () => {
  expect(governance.separations.map(rule => [rule.kind, rule.action])).toEqual([
    ["makerChecker", "bank.approve"], ["independentActor", "bank.approve"],
  ])
  expect(governance.separationCount).toBe(2)
  expect(governance.separations[0]!.sentence).toBe("The person recorded in created by cannot approve the same Payee.")
  expect(governance.separations.every(rule => rule.sentence.length > 0)).toBe(true)
})

test("a declared claim is listed apart from the checks and named as not enforced in both languages", () => {
  expect(governance.claims).toEqual([
    { id: "priorApproval:bank.release:record", label: "Release", kind: "priorApproval", approvals: "Approve" },
    { id: "emergencyStop:bank.release:record", label: "Release", kind: "emergencyStop", approvals: "" },
  ])
  expect(governance.claimCount).toBe(2)
  expect(contract).toContain("DeclaredClaims(claims=governance.claims)")
  expect(controls).toContain(`text t("${claimWording}")`)
  expect(messages[claimWording]).toBe("إقرار مُعلن، لا يُفرض عند تشغيل الإجراء")
  for (const title of Object.values(claimLabels)) {
    expect(controls).toContain(`t("${title}")`)
    expect(messages[title]).toMatch(/[\u0600-\u06ff]/)
  }
})

test("absent facts stay empty and nothing is invented from names", () => {
  const bare = projectObjectGovernance([], { id: "bank.Payee", label: "Payee", fields: [{ id: "iban", label: "Iban", markings: ["x.y"] }] })
  expect(bare.markedFields.map(field => [field.label, field.severity, field.mask])).toEqual([["x.y", "", ""]])
  expect([bare.roles, bare.separations, bare.claims, bare.laws, bare.actions, bare.columns]).toEqual([[], [], [], [], [], []])
  expect(contract).not.toMatch(/sha256|sampleValue|Preview/)
})

const order = { id: "shop.Order", label: "Order", fields: [{ id: "status", label: "Status" }] }
const action = (id: string, access: string) => ({ artifact: { artifactId: id + ".action", kind: "action", payload: {
  actionId: id, access: { artifactId: access + ".policy", version: "1.0.0" },
  extensions: { "norn.v2/1.0.0": { action: { access, contract: { actionId: id, bindings: [{ mode: "pin", name: "order", objectType: "shop.Order" }] } } } },
} } })
const policy = (id: string, members: string[], rules: unknown[], separationOfDuties: unknown[] = []) => ({ artifact: {
  artifactId: id + ".policy", kind: "policy", payload: { policyId: id, rules, separationOfDuties,
    extensions: { "norn.v2/1.0.0": { access: { policyId: id, roles: members, separationOfDuties, version: "1.0.0" }, declared: true } } },
} })
const rule = (actions: string[], roles: string[], ...conditions: unknown[]) =>
  ({ actions, resourceType: "shop.Order", allOf: [{ role: { anyOf: roles } }, ...conditions] })
const notRequester = (name: string) => ({ resource: { name, op: "ne", value: { principalAttribute: "subject_id" } } })
const allowedOn = (data: ReturnType<typeof projectObjectGovernance>, column: string) =>
  data.roles.filter(role => role.cells.some(cell => cell.id === column && cell.allowed)).map(role => role.id)

test("only the policy an action names as its access admits it", () => {
  const data = projectObjectGovernance([
    action("shop.ship", "shop.main"),
    policy("shop.main", [], [rule(["shop.ship"], ["packer"])]),
    policy("shop.other", ["outsider"], [rule(["shop.ship"], ["intruder"], notRequester("created_by"))], [
      { action: "shop.ship", actorFields: ["created_by"], binding: "order", kind: "independentActor", resourceType: "shop.Order" }]),
  ], order)
  expect(allowedOn(data, "shop.ship")).toEqual(["packer"])
  expect(data.roles.map(role => role.id)).toEqual(["packer"])
  expect(data.actions.map(row => [row.id, row.policy, row.roles])).toEqual([["shop.ship", "shop.main", "Packer"]])
  expect(data.actions[0]!.sentence).toBe("Ship changes an existing Order under shop.main; Packer may run it.")
  expect(data.separations).toEqual([])
})

test("members of the access policy run every action that names it", () => {
  const data = projectObjectGovernance([
    action("shop.ship", "shop.main"), action("shop.pack", "shop.main"), action("shop.audit", "shop.review"),
    policy("shop.main", ["staff"], [rule(["shop.ship"], ["staff"]), rule(["shop.pack"], ["staff", "packer"])]),
    policy("shop.review", ["reviewer"], [rule(["shop.audit"], ["reviewer"])]),
  ], order)
  expect(allowedOn(data, "shop.ship")).toEqual(["staff"])
  expect(allowedOn(data, "shop.pack")).toEqual(["packer", "staff"])
  expect(allowedOn(data, "shop.audit")).toEqual(["reviewer"])
  const sentence = (id: string) => data.actions.find(row => row.id === id)!.sentence
  expect(sentence("shop.ship")).toBe("Ship changes an existing Order under shop.main; Staff runs every action through shop.main as a member.")
  expect(sentence("shop.pack")).toBe("Pack changes an existing Order under shop.main; Staff runs every action through shop.main as a member; Packer may run it.")
  expect(data.roles.find(role => role.id === "staff")!.sentence)
    .toBe("Staff may run Pack and Ship. As a member of shop.main it runs every action through that policy.")
  expect(data.roles.find(role => role.id === "packer")!.sentence).toBe("Packer may run Pack.")
})

test("an attribute condition is shown wherever the grant is", () => {
  const data = projectObjectGovernance([
    action("shop.ship", "shop.main"),
    policy("shop.main", ["staff"], [rule(["shop.ship"], ["staff"]),
      rule(["shop.ship"], ["courier"], { resource: { name: "status", op: "eq", value: "packed" } })]),
  ], order)
  const courier = data.roles.find(role => role.id === "courier")!
  expect(courier.cells.find(cell => cell.id === "shop.ship")).toEqual({ id: "shop.ship", allowed: true, condition: "only when status is packed" })
  expect(courier.sentence).toBe("Courier may run Ship only when status is packed.")
  expect(data.roles.find(role => role.id === "staff")!.cells.find(cell => cell.id === "shop.ship")!.condition).toBe("")
  expect(data.actions[0]!.sentence).toBe(
    "Ship changes an existing Order under shop.main; Staff runs every action through shop.main as a member; Courier may run it only when status is packed.")
  expect(data.actions[0]!.roles).toBe("Courier (only when status is packed), Staff")
})

test("independent actor rules on different bindings of one action are all shown", () => {
  const data = projectObjectGovernance([
    action("shop.ship", "shop.main"),
    policy("shop.main", ["staff"], [rule(["shop.ship"], ["staff"])], [
      { action: "shop.ship", actorFields: ["created_by"], binding: "order", kind: "independentActor", resourceType: "shop.Order" },
      { action: "shop.ship", actorFields: ["packed_by"], binding: "parcel", kind: "independentActor", resourceType: "shop.Order" }]),
  ], order)
  expect(data.separations.map(rule => [rule.id, rule.sentence])).toEqual([
    ["independentActor:shop.ship:order", "Ship must be done by someone other than the person recorded in created by on order."],
    ["independentActor:shop.ship:parcel", "Ship must be done by someone other than the person recorded in packed by on parcel."],
  ])
})

test("a compiled typed member runs every admitted action and a conditional grant shows its condition", () => {
  const data = projectObjectGovernance([], { id: "depot.Parcel", label: "Parcel", fields: [{ id: "code", label: "Code" }] },
    draftRelation(definitionsDir, typedAccess()))
  const cell = (role: string, column: string) => data.roles.find(item => item.id === role)?.cells.find(item => item.id === column)
  expect(cell("duty_clerk", "depot.approve")).toEqual({ id: "depot.approve", allowed: true, condition: "" })
  expect(cell("duty_clerk", "depot.ship")).toEqual({ id: "depot.ship", allowed: true, condition: "" })
  expect(cell("duty_auditor", "depot.approve")).toEqual({ id: "depot.approve", allowed: true, condition: "only when code is open" })
  expect(cell("duty_auditor", "depot.ship")!.allowed).toBe(false)
  expect(data.roles.find(item => item.id === "duty_clerk")!.sentence)
    .toBe("Duty clerk may read Parcel and run Approve and Ship. As a member of depot.reader it runs every action through that policy.")
  expect(data.actions.find(item => item.id === "depot.approve")!.sentence).toBe(
    "Approve changes an existing Parcel under depot.reader; Duty clerk runs every action through depot.reader as a member; Duty auditor may run it only when code is open.")
}, 60_000)
