import { strict as assert } from "node:assert"
import type { Comparison } from "../exact/blueprint.ts"
import { fieldMeasures } from "../exact/formula.ts"
import { plainComparison } from "../exact/record-model.ts"
import { matchesRecord } from "../exact/records.ts"
import { decideRow, ruleBench, ruleRow, typedRecord } from "../exact/rule-table.ts"
import { starterModel } from "./model-source.ts"
import { sampleValues } from "./studio-examples.ts"
import { makeDesign } from "./studio-project.ts"
import { observePast, type PastTrial } from "./studio-trace.ts"

const tests = (["eq", "ne", "gt", "ge", "lt", "le"] as const).flatMap((operator): Comparison[] => [{ field: "due", operator, value: "2026-01-15" }, { field: "due", operator, value: "done", other: true }])
const never: Comparison = { field: "amount", operator: "ge", value: "1" }
const days = ["", "2026-01-14", "2026-01-15", "2026-01-16"], seen = new Set<string>()
let compared = 0
for (const kind of ["need", "when", "route"] as const) {
  const app = makeDesign("records", "Site visits", "People", "site-visits")
  app.model = starterModel("Name", false)
  const [role] = app.model.roles, stage = app.model.initial
  app.model.fields.push({ key: "amount", label: "Amount", kind: "int", required: true },
    { key: "due", label: "Due", kind: "date", required: false, nullable: true }, { key: "done", label: "Done", kind: "date", required: false, nullable: true })
  for (const [at, test] of tests.entries()) {
    if (kind === "route" && !plainComparison(test, app.model.fields)) continue
    app.model.steps.push({ key: kind + at, label: kind + " " + at, from: stage, to: kind + "_" + at, role: role!.key, independent: false, ...(kind === "route" ? { when: [test] } : {}) })
    if (kind !== "route") app.model.rules.push({ key: "stop_" + kind + at, label: "Stop " + kind + " " + at, on: kind + at, ...(kind === "need" ? test : { ...never, when: [test] }) })
  }
  const measures = fieldMeasures(app.model.fields), bench = ruleBench(measures), rows = app.model.rules.map(ruleRow)
  const trials = days.flatMap(due => days.flatMap(done => app.model.steps.map((step): PastTrial => ({ action: step.key, actor: "sam", creator: "kim", updater: "kim", values: { name: "North", amount: "0", due, done } }))))
  const answers = await observePast(app, trials)
  for (const [at, { action, values }] of trials.entries()) {
    const step = app.model.steps.find(item => item.key === action)!, said = answers[at]?.split(".").at(-1)
    const expected = step.when?.some(test => !matchesRecord(app.model.fields, values, test)) ? "route_condition"
      : decideRow(rows, bench, action, typedRecord(measures, values), { creator: false, updater: false })
    assert.equal(said, expected, `${action} with ${values.due || "no date"} and ${values.done || "no date"}`)
    if (!values.due) assert.equal(!!said, kind === "route", `${action} without a date`)
    seen.add(kind + (said ? " refused" : " allowed"))
  }
  for (const rule of app.model.rules) for (const refused of [false, true]) {
    const sample = sampleValues(app, [rule.on], rule, refused, refused ? { selectedWhen: "match" } : {})
    assert.equal(decideRow(rows, bench, rule.on, typedRecord(measures, sample), { creator: false, updater: false }), refused ? rule.key : "", `${rule.key} ${refused}`)
  }
  compared += trials.length
}
assert.equal(seen.size, 6)
console.log(`A missing date reads the same in Studio and in the engine: ${compared} records and steps.`)
