import type { AppField, AppRule, AppStep, Comparison } from "./blueprint.ts"
import { conditionMatches } from "./record-model.ts"

export type CellOperator = Comparison["operator"] | "empty"
export type RulePart = { id: string; field: string; operator: CellOperator; value: string; need: boolean }
export type RulePerson = "" | "creator" | "updater" | "both"
export type RuleRow = { key: string; label: string; on: string; person: RulePerson; either: boolean; off: boolean; parts: RulePart[] }
export type RulePeople = { creator: boolean; updater: boolean }
export type RuleRecord = Record<string, string | number | boolean>
export type RuleFinding = { key: string; kind: "never" | "covered" | "partial"; by: string[] }
export type RuleExample = { action: string; record: RuleRecord; people: RulePeople }
export type RuleGap = { action: string; field: string; from: string; to: string; above: string; below: string }
export type RuleReport = { complete: boolean; gaps: RuleGap[]; findings: RuleFinding[]; blocked: string[]; refused: Record<string, RuleExample>; passed: Record<string, RuleExample> }

const opposite: Record<CellOperator, CellOperator> = { eq: "ne", ne: "eq", gt: "le", le: "gt", ge: "lt", lt: "ge", present: "empty", empty: "present" }
const needLimit = 8
const whenLimit = 6
const caseLimit = 20_000
const plain = (rule: AppRule) => !rule.kind || rule.kind === "condition"
const person = (rule: AppRule): RulePerson => plain(rule) ? "" : rule.kind!.slice("different_".length) as RulePerson

export function ruleRow(rule: AppRule): RuleRow {
  const needs = plain(rule) ? [rule, ...rule.conditions ?? []] : []
  return {
    key: rule.key, label: rule.label, on: rule.on, person: person(rule), either: needs.length > 1 && rule.combine !== "any", off: !!rule.off,
    parts: [
      ...needs.map((item, i) => ({ id: "need" + i, field: item.field, operator: opposite[item.operator], value: item.value, need: true })),
      ...(rule.when ?? []).map((item, i) => ({ id: "when" + i, field: item.field, operator: item.operator, value: item.value, need: false })),
    ],
  }
}

export function rowRule(row: RuleRow): AppRule {
  const { key, label, on } = row, own = { key, label, on, ...(row.off ? { off: true } : {}) }
  const written = (part: RulePart, turn: boolean): Comparison => {
    const operator = turn ? opposite[part.operator] : part.operator
    return { field: part.field, operator: operator as Comparison["operator"], value: operator === "present" ? "" : part.value }
  }
  if (row.person) {
    if (on === "all" || on === "create") throw Error("Choose Edit or a workflow step first. A new record has no earlier person to compare with.")
    if (row.parts.some(part => part.operator === "empty")) throw Error("A person check cannot be combined with “is empty”. Put the empty field in its own rule.")
    if (row.either) throw Error("A person check cannot be combined with “any of these”. Split the conditions into separate rules first.")
    if (row.parts.length > whenLimit) throw Error("A person check can have up to six conditions.")
    return { ...own, kind: ("different_" + row.person) as AppRule["kind"], field: "", operator: "present", value: "",
      ...(row.parts.length ? { when: row.parts.map(part => written(part, false)) } : {}) }
  }
  let needs = row.parts.filter(part => part.need || part.operator === "empty")
  let when = row.parts.filter(part => !needs.includes(part))
  const either = row.either && needs.length > 1
  if (either && needs.some(part => !part.need)) throw Error("“Is empty” cannot be added to a rule that checks “any of these”. Put it in its own rule.")
  if (!either) {
    needs = needs.filter(part => {
      if (part.operator !== "present") return true
      when = [...when, part]
      return false
    })
    const spare = when.filter(part => part.operator !== "present")
    while (spare.length && (!needs.length || when.length > whenLimit)) {
      const part = spare.shift()!
      when = when.filter(item => item !== part)
      needs = [...needs, part]
    }
  } else if (needs.some(part => part.operator === "present")) throw Error("“Has a value” cannot be one of “any of these”. Put it in its own rule.")
  if (!needs.length) throw Error(row.parts.length ? "“Has a value” cannot refuse a record on its own. Add a second condition." : "Add at least one condition so this rule has something to check.")
  if (needs.length > needLimit || when.length > whenLimit) throw Error("This rule has too many conditions. Split it into two rules.")
  const [main, ...rest] = needs.map(part => written(part, true))
  return { ...own, ...main!, ...(rest.length ? { conditions: rest, combine: either ? "all" : "any" } : {}), ...(when.length ? { when: when.map(part => written(part, false)) } : {}) }
}

export function partMatches(part: Pick<RulePart, "field" | "operator" | "value">, fields: readonly AppField[], record: RuleRecord) {
  const field = fields.find(item => item.key === part.field)
  if (!field) return false
  return part.operator === "empty" ? !conditionMatches(record[part.field], field, { ...part, operator: "present" })
    : conditionMatches(record[part.field], field, { ...part, operator: part.operator })
}

export const rowApplies = (row: RuleRow, action: string) => row.on === "all" || row.on === action

export function rowRefuses(row: RuleRow, fields: readonly AppField[], record: RuleRecord, people: RulePeople) {
  const hit = (part: RulePart) => partMatches(part, fields, record)
  if (row.person) {
    const same = row.person === "both" ? people.creator || people.updater : people[row.person]
    return same && row.parts.every(hit)
  }
  const needs = row.parts.filter(part => part.need)
  const rest = row.parts.filter(part => !part.need)
  return row.parts.length > 0 && rest.every(hit) && (row.either ? needs.some(hit) : needs.every(hit))
}

export function decideRow(rows: readonly RuleRow[], fields: readonly AppField[], action: string, record: RuleRecord, people: RulePeople) {
  return rows.find(row => !row.off && rowApplies(row, action) && rowRefuses(row, fields, record, people))?.key ?? ""
}

export function typedRecord(fields: readonly AppField[], values: Record<string, string>): RuleRecord {
  return Object.fromEntries(fields.map(field => {
    const value = values[field.key] ?? ""
    return [field.key, field.kind === "int" ? Number(value || "0") : field.kind === "bool" ? value === "true" : value]
  }))
}

export function boundaryValues(field: AppField, values: readonly string[]): (string | number | boolean)[] {
  if (field.kind === "bool") return [true, false]
  if (field.kind === "int") {
    const near = values.flatMap(value => [Number(value) - 1, Number(value), Number(value) + 1])
    return [...new Set(near.length ? near : [1])].filter(value => Math.abs(value) <= 1_000_000_000).sort((a, b) => a - b)
  }
  const known = new Set(values.filter(value => value !== ""))
  if (field.kind === "date") {
    let day = Date.UTC(2026, 0, 15)
    while (known.has(new Date(day).toISOString().slice(0, 10))) day += 86_400_000
    return [new Date(day).toISOString().slice(0, 10), ...known]
  }
  let sample = "Sample"
  for (let next = 2; known.has(sample); next++) sample = "Sample " + next
  return [sample, ...known, ...(field.required ? [] : [""])]
}

const numberLimit = 1_000_000_000
type Span = { from: number; to: number; row: string }

function spans(row: RuleRow, field: string): Span[] {
  const own = row.parts.filter(part => part.field === field)
  const ranges = own.map(({ operator, value: text }): [number, number][] => {
    const value = Number(text)
    return operator === "eq" ? [[value, value]] : operator === "ne" ? [[-numberLimit, value - 1], [value + 1, numberLimit]] : operator === "gt" ? [[value + 1, numberLimit]]
      : operator === "ge" ? [[value, numberLimit]] : operator === "lt" ? [[-numberLimit, value - 1]] : [[-numberLimit, value]]
  })
  const joined = row.either ? ranges.flat() : ranges.reduce<[number, number][]>((left, right) =>
    left.flatMap(([from, to]) => right.map(([start, end]): [number, number] => [Math.max(from, start), Math.min(to, end)])), [[-numberLimit, numberLimit]])
  return joined.filter(([from, to]) => from <= to).map(([from, to]) => ({ from, to, row: row.key }))
}

export function ruleGaps(rows: readonly RuleRow[], fields: readonly AppField[], actions: readonly string[]): RuleGap[] {
  const gaps: RuleGap[] = []
  for (const field of fields) if (field.kind === "int") for (const action of actions) {
    const covered = rows.filter(row => rowApplies(row, action) && row.parts.some(part => part.field === field.key)).flatMap(row => spans(row, field.key)).sort((left, right) => left.from - right.from)
    let last = covered[0]
    for (const next of covered.slice(1)) {
      if (next.from > last!.to + 1 && next.row !== last!.row) gaps.push({ action, field: field.key, from: String(last!.to + 1), to: String(next.from - 1), above: last!.row, below: next.row })
      if (next.to > last!.to) last = next
    }
  }
  return gaps.filter((gap, at) => gaps.findIndex(other => other.field === gap.field && other.from === gap.from && other.to === gap.to && other.above === gap.above && other.below === gap.below) === at)
}

export function reviewRows(table: readonly RuleRow[], fields: readonly AppField[], steps: readonly Pick<AppStep, "key">[]): RuleReport {
  const rows = table.filter(row => !row.off)
  const actions = ["create", "edit", ...steps.map(step => step.key)]
  const axes = fields.flatMap(field => {
    const used = rows.flatMap(row => row.parts).filter(part => part.field === field.key)
    return used.length ? [{ key: field.key, values: boundaryValues(field, used.filter(part => part.operator !== "present" && part.operator !== "empty").map(part => part.value)) }] : []
  })
  const people: RulePeople[] = rows.some(row => row.person)
    ? [{ creator: false, updater: false }, { creator: true, updater: false }, { creator: false, updater: true }, { creator: true, updater: true }]
    : [{ creator: false, updater: false }]
  const total = axes.reduce((count, axis) => count * axis.values.length, people.length)
  if (total * actions.length > caseLimit) return { complete: false, gaps: ruleGaps(rows, fields, actions), findings: [], blocked: [], refused: {}, passed: {} }
  const matched = new Map(rows.map(row => [row.key, 0])), decided = new Map(rows.map(row => [row.key, 0]))
  const before = new Map(rows.map(row => [row.key, new Set<string>()]))
  const blocked: string[] = []
  const refused: RuleReport["refused"] = {}, passes: RuleReport["passed"] = {}
  for (const action of actions) {
    let passed = false
    const active = rows.filter(row => rowApplies(row, action))
    for (const who of action === "create" ? people.slice(0, 1) : people) for (let index = 0; index < total / people.length; index++) {
      const record: RuleRecord = {}
      let at = index
      for (const axis of axes) {
        record[axis.key] = axis.values[at % axis.values.length]!
        at = Math.floor(at / axis.values.length)
      }
      const hits = active.filter(row => rowRefuses(row, fields, record, who))
      hits.forEach((row, place) => {
        matched.set(row.key, matched.get(row.key)! + 1)
        if (place) before.get(row.key)!.add(hits[0]!.key)
        else {
          decided.set(row.key, decided.get(row.key)! + 1)
          refused[row.key] ??= { action, record, people: who }
        }
      })
      if (!hits.length) {
        passed = true
        for (const row of active) passes[row.key] ??= { action, record, people: who }
      }
    }
    if (!passed) blocked.push(action)
  }
  const findings = rows.flatMap((row): RuleFinding[] => {
    const by = [...before.get(row.key)!]
    if (!matched.get(row.key)) return [{ key: row.key, kind: "never", by: [] }]
    if (!decided.get(row.key)) return [{ key: row.key, kind: "covered", by }]
    return by.length ? [{ key: row.key, kind: "partial", by }] : []
  })
  return { complete: true, gaps: ruleGaps(rows, fields, actions), findings, blocked, refused, passed: passes }
}

export type RuleField = { key: string; label: string; kind: string; required: boolean }
export type RuleSheet = {
  rows: RuleRow[]
  fields: RuleField[]
  actions: { id: string; label: string }[]
  paths: { action: string; steps: string[] }[]
  complete: boolean
  findings: RuleFinding[]
  gaps: RuleGap[]
  blocked: string[]
  samples: { row: string; refused: string[]; passed: string[] }[]
  saved: { id: string; values: string[] }[]
}
export type RuleInput = { key: string; value: string }
export type PastFact = { field: string; value: string }
export type PastRecord = { id: string; title: string; row: string; action: string; person: string; first: boolean; change: "" | "added" | "freed"; facts: PastFact[]; values: string[] }
export type PastRule = { key: string; refused: number; checked: number; waiting: number; elsewhere: number }
export type PastReport = {
  stamp: string; app: string; place: "" | "test" | "published"; person: string
  compared: boolean; added: number; freed: number; checked: number; missing: number; broken: number; silent: number; skipped: number; refused: number
  rows: PastRule[]; records: PastRecord[]
}
export const emptyPast = (): PastReport => ({ stamp: "", app: "", place: "", person: "", compared: false, added: 0, freed: 0, checked: 0, missing: 0, broken: 0, silent: 0, skipped: 0, refused: 0, rows: [], records: [] })
export type RuleProof = { outcome: string; stopped: string; at: string; past: PastReport; looking: boolean }
export type RuleTrial = { row: string; outcome: "allowed" | "refused"; at: string; reason: string }

export function trialRow(sheet: RuleSheet, inputs: readonly RuleInput[]): RuleTrial {
  const typed = Object.fromEntries(inputs.map(item => [item.key, item.value]))
  const fields = sheet.fields as AppField[]
  const record = typedRecord(fields, Object.fromEntries(fields.map(field => [field.key, typed["try.value." + field.key] ?? ""])))
  const steps = sheet.paths.find(path => path.action === typed["try.action"])?.steps ?? ["create"]
  const creator = typed["try.who.create"] ?? ""
  let updater = creator
  for (const action of steps) {
    const actor = typed["try.who." + action] ?? ""
    const blank = action === "create" || action === "edit" ? fields.find(field => field.required && field.kind === "text" && !String(record[field.key]).trim()) : undefined
    if (blank) return { row: "", outcome: "refused", at: action, reason: "missing_field" }
    const row = decideRow(sheet.rows, fields, action, record, { creator: actor === creator, updater: actor === updater })
    if (row) return { row, outcome: "refused", at: action, reason: "rule" }
    updater = actor
  }
  return { row: "", outcome: "allowed", at: steps.at(-1)!, reason: "" }
}
