import { expect, test } from "bun:test"
import { emptyGovernance, projectObjectGovernance } from "../exact/object-governance.ts"
import { projectOntology } from "../exact/objects.ts"
import { exploreOntology } from "../exact/ontology.ts"
import { uiLimits } from "../exact/cardinality.ts"

const contract = await Bun.file(new URL("../exact/object-governance.contract", import.meta.url)).text()
const artifacts: unknown[] = await Bun.file(new URL("./fixtures/object-governance.definitions.json", import.meta.url)).json()
const keys = (shape: string) => contract.split(`\nshape ${shape}\n`)[1]!.split("\n\n")[0]!.split("\n")
  .map(line => line.trim().split(":")[0]!).sort()
const payee = projectOntology(artifacts).types.find(type => type.id === "bank.Payee")!
const governance = payee.governance!

test("projection keys match the contract shapes", () => {
  expect(Object.keys(governance).sort()).toEqual(keys("ObjectGovernanceData"))
  for (const [shape, rows] of [["GovernanceField", governance.markedFields], ["GovernanceColumn", governance.columns],
    ["GovernanceRole", governance.roles], ["GovernanceSeparation", governance.separations], ["GovernanceLaw", governance.laws],
    ["GovernanceAction", governance.actions], ["GovernanceCell", governance.roles.flatMap(role => role.cells)]] as const)
    for (const row of rows) expect(Object.keys(row).sort()).toEqual(keys(shape))
  expect(Object.keys(emptyGovernance()).sort()).toEqual(keys("ObjectGovernanceData"))
})

test("a field is marked only when the admitted definition marks it", () => {
  expect(governance.markedFields.map(field => [field.field, field.marking, field.severity, field.mask]))
    .toEqual([["account_number", "bank.banking", "high", "redacted"]])
  expect(governance.markedFields.some(field => field.field === "iban")).toBe(false)
  const unmarked = projectObjectGovernance(artifacts, { id: "bank.Payee", label: "Payee",
    fields: [{ id: "iban", label: "Iban" }, { id: "salary", label: "Salary" }] })
  expect(unmarked.markedFields).toEqual([])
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
    ["priorApproval", "bank.release"], ["emergencyStop", "bank.release"],
  ])
  expect(governance.separations[0]!.sentence).toBe("The person recorded in created by cannot approve the same Payee.")
  expect(governance.separations.every(rule => rule.sentence.length > 0)).toBe(true)
})

test("absent facts stay empty and nothing is invented from names", () => {
  const bare = projectObjectGovernance([], { id: "bank.Payee", label: "Payee", fields: [{ id: "iban", label: "Iban", markings: ["x.y"] }] })
  expect(bare.markedFields.map(field => [field.label, field.severity, field.mask])).toEqual([["x.y", "", ""]])
  expect([bare.roles, bare.separations, bare.laws, bare.actions, bare.columns]).toEqual([[], [], [], [], []])
  expect(contract).not.toMatch(/sha256|sampleValue|Preview/)
})
