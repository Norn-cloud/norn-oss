import { strict as assert } from "node:assert"
import type { AppRule, Blueprint } from "../exact/blueprint.ts"
import type { StudioPanel } from "../exact/studio-view.ts"
import { ruleSheet } from "../exact/rule-grid.ts"
import { trialRow, type RuleInput } from "../exact/rule-table.ts"
import { starterModel } from "./model-source.ts"
import { form, type Active, type Result } from "./studio-form.ts"
import { dutyOf, projectOf } from "./studio-ontology.ts"
import { makeDesign } from "./studio-project.ts"
import { ruleTable } from "./studio-rule-table.ts"

const app = makeDesign("records", "Site requests", "People", "site-requests")
app.model = starterModel()
app.model.fields.push({ key: "amount", label: "Amount", kind: "int", required: true }, { key: "urgent", label: "Urgent", kind: "bool", required: false }, { key: "note", label: "Note", kind: "text", required: false })
const rule = (key: string, on: string, more: Partial<AppRule>): AppRule => ({ key, label: "Stop " + key, on, field: "amount", operator: "le", value: "5000", ...more })
app.model.rules = [
  rule("too_large", "create", {}),
  rule("explain", "create", { field: "note", operator: "present", value: "", when: [{ field: "urgent", operator: "eq", value: "true" }] }),
  rule("outside", "submit", { operator: "ge", value: "10", conditions: [{ field: "amount", operator: "le", value: "4000" }], combine: "all" }),
  rule("same_person", "approve", { kind: "different_creator", field: "", operator: "present", value: "", when: [{ field: "amount", operator: "gt", value: "1000" }] }),
]
app.model.steps.find(step => step.key === "approve")!.independent = false
const people = [{ id: "sam", name: "Sam" }, { id: "kim", name: "Kim" }, { id: "alex", name: "Alex" }]
const project: Blueprint = projectOf([app], [{ user: "sam", duty: dutyOf(app, "editor") }, { user: "kim", duty: dutyOf(app, "reviewer") }, { user: "alex", duty: dutyOf(app, "editor") }, { user: "alex", duty: dutyOf(app, "reviewer") }])
const ctx: Active = { app, project, people, dir: "/tmp", editor: { id: "alex", assign: true, publish: true } }

function open(item = "") {
  const panel: StudioPanel = { app: app.id, section: "rules", item, stamp: "rules", release: "", state: "Draft", stale: false, saved: false, apps: [], tools: [], title: "", caption: "", group: "", rows: [], heading: "", description: "", decisions: [], matrices: [], graphs: [], layouts: [], terms: [], vocabulary: [], fields: [], controls: [], notes: [], review: "", testing: "" }
  const table = form(panel)
  ruleTable(table, ctx, () => {})
  const inputs = (values: readonly string[]): RuleInput[] => panel.fields.map((field, i) => ({ key: field.key, value: values[i]! }))
  const run = (command: string, changes: Record<string, string>) => table.submit({ command, digest: "", values: panel.fields.map(field => changes[field.key] ?? field.value) }) as Promise<Result>
  return { panel, sheet: panel.sheet!, inputs, run }
}
const edit = (row: string, column: string, operator: string, value: string, part = "", label = "") => ({ "edit.row": row, "edit.column": column, "edit.operator": operator, "edit.value": value, "edit.part": part, "edit.label": label })

const table = open()
let proved = 0
for (const sample of table.sheet.samples) for (const [kind, values] of [["refused", sample.refused], ["passed", sample.passed]] as const) {
  assert(values.length, sample.row + " has a " + kind + " example")
  const inputs = table.inputs(values), local = trialRow(table.sheet, inputs)
  const engine = await table.run("try", Object.fromEntries(inputs.map(item => [item.key, item.value])))
  assert.equal(engine.outcome, local.outcome, sample.row + " " + kind)
  if (kind === "refused") assert.equal(engine.stopped, sample.row)
  if (kind === "refused") assert.equal(local.row, sample.row)
  proved++
}
assert.equal(proved, 8)

await assert.rejects(table.run("add", edit("create", "name", "present", "", "", "Name it")), /cannot refuse a record on its own/)
await assert.rejects(table.run("cell", edit("too_large", "amount", "gt", "lots", "need0")), /Enter a whole number for Amount/)
await assert.rejects(table.run("set", edit("too_large", "label", "", "")), /Say what people should see/)
await assert.rejects(table.run("set", edit("too_large", "person", "", "creator")), /Choose Edit or a workflow step/)
assert.equal(app.model.rules.length, 4)

await table.run("cell", edit("too_large", "amount", "gt", "3000", "need0"))
assert.deepEqual(app.model.rules[0], { key: "too_large", label: "Stop too_large", on: "create", field: "amount", operator: "le", value: "3000" })
await open().run("add", edit("create", "amount", "gt", "2000", "", "Keep it small"))
assert.equal(app.model.rules.at(-1)!.key, "keep_it_small")
await open().run("move", edit("keep_it_small", "", "", "too_large"))
assert.deepEqual(app.model.rules.map(item => item.key), ["keep_it_small", "too_large", "explain", "outside", "same_person"])
const shadowed = open()
assert.deepEqual(shadowed.sheet.findings.filter(item => item.kind === "covered"), [{ key: "too_large", kind: "covered", by: ["keep_it_small"] }])
const view = ruleSheet("en", shadowed.sheet, shadowed.inputs(shadowed.panel.fields.map(field => field.key === "try.value.amount" ? "3500" : field.value)), { outcome: "", stopped: "", at: "" }, { row: "", column: "" }, false)
assert.equal(view.verdict.row, "keep_it_small")
assert.deepEqual(view.grid.rows.map(row => row.lit), [true, false, false, false, false])
assert.equal(view.grid.foot[0]!.lit, false)
await open().run("remove", edit("keep_it_small", "", "", ""))
await open().run("keep", {})
assert.equal(app.examples?.length, 1)
const kept = open()
assert.equal(kept.sheet.saved[0]!.values.length, kept.panel.fields.length)
assert.equal((await kept.run("cases", {})).outcome, "matched")
console.log("Rule table checks passed: " + proved + " examples agree with the engine, edits, order, overlaps and saved tests.")
