import { expect, test } from "bun:test"
import { createHash } from "node:crypto"
import { fieldMarking, projectObjectGovernance, type ObjectGovernanceInput } from "../exact/object-governance.ts"

const contract = await Bun.file(new URL("../exact/object-governance.contract", import.meta.url)).text()
const keys = (shape: string) => contract.split(`\nshape ${shape}\n`)[1]!.split("\n\n")[0]!.split("\n")
  .map(line => line.trim().split(":")[0]!).sort()

const project = (id: string, fields: string[], extra: Partial<ObjectGovernanceInput> = {}) => projectObjectGovernance({
  id, label: id.split(".").at(-1)!, description: "", incomingCount: 0, outgoingCount: 1, mappingCount: 0, interfaces: [],
  fields: fields.map(field => ({ id: field, label: field, kind: "Text" })), ...extra,
})

function exact(data: ReturnType<typeof projectObjectGovernance>) {
  expect(Object.keys(data).sort()).toEqual(keys("ObjectGovernanceData"))
  for (const [shape, rows] of [["MarkedFieldPolicy", data.markedFields], ["GovernanceRole", data.roles],
    ["GovernanceLaw", data.laws], ["GovernanceAction", data.actions]] as const) {
    for (const row of rows) {
      expect(Object.keys(row).sort()).toEqual(keys(shape))
      expect(Object.values(row)).not.toContain(undefined)
    }
    expect(new Set(rows.map(row => row.id)).size).toBe(rows.length)
  }
  expect([data.markedCount, data.roleCount, data.lawCount, data.actionCount])
    .toEqual([data.markedFields.length, 4, data.laws.length, data.actions.length])
  expect(data.laws.length).toBeGreaterThanOrEqual(2)
  expect(data.laws.length).toBeLessThanOrEqual(4)
  expect(data.actions.length).toBeGreaterThanOrEqual(2)
  expect(data.actions.length).toBeLessThanOrEqual(3)
}

test("classifies sensitive fields by whole words of id or type", () => {
  for (const [id, category] of [["iban", "banking"], ["bankAccount", "banking"], ["work_email", "pii"], ["national_id", "pii"],
    ["taxId", "pii"], ["credit_limit", "commercial"], ["interest_rate", "commercial"], ["fine_gold", "commercial"]] as const)
    expect(fieldMarking(id, "Text")).toMatchObject({ marked: true, category })
  expect(fieldMarking("reach", "Email")).toMatchObject({ category: "pii", tone: "amber", label: "Marked · PII" })
  for (const id of ["id", "status", "generated_at", "feedback", "discarded", "accounting_period", "operator", "name"])
    expect(fieldMarking(id, "Text")).toEqual({ marked: false, label: "", category: "", tone: "neutral" })
})

test("projects domain laws from fields the type really has", () => {
  for (const [id, fields, expression] of [
    ["credit.CreditFacility", ["id", "exposure", "credit_limit"], "assert(exposure >= 0 && exposure <= credit_limit)"],
    ["credit.LedgerPosting", ["id", "gl_amount", "bank_amount"], "assert(abs(gl_amount - bank_amount) == 0 || review.accepted)"],
    ["treasury.GoldLot", ["id", "in_fine_g", "out_fine_g"], "assert(abs(in_fine_g - out_fine_g) == 0.000)"],
    ["purchasing.Order", ["id", "amount", "received"], "assert(received <= amount && amount > 0)"],
  ] as const) {
    const data = project(id, [...fields])
    exact(data)
    expect(data.laws[0]!.expression).toBe(expression)
    expect(data.laws.every(law => law.scope === id)).toBe(true)
  }
  expect(project("purchasing.Order", ["id"]).laws.map(law => law.id))
    .toEqual(["identity_immutable", "linked_referential_integrity", "field_bounds_enforced"])
})

test("a type with nothing restricted invents no fields or marking laws", () => {
  const data = project("custom.Widget", ["id", "colour"], { outgoingCount: 0 })
  exact(data)
  expect(data.markedFields).toEqual([])
  expect(data.laws.map(law => law.id)).toEqual(["identity_immutable", "field_bounds_enforced"])
  expect(data.actions.map(action => action.id)).toEqual(["propose_change", "approve_change"])
})

test("reveal receipts are a deterministic sha256 prefix", () => {
  const receipt = () => project("custom.Widget", ["email"]).markedFields[0]!.revealReceipt
  const expected = createHash("sha256").update(JSON.stringify(["custom.Widget", "email", "pii"])).digest("hex")
  expect(receipt()).toBe("sha256:" + expected.slice(0, 16))
  expect(receipt()).toBe(receipt())
})

test("governance preview uses honest preview labels", () => {
  const data = project("credit.CreditFacility", ["id", "exposure", "credit_limit", "iban"])
  expect(data.laws.every(law => law.enforcement === "Preview · Law")).toBe(true)
  expect(contract).toContain("Preview reveal · ")
  expect(contract).toContain("\"Receipted action\"")
  expect(contract).not.toContain("Kernel · Enforced")
  expect(contract).not.toContain("Reveal audited · ")
  expect(contract).not.toContain("Receipt pinned")
})
