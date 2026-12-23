import { strict as assert } from "node:assert"
import { mkdirSync, mkdtempSync, readdirSync, rmSync, statSync, utimesSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import type { AppRule, Blueprint } from "../exact/blueprint.ts"
import type { SourceRule } from "../exact/studio-schema.ts"
import type { StudioPanel } from "../exact/studio-view.ts"
import { ruleSheet } from "../exact/rule-grid.ts"
import { emptyPast, trialRow, type RuleInput } from "../exact/rule-table.ts"
import { modelSource, starterModel } from "./model-source.ts"
import { form, type Active, type Result } from "./studio-form.ts"
import { dutyOf, projectOf } from "./studio-ontology.ts"
import { makeDesign } from "./studio-project.ts"
import { applySourceRules, readSourceRules, rowTest } from "./source-rules.ts"
import type { PastSource } from "./studio-past-records.ts"
import { ruleTable } from "./studio-rule-table.ts"
import { probeOf } from "./studio-source-rules.ts"
import { casesOf, hurry, observeRules, onceEach, openBench, testsWaiting } from "./studio-trace.ts"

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

const nothing: PastSource = { place: "published", person: "Alex", rows: [], broken: 0, events: [], unclear: [], model: structuredClone(app.model) }
let past = nothing
function open(item = "") {
  const panel: StudioPanel = { app: app.id, section: "rules", item, stamp: "rules", release: "", state: "Draft", stale: false, saved: false, apps: [], tools: [], title: "", caption: "", group: "", rows: [], heading: "", description: "", decisions: [], graphs: [], layouts: [], terms: [], vocabulary: [], fields: [], controls: [], notes: [], review: "", testing: "" }
  const table = form(panel)
  ruleTable(table, ctx, () => {}, async () => past)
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
await assert.rejects(table.run("cell", edit("too_large", "amount", "gt", "lots", "need0")), /Enter a (?:whole )?number for Amount/)
for (const large of ["9999999999", "-1,000,000,001"]) await assert.rejects(table.run("cell", edit("too_large", "amount", "gt", large, "need0")), /Use a number from \u22121,000,000,000 to 1,000,000,000 for Amount/)
for (const wrong of ["", "2.5", "1e3", "--4"]) await assert.rejects(table.run("cell", edit("too_large", "amount", "gt", wrong, "need0")), /Enter a (?:whole )?number for Amount/)
await assert.rejects(table.run("set", edit("too_large", "label", "", "")), /Write the message people will see/)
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
const view = ruleSheet("en", shadowed.sheet, shadowed.inputs(shadowed.panel.fields.map(field => field.key === "try.value.amount" ? "3500" : field.value)), { outcome: "", stopped: "", at: "", past: emptyPast(), looking: false }, { row: "", column: "" }, false)
assert.equal(view.verdict.row, "keep_it_small")
assert.deepEqual(view.grid.rows.map(row => row.lit), [true, false, false, false, false])
assert.equal(view.grid.foot[0]!.lit, false)
await open().run("remove", edit("keep_it_small", "", "", ""))
await open().run("keep", {})
assert.equal(app.examples?.length, 1)
const kept = open()
assert.equal(kept.sheet.saved[0]!.values.length, kept.panel.fields.length)
assert.equal((await kept.run("cases", {})).outcome, "matched")

const settled = structuredClone(app.model.rules)
for (const [typed, stored] of [["0", "0"], ["-0", "0"], ["-250", "-250"], ["40,000", "40000"], ["\u0664\u0660\u066c\u0660\u0660\u0660", "40000"], ["1000000000", "1000000000"]] as const) {
  await open().run("cell", edit("too_large", "amount", "gt", typed, "need0"))
  assert.equal(app.model.rules.find(item => item.key === "too_large")!.value, stored, typed)
}
app.model.rules = settled

app.history = true
const recorded = (id: string, amount: number, creator: string, approver = "") => {
  const event = (revision: number, step: string, actor: string) => ({ id: id + "-" + revision, version: 1, state: "", values: { record_ref: id, revision, step_key: step, actor_id: "user:" + actor } })
  return {
    row: { id, version: 1, state: "", values: { reference: id, label: "Gate " + id, name: "Gate " + id, amount, urgent: false, note: "", stage: approver ? "approved" : "draft", revision: approver ? 3 : 1, created_by: "user:" + creator, updated_by: "user:" + (approver || creator), updated_at: "2026-02-01T10:00:0" + id.length + "Z" } },
    events: [event(1, "create", creator), ...(approver ? [event(2, "submit", creator), event(3, "approve", approver)] : [])],
  }
}
const stored = [recorded("R-1", 900, "sam"), recorded("R-2", 3500, "sam", "kim"), recorded("R-3", 2500, "alex", "alex"), recorded("R-4", 3001, "alex")]
const partial = recorded("R-5", 1, "sam")
delete (partial.row.values as Record<string, unknown>).amount
past = { ...nothing, rows: [...stored, partial].map(item => item.row), events: stored.flatMap(item => item.events) }
app.model.rules = app.model.rules.filter(item => ["too_large", "same_person"].includes(item.key))
const looked = (await open().run("past", {})).past!
assert.deepEqual([looked.checked, looked.refused, looked.missing, looked.added, looked.freed], [4, 3, 1, 2, 0])
assert.deepEqual(looked.records.map(item => [item.id, item.change]).sort(), [["R-2", "added"], ["R-3", ""], ["R-4", "added"]])
assert.deepEqual(looked.rows, [{ key: "too_large", refused: 2, checked: 4, waiting: 0, elsewhere: 0 }, { key: "same_person", refused: 1, checked: 2, waiting: 2, elsewhere: 0 }])
assert.deepEqual(looked.records.map(item => [item.id, item.row, item.person]).sort(), [["R-2", "too_large", ""], ["R-3", "same_person", "Alex"], ["R-4", "too_large", ""]])
const damaged = ([["amount", 1.5], ["amount", 5e12], ["amount", "1"], ["reference", 7], ["created_by", false]] as const).map(([key, value], at) => {
  const { row } = recorded("D-" + at, 5000, "sam")
  return { ...row, values: { ...row.values, [key]: value } }
})
const usable = past
for (const rows of [[...damaged, ...past.rows], [...past.rows, ...damaged].reverse()]) {
  past = { ...usable, rows, broken: 2 }
  const { broken, ...rest } = (await open().run("past", {})).past!, { broken: none, ...clean } = looked
  assert.deepEqual([broken, none], [damaged.length + 2, 0])
  assert.deepEqual({ ...rest, records: rest.records.map(item => item.id).sort() }, { ...clean, records: clean.records.map(item => item.id).sort() }, "a damaged record never changes the answer for the others")
}
past = usable
const again = open(), replay = looked.records.find(item => item.id === "R-3")!
assert.equal((await again.run("try", Object.fromEntries(again.inputs(replay.values).map(item => [item.key, item.value])))).stopped, "same_person")
await open().run("set", edit("too_large", "live", "", "false"))
assert.equal(app.model.rules.find(item => item.key === "too_large")!.off, true)
assert(!modelSource(app).includes(`code: "too_large"`), "an off rule is left out of the published source")
await open().run("cell", edit("too_large", "amount", "gt", "1", "need0"))
assert.equal(app.model.rules.find(item => item.key === "too_large")!.off, true, "editing keeps a rule off")
assert.deepEqual((await open().run("past", {})).past!.rows.map(item => item.key), ["same_person"])
await open().run("set", edit("too_large", "live", "", "true"))
assert(modelSource(app).includes(`code: "too_large"`))

app.model.fields.push({ key: "units", label: "Units", kind: "int", required: true }, { key: "budget", label: "Budget", kind: "int", required: true }, { key: "starts", label: "Starts", kind: "date", required: true }, { key: "ends", label: "Ends", kind: "date", required: true })
app.model.rules = []
const joined = [["amount * units", "gt", "40,000", "false"], ["amount * units", "gt", "budget", "true"], ["ends", "lt", "starts", "true"], ["ends", "gt", "2026-12-31", "false"], ["amount + units - budget", "ge", "900", "false"]] as const
for (const [field, operator, value, other] of joined) await open().run("add", { ...edit("create", field, operator, value, "", "Stop " + app.model.rules.length), "edit.other": other })
for (const [field, operator, value, other] of [["amount * units * budget", "gt", "1", "false"], ["amount * starts", "gt", "1", "false"], ["amount", "gt", "starts", "true"], ["amount", "gt", "$5", "false"]] as const)
  await assert.rejects(open().run("add", { ...edit("create", field, operator, value, "", "Refused"), "edit.other": other }))
assert.equal(app.model.rules.length, joined.length)
const mixed = open()
let agreed = 0
for (const sample of mixed.sheet.samples) for (const values of [sample.refused, sample.passed]) {
  const inputs = mixed.inputs(values), local = trialRow(mixed.sheet, inputs), engine = await mixed.run("try", Object.fromEntries(inputs.map(item => [item.key, item.value])))
  assert.deepEqual([engine.outcome, engine.stopped], [local.outcome, local.row], sample.row)
  agreed++
}
assert.equal(agreed, joined.length * 2)

const orderInput = "units: Units, unit_cost: Money, currency: T.currency(), ordered_on: T.date(), promised_on: T.date()"
const orderChecks = 'Norn.refuseIf(ctx.input.units <= 0, NoUnits), Norn.refuseIf(E.lt(ctx.input.promised_on, ctx.input.ordered_on), PromisedEarly), Norn.refuseIf(ctx.input.currency !== "USD", OtherCurrency), Norn.refuseIf(E.gt(E.mul(ctx.input.unit_cost, ctx.input.units), E.dec("40000.00")), OverLimit)'
const orderValues = "units: ctx.input.units, unit_cost: ctx.input.unit_cost, currency: ctx.input.currency, ordered_on: ctx.input.ordered_on, promised_on: ctx.input.promised_on"
const module = { path: "orders.norn.ts", source: `import { E, Norn, T } from "@norn/authoring/v2"

const Text = T.text({ maxBytes: 120 })
const Units = T.int({ lo: 0, hi: 100000 })
const Money = T.decimal({ scale: 2, lo: "0.00", hi: "1000000.00" })
const Cost = T.decimal({ scale: 2, lo: "0.00", hi: "1000000.00", currencySource: { property: "currency" } })

export const orders = Norn.domain({ namespace: "orders", version: "1.0.0", scope: ["org", "environment"], access: "orders.reader" })
export const NoUnits = Norn.refusal(orders, { code: "no_units", status: "precondition" })
export const OverLimit = Norn.refusal(orders, { code: "over_limit", status: "precondition" })
export const PromisedEarly = Norn.refusal(orders, { code: "promised_before_ordered", status: "precondition" })
export const OtherCurrency = Norn.refusal(orders, { code: "other_currency", status: "precondition" })

export const Order = Norn.object(orders, {
  name: "Order",
  implements: ["core.Process"],
  properties: { id: Text, units: Units, unit_cost: Cost, currency: T.currency(), ordered_on: T.date(), promised_on: T.date() },
})

export const new_order = Norn.action(orders, {
  id: "new_order",
  access: "orders.permissions",
  produces: { record: Order },
  input: { reference: Text, ${orderInput} },
  refusal: [NoUnits, PromisedEarly, OtherCurrency, OverLimit],
  decide: ctx => ({
    refuse: [${orderChecks}],
    write: { record: { id: ctx.input.reference, ${orderValues} } },
  }),
})

export const edit_order = Norn.action(orders, {
  id: "edit_order",
  access: "orders.permissions",
  pins: { record: Order },
  input: { ${orderInput} },
  refusal: [NoUnits, PromisedEarly, OtherCurrency, OverLimit],
  decide: ctx => ({
    refuse: [${orderChecks}],
    write: { record: { ${orderValues} } },
  }),
})
` }, order = readSourceRules([module]).find(item => item.id === "orders.Order")!
assert.ok(order.rows.length >= 3, "the source has rules to change")
const changed = (row: (typeof order.rows)[number], test = rowTest(row)): SourceRule => ({ object: order.id, key: row.key, label: row.label, ...(row.source ? { source: row.source } : {}), by: "sam", at: "2026-01-01T00:00:00.000Z", ...test })
for (const row of order.rows) assert.equal(applySourceRules([module], [changed(row)])[0]!.source, module.source, "an unchanged rule leaves the source as it is")
const limit = order.rows.find(row => row.key === "over_limit")!, cap = rowTest(limit).conditions[0]!
for (const value of ["0.01", "25000.00", "45000.00", "999999999.99"]) {
  const [edited] = applySourceRules([module], [changed(limit, { ...rowTest(limit), conditions: [{ ...cap, value }] })])
  const read = readSourceRules([edited!]).find(item => item.id === order.id)!
  assert.deepEqual(read.rows.map(row => [row.key, rowTest(row)]), order.rows.map(row => [row.key, row === limit ? { ...rowTest(row), conditions: [{ ...cap, value }] } : rowTest(row)]), "one edit changes one rule, everywhere it applies")
}
let seed = 7
const pick = <T>(items: readonly T[]) => items[(seed = (seed * 48271) % 2147483647) % items.length]!
const near = (key: string) => order.rows.flatMap(row => row.parts).filter(part => part.field === key && !part.other && /^-?\d+(\.\d+)?$/.test(part.value)).map(part => Number(part.value))
const samples = Array.from({ length: 200 }, () => Object.fromEntries(order.fields.filter(field => !field.formula).map(field => {
  if (field.kind === "bool") return [field.key, pick(["true", "false"])]
  if (field.kind === "date") return [field.key, "2026-0" + pick([1, 2, 3]) + "-1" + pick([0, 1, 2])]
  if (field.kind === "text") return [field.key, pick(["", " ", "EGP", "USD", "egp", "x"])]
  if (field.key === "unit_cost") return [field.key, pick(["0.00", "1.00", "399.99", "400.00", "400.01", "39999.99", "40000.00", "40000.01"])]
  const bound = pick([1, 100, ...near(field.key)]), step = field.scale ? 0.01 : 1
  return [field.key, Math.max(0, bound + pick([-step, 0, step, 5])).toFixed(field.scale)]
})))
let asked = 0, answered = 0
type Checked = (typeof order.rows)[number]
const first = order.rows[0]!, second = order.rows[1]!, foreign = order.rows.find(row => row.parts.some(part => part.field === "currency"))!
const both = (left: Checked, right: Checked, either: boolean): Checked => ({ ...left, either, parts: [...left.parts, ...right.parts].map((part, at) => ({ ...part, id: "part" + at })) })
const unwritten: Checked = { ...foreign, parts: [{ ...foreign.parts[0]!, operator: "empty", value: "" }] }
for (const rows of [order.rows, order.rows.filter(row => row.key !== "over_limit"), [both(second, limit, false), both(foreign, limit, false), both(first, second, true)], [both(unwritten, limit, true)]]) {
  const { probe, groups } = probeOf(order, rows), { read, same } = casesOf(rows.flatMap(row => row.parts), order.fields)
  const trials = samples.slice(0, rows.length > 2 ? 200 : 60).flatMap(values => groups.map(group => ({ action: group.id, values })))
  const shared = await onceEach(trials, ({ action, values }) => action + same(values), distinct => {
    asked += distinct.length
    return observeRules({ ...probe, fields: probe.fields.filter(field => read.includes(field.key)) }, distinct)
  })
  assert.deepEqual(shared, await observeRules(probe, trials), "records the rules cannot tell apart get the same answer from the engine")
  assert.equal(new Set(shared).size, rows.length + 1, "the answers cover accepted records and every rule")
  answered += trials.length
}
assert.ok(asked < answered, "fewer questions than records")
const home = mkdtempSync(join(tmpdir(), "norn-bench-"))
try {
  const { probe, groups } = probeOf(order, order.rows), trials = samples.slice(0, 40).flatMap(values => groups.map(group => ({ action: group.id, values })))
  const dir = openBench(home), cache = join(dir, "answers"), click = { dir, background: false }, plain = await observeRules(probe, trials)
  const stored = () => readdirSync(join(cache, "scenario_result")).sort()
  for (let old = 0; old < 250; old++) { mkdirSync(join(cache, "old"), { recursive: true, mode: 0o700 }); writeFileSync(join(cache, "old", String(old)), ""); utimesSync(join(cache, "old", String(old)), 1, 1) }
  const pair = await Promise.all([observeRules(probe, trials, click), observeRules(probe, trials, click)]), first = stored(), again = await observeRules(probe, trials, click)
  assert.deepEqual([...pair, again], [plain, plain, plain], "a kept answer is the answer of a new test")
  assert.deepEqual([first.length, stored()], [1, first], "the same test asked twice runs once and is found again")
  assert.deepEqual(readdirSync(dir), ["answers"], "the records are gone when the test is over")
  assert.ok(readdirSync(cache, { recursive: true, withFileTypes: true }).filter(entry => entry.isFile()).length <= 200, "old answers are removed")
  assert.deepEqual([dir, cache].map(path => statSync(path).mode & 0o777), [0o700, 0o700], "kept answers are private")
  const ended: string[] = [], later = () => ({ dir, background: true }), ask = (name: string, from: number, bench: typeof click) => observeRules(probe, trials.slice(from), bench).then(answer => { ended.push(name); return answer })
  const taken = later(), asks = [ask("background", 1, later()), ask("waiting", 2, later()), ask("taken over", 3, taken), ask("click", 4, click), ask("second click", 5, click)]
  await assert.rejects(ask("refused", 6, later()), /busy with other tests/)
  hurry(taken)
  const answers = await Promise.all(asks)
  assert.deepEqual(answers, [1, 2, 3, 4, 5].map(from => plain.slice(from)), "the order of tests changes no answer")
  assert.equal(ended.at(-1), "waiting", "a click goes before a test nobody waits for: " + ended.join(", "))
  assert.equal(testsWaiting(), false)
  const broken = { dir: join(home, "taken"), background: false }
  writeFileSync(broken.dir, "")
  await assert.rejects(observeRules(probe, trials, broken))
  rmSync(broken.dir)
  assert.deepEqual(await observeRules(probe, trials, broken), plain, "a test that could not start is tried again")
  assert.deepEqual(readdirSync(openBench(home)), [], "a new start keeps no answer")
} finally { rmSync(home, { recursive: true, force: true }) }
for (const test of [{ field: "customer.status", operator: "eq", value: "held" }, { field: "units", operator: "matches", value: "1" }, { field: "units", operator: "gt", value: "customer.limit", other: true }]) {
  const { same } = casesOf([{ field: "units", operator: "gt", value: "1" }, test], order.fields)
  assert.equal(new Set(samples.map(same)).size, samples.length, "a rule Studio cannot sort into cases is asked for every record")
}
console.log("Rule table checks passed: " + answered + " records answered with " + asked + " questions, past records, rules turned off, " + proved + " examples agree with the engine, " + agreed + " calculated or compared ones too, source rules, edits, order, overlaps and saved tests.")
