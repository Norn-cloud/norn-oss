import type { AppDesign, ScenarioAction } from "../exact/blueprint.ts"
import { isRecordDate, isRecordInteger, supportsComparison } from "../exact/record-model.ts"
import { reviewRows, rowRule, ruleRow, type CellOperator, type RuleExample, type RulePerson, type RuleRow, type RuleSheet } from "../exact/rule-table.ts"
import { pathTo } from "./studio-examples.ts"
import { choice, entry, fieldValue, stableKey, option, yesNo, type Active, type Form, type Values } from "./studio-form.ts"
import { casesFor, expectation, keepCase, participants, replayCases, startingPeople, startingValues, type RecordCase } from "./studio-flow.ts"
import { emptyMessage, FormRefusal } from "./studio-form-errors.ts"
import { tryPastRecords, type ReadPast } from "./studio-past-records.ts"
import { observeCases } from "./studio-trace.ts"

const operators: CellOperator[] = ["eq", "ne", "gt", "ge", "lt", "le", "present", "empty"]

function checkedValue(app: AppDesign, key: string, operator: CellOperator, value: string) {
  const field = app.model.fields.find(item => item.key === key)
  if (!field) throw Error("Choose a field for this condition.")
  if (!supportsComparison(field.kind, operator === "empty" ? "present" : operator)) throw Error("This comparison does not fit " + field.label + ". Choose another one.")
  if (operator === "present" || operator === "empty") return ""
  if (field.kind === "int") {
    const number = value.replace(/[\s,\u066c\u060c\u200e\u200f]/g, "").replace(/[\u0660-\u0669]/g, digit => String(digit.charCodeAt(0) - 0x660)).replace(/^[\u2212\u2013]/, "-").replace(/^\+/, "").replace(/^(-?)0+(?=\d)/, "$1").replace(/^-0$/, "0")
    if (/^-?\d+$/.test(number) && !isRecordInteger(number)) throw Error("Use a number from -1,000,000,000 to 1,000,000,000 for " + field.label + ".")
    if (!isRecordInteger(number)) throw Error("Enter a whole number for " + field.label + ", such as 500.")
    return number
  }
  if (field.kind === "date" && !isRecordDate(value)) throw Error("Choose a date for " + field.label + ".")
  if (!value) throw Error("Enter a value for " + field.label + ".")
  return value
}

function freeKey(app: AppDesign, label: string) {
  const base = stableKey(label)
  const taken = app.model.rules.map(rule => rule.key)
  let key = base
  for (let next = 2; taken.includes(key); next++) key = base.slice(0, 21) + "_" + next
  return key
}

export function ruleTable(f: Form, ctx: Active, record: RecordCase, readPast: ReadPast) {
  const { app } = ctx, { fields, rules, steps } = app.model
  const actions = [choice("all", "Any action"), choice("create", "Create"), choice("edit", "Edit"), ...steps.map(option)]
  const item = rules.find(rule => rule.key === f.panel.item)?.key ?? ""
  f.list("Rules", "", "Rules", rules.map(rule => entry(rule.key, rule.label)))
  f.panel.item = item
  f.heading("Rules")
  for (const key of ["row", "column", "part", "operator", "value"]) f.field("edit." + key, key)
  f.field("edit.label", "Refusal message")
  const people = ctx.people.map(person => choice(person.id, person.name))
  const values = startingValues(app, ["create"]), who = startingPeople(ctx, undefined)
  f.select("try.action", "Action", actions.slice(1), rules.find(rule => rule.key === f.panel.item && rule.on !== "all")?.on ?? "create")
  for (const field of fields) {
    if (field.kind === "bool") f.select("try.value." + field.key, field.label, yesNo.map(({ id, label }) => choice(id === "yes" ? "true" : "false", label)), values[field.key])
    else f.field("try.value." + field.key, field.label, values[field.key])
  }
  if (people.length) {
    f.select("try.who.create", "Create", people, who("create"))
    f.select("try.who.edit", "Edit", people, startingPeople(ctx, undefined)("edit", app.model.roles.find(role => role.edit)?.key))
    for (const step of steps) f.select("try.who." + step.key, step.label, people, who(step.key, step.role))
  }

  const rows = rules.map(ruleRow)
  const report = reviewRows(rows, fields, steps)
  const members = participants(ctx)
  const inputs = (changes: Record<string, string>) => f.panel.fields.map(field => changes[field.key] ?? field.value)
  const both = (action: string) => {
    const creating = app.model.roles.filter(role => role.create).map(role => role.key)
    const acting = action === "edit" ? app.model.roles.filter(role => role.edit).map(role => role.key) : steps.filter(step => step.key === action).map(step => step.role)
    return members.find(person => person.roles.some(role => creating.includes(role)) && person.roles.some(role => acting.includes(role)))?.id
  }
  const sample = (example: RuleExample | undefined) => {
    if (!example) return []
    const same = example.people.creator || example.people.updater ? both(example.action) ?? who("create") : undefined
    const before = example.people.updater && !example.people.creator ? pathFor(app, example.action).at(-2) ?? "create" : "create"
    return inputs({
      "try.action": example.action, ...Object.fromEntries(Object.entries(example.record).map(([key, value]) => ["try.value." + key, String(value)])),
      ...(same ? { ["try.who." + before]: same, ["try.who." + example.action]: same } : {}),
    })
  }
  const caseInputs = (test: ScenarioAction[]) => {
    const given = Object.assign({}, ...test.map(step => step.values)) as Record<string, string>
    return inputs({
      "try.action": test.at(-1)!.action, ...Object.fromEntries(fields.map(field => ["try.value." + field.key, given[field.key] ?? ""])),
      ...Object.fromEntries(test.map(step => ["try.who." + step.action, step.user])),
    })
  }
  const sheet: RuleSheet = {
    rows, fields: fields.map(({ key, label, kind, required }) => ({ key, label, kind, required: !!required })), actions,
    paths: actions.slice(1).map(action => ({ action: action.id, steps: pathFor(app, action.id) })),
    complete: report.complete, findings: report.findings, gaps: report.gaps, blocked: report.blocked,
    samples: rows.map(row => ({ row: row.key, refused: sample(report.refused[row.key]), passed: sample(report.passed[row.key]) })),
    saved: (app.examples ?? []).map(test => ({ id: "case/" + test.key, values: caseInputs(test.steps) })),
  }
  f.panel.sheet = sheet
  f.panel.cases = (app.examples ?? []).map(test => entry("case/" + test.key, test.label, expectation(app, test)))

  const target = (v: Values) => {
    const at = rows.findIndex(row => row.key === v["edit.row"])
    if (at < 0) throw Error("This rule is no longer in the draft. Reload the table.")
    return at
  }
  const change = (v: Values, next: (row: RuleRow) => RuleRow) => {
    const at = target(v)
    rules[at] = rowRule(next(structuredClone(rows[at]!)))
    return { message: "" }
  }
  const condition = (v: Values) => {
    const operator = operators.find(item => item === v["edit.operator"])
    if (!operator) throw Error("Choose how to compare this field.")
    const field = fieldValue(v, "edit.column")
    return { field, operator, value: checkedValue(app, field, operator, fieldValue(v, "edit.value")) }
  }
  f.action("cell", "Save condition", v => change(v, row => {
    const part = condition(v), known = row.parts.findIndex(item => item.id === v["edit.part"])
    if (known < 0) row.parts.push({ id: "new", need: row.either, ...part })
    else row.parts[known] = { ...row.parts[known]!, ...part }
    return row
  }))
  f.action("clear", "Remove condition", v => change(v, row => ({ ...row, parts: row.parts.filter(part => part.id !== v["edit.part"]) })), "quiet")
  f.action("set", "Save", v => change(v, row => {
    const value = fieldValue(v, "edit.value")
    switch (v["edit.column"]) {
      case "on": return { ...row, on: value }
      case "person": return { ...row, person: value as RulePerson }
      case "live": return { ...row, off: value !== "true" }
      case "either": return { ...row, either: value === "yes", parts: row.parts.map(part => ({ ...part, need: value === "yes" || part.need })) }
      case "label":
        if (!value) throw Error(emptyMessage)
        return { ...row, label: value }
      default: throw Error("Reload the table before changing this cell.")
    }
  }))
  f.action("add", "Add rule", v => {
    const label = fieldValue(v, "edit.label")
    if (!label) throw new FormRefusal(emptyMessage, "edit.label")
    const on = fieldValue(v, "edit.row")
    if (!actions.some(action => action.id === on)) throw Error("Choose when this rule applies.")
    const key = freeKey(app, label)
    rules.push(rowRule({ key, label, on, person: "", either: false, off: false, parts: [{ id: "new", need: false, ...condition(v) }] }))
    return { item: key, message: "" }
  })
  f.action("move", "Move rule", v => {
    const at = target(v), before = fieldValue(v, "edit.value")
    const [rule] = rules.splice(at, 1)
    const to = before ? rules.findIndex(item => item.key === before) : rules.length
    if (to < 0) throw Error("This rule is no longer in the draft. Reload the table.")
    rules.splice(to, 0, rule!)
    return { message: "" }
  }, "quiet")
  f.action("remove", "Remove rule", v => {
    rules.splice(target(v), 1)
    return { item: "", message: "" }
  }, "danger")

  const attempt = (v: Values): ScenarioAction[] => {
    const action = fieldValue(v, "try.action")
    if (!people.length) throw Error("Add a person to this workspace before testing a rule.")
    const created = casesFor(ctx, v, steps.find(step => step.key === action))
    if (action !== "edit") return created
    const { reference: _, ...entered } = created[0]!.values
    return [...created, { action, user: fieldValue(v, "try.who.edit"), expect: "ok", values: { previous: "1", ...entered } }]
  }
  const observe = (v: Values) => {
    const cases = attempt(v)
    return { cases, seen: observeCases(app, [cases], members)[0]! }
  }
  f.action("try", "Test", v => {
    const { cases, seen } = observe(v)
    const stop = seen.findIndex(step => step.outcome === "refused")
    return { readOnly: true, message: "", outcome: stop < 0 ? "allowed" : "refused", stopped: stop < 0 ? "" : seen[stop]!.code.split(".").at(-1)!, observed: cases.at(stop)!.action }
  }, "quiet")
  f.action("keep", "Save as test", v => {
    const { cases, seen } = observe(v)
    keepCase(ctx, cases, seen, (actions.find(action => action.id === v["try.action"])?.label ?? "Test") + " · " + (ctx.people.find(person => person.id === cases.at(-1)!.user)?.name ?? ""))
    return { message: "" }
  }, "quiet")
  f.action("past", "Try on past records", async () => {
    const past = await tryPastRecords(app, ctx.people, await readPast(app.source), f.panel.stamp, (action, given, who) => inputs({
      "try.action": action, ...Object.fromEntries(Object.entries(given).map(([key, value]) => ["try.value." + key, value])),
      ...Object.fromEntries(Object.entries(who).filter(([, id]) => id).map(([key, id]) => ["try.who." + key, id])),
    }))
    return { readOnly: true, message: "", past }
  }, "quiet")
  if (app.examples?.length) f.action("cases", "Run saved tests", () => replayCases(ctx, app.examples!, record), "quiet")
}

function pathFor(app: AppDesign, action: string) {
  if (action === "create") return ["create"]
  if (action === "edit") return ["create", "edit"]
  const step = app.model.steps.find(item => item.key === action)!
  try { return ["create", ...pathTo(app, step).map(item => item.key)] }
  catch { return ["create", action] }
}
