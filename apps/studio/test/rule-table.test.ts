import { expect, test } from "bun:test"
import type { AppField, AppRule, Comparison } from "../exact/blueprint.ts"
import { conditionMatches } from "../exact/record-model.ts"
import { fieldMeasures } from "../exact/formula.ts"
import { boundaryValues, decideRow, reviewRows, rowRefuses, rowRule, ruleBench, ruleRow, type RuleRecord } from "../exact/rule-table.ts"

const fields = [
  { key: "name", label: "Name", kind: "text", required: false }, { key: "amount", label: "Amount", kind: "int", required: true },
  { key: "urgent", label: "Urgent", kind: "bool", required: false },
] as AppField[]
const measures = fieldMeasures(fields), bench = ruleBench(measures)
const rule = (key: string, field: string, operator: Comparison["operator"], value: string, more: Partial<AppRule> = {}): AppRule =>
  ({ key, label: "Stop " + key, on: "create", field, operator, value, ...more })
const nobody = { creator: false, updater: false }

function refuses(item: AppRule, record: RuleRecord, people = nobody) {
  const matches = (test: Comparison) => conditionMatches(record[test.field], fields.find(field => field.key === test.field)!, test)
  if (!(item.when ?? []).every(matches)) return false
  if (item.kind && item.kind !== "condition") return item.kind === "different_creator" ? people.creator : item.kind === "different_updater" ? people.updater : people.creator || people.updater
  const needs = [item, ...item.conditions ?? []].map(matches)
  return !(item.combine === "any" ? needs.some(Boolean) : needs.every(Boolean))
}

const records = boundaryValues(measures[0]!, ["Site"]).flatMap(name => boundaryValues(measures[1]!, ["10", "12"]).flatMap(amount => [true, false].map(urgent => ({ name, amount, urgent }))))
const comparisons: Comparison[] = [
  ...(["eq", "ne", "gt", "ge", "lt", "le"] as const).map(operator => ({ field: "amount", operator, value: "10" })), { field: "amount", operator: "lt", value: "12" },
  { field: "name", operator: "present", value: "" }, { field: "name", operator: "eq", value: "Site" }, { field: "urgent", operator: "eq", value: "true" },
]

test("a row refuses exactly the records its rule refuses, and saving it back changes nothing", () => {
  let compared = 0
  for (const main of comparisons) for (const second of [undefined, ...comparisons]) for (const combine of ["all", "any"] as const) for (const guard of [undefined, ...comparisons]) {
    const item = rule("a", main.field, main.operator, main.value, { ...(second ? { conditions: [second], combine } : {}), ...(guard ? { when: [guard] } : {}) })
    const row = ruleRow(item), saved = rowRule(row)
    for (const record of records) {
      expect(rowRefuses(row, bench, record, nobody)).toBe(refuses(item, record))
      expect(refuses(saved, record)).toBe(refuses(item, record))
      compared++
    }
  }
  expect(compared).toBeGreaterThan(10_000)
})

test("a rule that cannot be stored says what to do", () => {
  const row = ruleRow(rule("a", "amount", "le", "10"))
  expect(() => rowRule({ ...row, parts: [] })).toThrow("Add at least one condition")
  expect(() => rowRule({ ...row, parts: [{ id: "x", field: "name", operator: "present", value: "", need: false, other: false }] })).toThrow("Add a second condition")
  expect(() => rowRule({ ...row, person: "creator" })).toThrow("Choose Edit or a workflow step")
})

test("a new condition narrows the refusal", () => {
  const row = ruleRow(rule("a", "amount", "le", "10"))
  const saved = rowRule({ ...row, parts: [...row.parts, { id: "x", field: "urgent", operator: "eq", value: "true", need: false, other: false }] })
  expect(saved).toMatchObject({ field: "amount", operator: "le", value: "10", when: [{ field: "urgent", operator: "eq", value: "true" }] })
})

test("the first matching row decides and hidden or impossible rows are named", () => {
  const rows = [rule("over", "amount", "le", "10"), rule("far", "amount", "le", "100"), rule("odd", "amount", "ne", "5", { when: [{ field: "amount", operator: "eq", value: "6" }] })].map(ruleRow)
  expect(decideRow(rows, bench, "create", { amount: 101 }, nobody)).toBe("over")
  expect(decideRow(rows, bench, "create", { amount: 3 }, nobody)).toBe("")
  const report = reviewRows(rows, measures, ["create", "edit"])
  expect(report.findings).toEqual([{ key: "far", kind: "covered", by: ["over"] }, { key: "odd", kind: "never", by: [] }])
  expect(report.blocked).toEqual([])
})

test("rules that leave nothing through are reported", () => {
  const rows = [rule("low", "amount", "ge", "10", { on: "all" }), rule("high", "amount", "lt", "10", { on: "all" })].map(ruleRow)
  expect(reviewRows(rows, measures, ["create", "edit", "approve"])).toMatchObject({ complete: true, findings: [], blocked: ["create", "edit", "approve"] })
})

test("person rows compare who did the earlier work", () => {
  const row = ruleRow({ ...rule("a", "", "present", ""), kind: "different_both", on: "approve", when: [{ field: "amount", operator: "gt", value: "10" }] })
  expect(rowRefuses(row, bench, { amount: 11 }, { creator: false, updater: true })).toBe(true)
  expect(rowRefuses(row, bench, { amount: 10 }, { creator: true, updater: true })).toBe(false)
  expect(rowRule(row).kind).toBe("different_both")
})
