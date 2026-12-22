import type { AppDesign, ScenarioAction } from "../exact/blueprint.ts"
import { fieldMeasures } from "../exact/formula.ts"
import { actorOf } from "./studio-scenario.ts"
import { checkedPart, reviewRows, rowRule, ruleBench, rulePerson, ruleRow, usedMeasures, type RuleExample, type RulePerson, type RuleRow, type RuleSheet } from "../exact/rule-table.ts"
import { pathTo } from "./studio-examples.ts"
import { choice, entry, fieldValue, stableKey, option, type Active, type Form, type Values } from "./studio-form.ts"
import { casesFor, expectation, keepCase, participants, replayCases, sampleField, startingPeople, startingValues, type RecordCase } from "./studio-flow.ts"
import { emptyMessage, FormRefusal } from "./studio-form-errors.ts"
import { tryPastRecords, type ReadPast } from "./studio-past-records.ts"
import { observeCases } from "./studio-trace.ts"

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
  for (const key of ["row", "column", "part", "operator", "value", "other"]) f.field("edit." + key, key)
  f.field("edit.label", "Refusal message")
  const people = ctx.people.map(person => choice(person.id, person.name))
  const values = startingValues(ctx, ["create"]), who = startingPeople(ctx, undefined)
  f.select("try.action", "Action", actions.slice(1), rules.find(rule => rule.key === f.panel.item && rule.on !== "all")?.on ?? "create")
  for (const field of fields) sampleField(f, ctx.people, "try.value." + field.key, field, values[field.key]!)
  if (people.length) {
    f.select("try.who.create", "Create", people, who("create"))
    f.select("try.who.edit", "Edit", people, startingPeople(ctx, undefined)("edit", app.model.roles.find(role => role.edit)?.key))
    for (const step of steps) f.select("try.who." + step.key, step.label, people, who(step.key, step.role))
  }

  const rows = rules.map(ruleRow)
  const measures = fieldMeasures(fields), bench = ruleBench(measures), report = reviewRows(rows, measures, actions.slice(1).map(action => action.id))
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
    const role = example.action === "edit" ? app.model.roles.find(item => item.edit)?.key : steps.find(step => step.key === example.action)?.role
    const acting = same ?? who(example.action, role), other = ctx.people.find(person => person.id !== acting)?.id
    const answered = (key: string, value: string) => {
      if (value === rulePerson) return actorOf(acting)
      return value && fields.find(field => field.key === key)?.kind === "person" && !ctx.people.some(person => actorOf(person.id) === value) ? (other ? actorOf(other) : "") : value
    }
    return inputs({
      "try.action": example.action, ...Object.fromEntries(Object.entries(example.record).map(([key, value]) => ["try.value." + key, answered(key, String(value))])),
      ...(same ? { ["try.who." + before]: same } : {}), ["try.who." + example.action]: acting,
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
    rows, fields: measures, measures: [...new Set([...measures.map(field => field.key), ...usedMeasures(rows)])].map(bench.measure), actions, members: ctx.people.map(person => choice(actorOf(person.id), person.name)), source: false, origins: [], locked: [],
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
  const condition = (v: Values) => checkedPart(measures, { field: fieldValue(v, "edit.column"), operator: fieldValue(v, "edit.operator"), value: fieldValue(v, "edit.value"), other: v["edit.other"] === "true" })
  const personal = (v: Values): RulePerson | undefined => {
    const sign = fieldValue(v, "edit.operator")
    if (sign !== "acting" && sign !== "others") return undefined
    const field = fields.find(field => field.key === v["edit.column"] && field.kind === "person")
    if (!field) throw Error("Choose a person field for this check.")
    return `${sign === "acting" ? "not" : "only"}:${field.key}`
  }
  f.action("cell", "Save condition", v => change(v, row => {
    const person = personal(v)
    if (person) {
      if (row.person && row.person !== person) throw Error("This rule already checks a person. Add another rule for a second check.")
      return { ...row, person, parts: row.parts.filter(part => part.id !== v["edit.part"]) }
    }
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
    const person = personal(v)
    rules.push(rowRule({ key, label, on, person: person ?? "", either: false, off: false, parts: person ? [] : [{ id: "new", need: false, ...condition(v) }] }))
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
