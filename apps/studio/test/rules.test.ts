import { test } from "bun:test"
import { deepStrictEqual, ok, strictEqual } from "node:assert/strict"
import type { AppField, AppRule, Comparison } from "../exact/blueprint.ts"
import { formatExpression, parseExpression, type Expression } from "../exact/expression.ts"
import { conditionMatches } from "../exact/record-model.ts"
import { ruleTree, ruleValue, ruleView, type RuleScope } from "../exact/rule-sentence.ts"
import { fieldMeasures } from "../exact/formula.ts"
import { decideRow, reviewRows, rowRefuses, rowRule, ruleBench, ruleRow, type RulePeople, type RuleRecord } from "../exact/rule-table.ts"
import { Arbitrary, between, checkProperty, constantFrom, Effect, literals } from "../../../tools/norn-ts/test/property.ts"

const law = <A>(name: string, inputs: Arbitrary.Arbitrary<A>, holds: (value: A) => void | Promise<void>, runs = 200) =>
  test(name, () => Effect.runPromise(checkProperty(name, inputs, value => Effect.promise(async () => holds(value)), { runs })), 60_000)

const flag = literals([true, false])
const fields = [
  { key: "name", label: "Name", kind: "text", required: false }, { key: "amount", label: "Amount", kind: "int", required: true },
  { key: "urgent", label: "Urgent", kind: "bool", required: false },
] as AppField[]
const measures = fieldMeasures(fields), bench = ruleBench(measures)
const amountTest = Arbitrary.all({ field: constantFrom(["amount"]), operator: literals(["eq", "ne", "gt", "ge", "lt", "le"]), value: Arbitrary.map(between(0, 6), String) })
const nameTest = Arbitrary.all({ field: constantFrom(["name"]), operator: literals(["eq", "ne"]), value: constantFrom(["Site", "Shop"]) })
const filled = Arbitrary.all({ field: constantFrom(["name"]), operator: literals(["present"]), value: constantFrom([""]) })
const urgentTest = Arbitrary.all({ field: constantFrom(["urgent"]), operator: literals(["eq"]), value: constantFrom(["true", "false"]) })
const comparison: Arbitrary.Arbitrary<Comparison> = Arbitrary.map(Arbitrary.all({ pick: between(0, 5), amountTest, nameTest, filled, urgentTest }), made =>
  made.pick < 3 ? made.amountTest : made.pick === 3 ? made.nameTest : made.pick === 4 ? made.filled : made.urgentTest)
const several = Arbitrary.array(comparison, { minLength: 0, maxLength: 2 })
const rule = Arbitrary.map(Arbitrary.all({ on: literals(["all", "create", "edit", "approve"]), main: comparison, more: several, when: several, any: flag,
  person: literals(["", "", "creator", "updater", "both"]) }), (made): AppRule => made.person
  ? { key: "a", label: "Stop", on: made.on === "all" || made.on === "create" ? "approve" : made.on, kind: ("different_" + made.person) as AppRule["kind"], field: "", operator: "present", value: "", ...(made.when.length ? { when: made.when } : {}) }
  : { key: "a", label: "Stop", on: made.on, ...made.main, ...(made.more.length ? { conditions: made.more, combine: made.any ? "any" : "all" } : {}), ...(made.when.length ? { when: made.when } : {}) })
const record: Arbitrary.Arbitrary<RuleRecord> = Arbitrary.all({ name: constantFrom(["", "Site", "Shop", "Yard"]), amount: between(-2, 8), urgent: flag })
const people: Arbitrary.Arbitrary<RulePeople> = Arbitrary.all({ creator: flag, updater: flag })

function refuses(item: AppRule, values: RuleRecord, who: RulePeople) {
  const matches = (part: Comparison) => conditionMatches(values[part.field], fields.find(field => field.key === part.field)!, part)
  if (!(item.when ?? []).every(matches)) return false
  if (item.kind && item.kind !== "condition") return (item.kind !== "different_updater" && who.creator) || (item.kind !== "different_creator" && who.updater)
  const needs = [item, ...item.conditions ?? []].map(matches)
  return !(item.combine === "any" ? needs.some(Boolean) : needs.every(Boolean))
}

law("a table row stops exactly the records its rule stops, before and after it is saved", Arbitrary.all({ rule, record, people }), ({ rule, record, people }) => {
  const row = ruleRow(rule), stopped = refuses(rule, record, people)
  strictEqual(rowRefuses(row, bench, record, people), stopped)
  let saved: AppRule
  try { saved = rowRule(row) } catch { return }
  strictEqual(refuses(saved, record, people), stopped)
  strictEqual(rowRefuses(ruleRow(saved), bench, record, people), stopped)
}, 1000)

const tables = Arbitrary.all({ rules: Arbitrary.map(Arbitrary.array(rule, { minLength: 1, maxLength: 4 }), found => found.map((item, at) => ({ ...item, key: "r" + at }))),
  records: Arbitrary.array(record, { minLength: 12, maxLength: 12 }), people })

law("a rule named as never deciding, and a step named as blocked, are so for every record", tables, ({ rules, records, people }) => {
  const rows = rules.map(ruleRow), report = reviewRows(rows, measures, ["create", "edit", "approve"])
  ok(report.complete)
  for (const action of ["create", "edit", "approve"]) for (const record of records) {
    const who = action === "create" ? { creator: false, updater: false } : people
    const chosen = decideRow(rows, bench, action, record, who)
    const first = rules.find(item => (item.on === "all" || item.on === action) && refuses(item, record, who))
    strictEqual(chosen, first?.key ?? "")
    ok(!report.findings.some(found => found.key === chosen && found.kind !== "partial"))
    if (report.blocked.includes(action)) ok(chosen)
  }
  for (const [key, found] of Object.entries(report.refused)) strictEqual(decideRow(rows, bench, found.action, found.record, found.people), key)
  for (const found of Object.values(report.passed)) strictEqual(decideRow(rows, bench, found.action, found.record, found.people), "")
})

const text = { kind: "text", maxBytes: 64 }
const meta = {
  types: { actor: text, "actor.roles": { kind: "list", maxLen: 9, inner: text }, today: { kind: "date" }, "order.score": { kind: "int", lo: 0, hi: 99 },
    "order.amount": { kind: "decimal", scale: 2, lo: "0", hi: "9999" }, "order.requester": text, "order.status": { kind: "enum", values: ["open", "in_review"] },
    "order.due": { kind: "date" }, "order.paid": { kind: "bool" }, "order.note": { kind: "option", inner: text } },
  names: { actor: { label: "The person acting", group: "Person", system: true } }, roles: [{ id: "reviewer", label: "Reviewer" }], expected: { kind: "bool" },
} as unknown as RuleScope
const atom = Arbitrary.map(Arbitrary.all({ pick: between(0, 8), op: constantFrom(["<", "<=", ">", ">=", "==", "!="]), eq: constantFrom(["==", "!="]), whole: between(0, 99), cents: between(0, 999_999),
  state: constantFrom(["open", "in_review"]) }), made => [
  "order.score " + made.op + " " + made.whole, "order.amount " + made.op + " " + (made.cents / 100).toFixed(2), 'order.status ' + made.eq + ' "' + made.state + '"',
  "actor " + made.eq + " order.requester", "order.due " + made.op + " today", "order.paid", "!order.paid", "isSome(order.note)",
  'fold(actor.roles, false, (acc,item) => acc || item == "reviewer")'][made.pick]!)
const formula = Arbitrary.map(Arbitrary.all({ atoms: Arbitrary.array(atom, { minLength: 1, maxLength: 4 }), joins: Arbitrary.array(literals([" && ", " || "]), { minLength: 3, maxLength: 3 }) }),
  ({ atoms, joins }) => atoms.slice(1).reduce((left, right, at) => "(" + left + joins[at] + right + ")", atoms[0]!))
const bare = (tree: Expression): unknown => JSON.parse(JSON.stringify(tree, ["op", "args"]))

law("a rule reads as a sentence whose every word, in both languages, writes back the same rule", formula, formula => {
  const tree = bare(ruleTree(formula, meta, ""))
  for (const locale of ["en", "ar"]) {
    const shown = ruleView(locale, [{ key: "rule", value: formula }], [{ id: "rule", kind: JSON.stringify(meta) }], "").rules[0]!
    strictEqual(shown.error, "")
    strictEqual(shown.kind, "sentence")
    for (const line of shown.lines) for (const word of [...line.join, ...line.words]) {
      if (!word.label) continue
      const next = word.choices.find(choice => choice.id === word.value)?.next ?? ruleValue(word.template, word.literal, word.typed, "en").value
      deepStrictEqual(bare(ruleTree(next, meta, "")), tree)
      for (const choice of word.choices) ruleTree(choice.next, meta, "")
    }
  }
})

const scope = Object.fromEntries(Object.entries(meta.types).filter(([name]) => !name.includes(".")).map(([name, type]) => [name, { type, source: name }]))

law("a typed number means the same in either digit set, and a formula survives being written out", Arbitrary.all({ whole: between(0, 9999), quote: constantFrom(["", '"', "\\", "'", "\n"]) }), ({ whole, quote }) => {
  const arabic = String(whole).replace(/\d/g, digit => String.fromCharCode(0x660 + Number(digit)))
  deepStrictEqual(ruleValue("order.score < \u0001", "int", arabic, "ar"), ruleValue("order.score < \u0001", "int", String(whole), "en"))
  const tree = parseExpression("actor == " + JSON.stringify("a" + quote + whole), scope as never)
  deepStrictEqual(bare(parseExpression(formatExpression(tree), scope as never)), bare(tree))
})
