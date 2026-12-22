import type { AppRule, Comparison } from "./blueprint.ts"
import { atScale, calculate, compareExact, exactText, exactValue, measureOf, numeric, parseFormula, type Formula, type Measure } from "./formula.ts"

export type CellOperator = Comparison["operator"] | "empty"
export type RulePart = { id: string; field: string; operator: CellOperator; value: string; need: boolean; other: boolean }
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
  const needs: Comparison[] = plain(rule) ? [rule, ...rule.conditions ?? []] : []
  return {
    key: rule.key, label: rule.label, on: rule.on, person: person(rule), either: needs.length > 1 && rule.combine !== "any", off: !!rule.off,
    parts: [
      ...needs.map((item, i) => ({ id: "need" + i, field: item.field, operator: opposite[item.operator], value: item.value, need: true, other: !!item.other })),
      ...(rule.when ?? []).map((item, i) => ({ id: "when" + i, field: item.field, operator: item.operator, value: item.value, need: false, other: !!item.other })),
    ],
  }
}

export function rowRule(row: RuleRow): AppRule {
  const { key, label, on } = row, own = { key, label, on, ...(row.off ? { off: true } : {}) }
  const written = (part: RulePart, turn: boolean): Comparison => {
    const operator = turn ? opposite[part.operator] : part.operator
    return { field: part.field, operator: operator as Comparison["operator"], value: operator === "present" ? "" : part.value, ...(part.other ? { other: true } : {}) }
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

export type RuleBench = { measure: (key: string) => Measure; read: (record: RuleRecord, key: string) => string | number | boolean | undefined }

export function ruleBench(fields: readonly Measure[]): RuleBench {
  const known = new Map(fields.map(field => [field.key, field])), trees = new Map<string, Formula>(), measures = new Map<string, Measure>()
  const tree = (key: string) => {
    const text = known.get(key)?.formula || key, found = trees.get(text) ?? parseFormula(text)
    trees.set(text, found)
    return found
  }
  const measure = (key: string) => {
    const found = known.get(key) ?? measures.get(key) ?? measureOf(tree(key), known)
    measures.set(key, found)
    return found
  }
  const read = (record: RuleRecord, key: string): string | number | boolean | undefined => {
    if (Object.hasOwn(record, key) || (known.has(key) && !known.get(key)!.formula)) return record[key]
    const value = calculate(tree(key), part => read(record, part))
    return value && exactText(value)
  }
  return { measure, read }
}

export function partMatches(part: Pick<RulePart, "field" | "operator" | "value" | "other">, bench: RuleBench, record: RuleRecord) {
  const { kind } = bench.measure(part.field), { operator } = part, value = bench.read(record, part.field)
  if (operator === "empty" || operator === "present") return kind === "text" && (typeof value === "string" && value.trim() !== "") === (operator === "present")
  const against = part.other ? bench.read(record, part.value) : part.value
  if (value === undefined || against === undefined) return false
  const left = numeric(kind) ? exactValue(value) : undefined, right = numeric(kind) ? exactValue(against) : undefined
  if (numeric(kind) && (!left || !right)) return false
  const order = left && right ? compareExact(left, right) : String(value) === String(against) ? 0 : String(value) < String(against) ? -1 : 1
  switch (operator) {
    case "eq": return order === 0
    case "ne": return order !== 0
    case "gt": return order > 0
    case "ge": return order >= 0
    case "lt": return order < 0
    case "le": return order <= 0
  }
}

export const rowApplies = (row: RuleRow, action: string) => row.on === "all" || row.on === action || row.on.split("+").includes(action)

export function rowRefuses(row: RuleRow, bench: RuleBench, record: RuleRecord, people: RulePeople) {
  const hit = (part: RulePart) => partMatches(part, bench, record)
  if (row.person) {
    const same = row.person === "both" ? people.creator || people.updater : people[row.person]
    return same && row.parts.every(hit)
  }
  const needs = row.parts.filter(part => part.need)
  const rest = row.parts.filter(part => !part.need)
  return row.parts.length > 0 && rest.every(hit) && (row.either ? needs.some(hit) : needs.every(hit))
}

export function decideRow(rows: readonly RuleRow[], bench: RuleBench, action: string, record: RuleRecord, people: RulePeople) {
  return rows.find(row => !row.off && rowApplies(row, action) && rowRefuses(row, bench, record, people))?.key ?? ""
}

export function typedRecord(fields: readonly Measure[], values: Record<string, string>): RuleRecord {
  return Object.fromEntries(fields.filter(field => !field.formula).map(field => {
    const value = values[field.key] ?? ""
    return [field.key, field.kind === "int" ? Number(value || "0") : field.kind === "money" || field.kind === "decimal" ? value || "0" : field.kind === "bool" ? value === "true" : value]
  }))
}

const numberLimit = 1_000_000_000n
const wide = 10n ** 18n
const limitsOf = (field: Measure) => {
  const low = exactValue(field.lo), high = exactValue(field.hi), most = field.formula ? wide : numberLimit * 10n ** BigInt(field.scale)
  return { low: (low && atScale(low, field.scale)) ?? -most, high: (high && atScale(high, field.scale)) ?? most }
}

export function boundaryValues(field: Measure, values: readonly string[]): (string | number | boolean)[] {
  if (field.kind === "bool") return [true, false]
  if (numeric(field.kind)) {
    const { low, high } = limitsOf(field)
    const near = values.flatMap(value => {
      const exact = exactValue(value)
      if (!exact) return []
      const at = atScale(exact, field.scale) ?? exact.units / 10n ** BigInt(exact.scale - field.scale)
      return [at - 1n, at, at + 1n]
    })
    const kept = [...new Set(near.length ? near : [10n ** BigInt(field.scale)])].filter(value => value >= low && value <= high).sort((a, b) => a < b ? -1 : 1)
    return kept.map(units => field.kind === "int" ? Number(units) : exactText({ units, scale: field.scale }))
  }
  const known = new Set(values.filter(value => value !== ""))
  if (field.kind === "date") {
    let day = Date.UTC(2026, 0, 15)
    while (known.has(new Date(day).toISOString().slice(0, 10))) day += 86_400_000
    const beside = [...known].flatMap(value => [-86_400_000, 86_400_000].map(step => new Date(Date.parse(value) + step).toISOString().slice(0, 10)))
    return [...new Set([new Date(day).toISOString().slice(0, 10), ...known, ...beside])]
  }
  let sample = "Sample"
  for (let next = 2; known.has(sample); next++) sample = "Sample " + next
  return [sample, ...known, ...(field.required ? [] : [""])]
}

type Span = { from: bigint; to: bigint; row: string }

function spans(row: RuleRow, field: Measure): Span[] {
  const { low, high } = limitsOf(field)
  const own = row.parts.filter(part => part.field === field.key)
  if (own.some(part => part.other)) return []
  const ranges = own.map(({ operator, value: text }): [bigint, bigint][] => {
    const exact = exactValue(text), value = exact && atScale(exact, field.scale)
    if (value === undefined) return []
    return operator === "eq" ? [[value, value]] : operator === "ne" ? [[low, value - 1n], [value + 1n, high]] : operator === "gt" ? [[value + 1n, high]]
      : operator === "ge" ? [[value, high]] : operator === "lt" ? [[low, value - 1n]] : [[low, value]]
  })
  const later = (a: bigint, b: bigint) => a > b ? a : b, sooner = (a: bigint, b: bigint) => a < b ? a : b
  const joined = row.either ? ranges.flat() : ranges.reduce<[bigint, bigint][]>((left, right) =>
    left.flatMap(([from, to]) => right.map(([start, end]): [bigint, bigint] => [later(from, start), sooner(to, end)])), [[low, high]])
  return joined.filter(([from, to]) => from <= to).map(([from, to]) => ({ from, to, row: row.key }))
}

const usedMeasures = (rows: readonly RuleRow[]) => [...new Set(rows.flatMap(row => row.parts.flatMap(part => part.other ? [part.field, part.value] : [part.field])))]

export function ruleGaps(rows: readonly RuleRow[], fields: readonly Measure[], actions: readonly string[]): RuleGap[] {
  const gaps: RuleGap[] = [], bench = ruleBench(fields)
  for (const field of usedMeasures(rows).map(bench.measure)) if (numeric(field.kind)) for (const action of actions) {
    const covered = rows.filter(row => rowApplies(row, action) && row.parts.some(part => part.field === field.key)).flatMap(row => spans(row, field)).sort((left, right) => left.from < right.from ? -1 : left.from > right.from ? 1 : 0)
    const text = (units: bigint) => exactText({ units, scale: field.scale })
    let last = covered[0]
    for (const next of covered.slice(1)) {
      if (next.from > last!.to + 1n && next.row !== last!.row) gaps.push({ action, field: field.key, from: text(last!.to + 1n), to: text(next.from - 1n), above: last!.row, below: next.row })
      if (next.to > last!.to) last = next
    }
  }
  return gaps.filter((gap, at) => gaps.findIndex(other => other.field === gap.field && other.from === gap.from && other.to === gap.to && other.above === gap.above && other.below === gap.below) === at)
}

type Axis = { key: string; values: (string | number | boolean)[] }
type Seen = (action: string, record: RuleRecord, people: RulePeople, hits: RuleRow[], active: RuleRow[]) => void

function explore(rows: readonly RuleRow[], actions: readonly string[], axes: readonly Axis[], bench: RuleBench, seen: Seen) {
  const people: RulePeople[] = rows.some(row => row.person)
    ? [{ creator: false, updater: false }, { creator: true, updater: false }, { creator: false, updater: true }, { creator: true, updater: true }]
    : [{ creator: false, updater: false }]
  const total = axes.reduce((count, axis) => count * axis.values.length, 1)
  if (total * people.length * actions.length > caseLimit) return false
  for (const action of actions) {
    const active = rows.filter(row => rowApplies(row, action))
    for (const who of action === "create" ? people.slice(0, 1) : people) for (let index = 0; index < total; index++) {
      const record: RuleRecord = {}
      let at = index
      for (const axis of axes) {
        record[axis.key] = axis.values[at % axis.values.length]!
        at = Math.floor(at / axis.values.length)
      }
      seen(action, record, who, active.filter(row => rowRefuses(row, bench, record, who)), active)
    }
  }
  return true
}

function measureAxes(rows: readonly RuleRow[], bench: RuleBench): Axis[] {
  const parts = rows.flatMap(row => row.parts)
  return usedMeasures(rows).map(key => ({ key, values: boundaryValues(bench.measure(key), parts.flatMap(part => part.operator === "present" || part.operator === "empty" ? []
    : part.other ? (part.field === key || part.value === key ? [String(sampleOf(bench.measure(key)))] : []) : part.field === key ? [part.value] : [])) }))
}

const sampleOf = (field: Measure) => numeric(field.kind) ? "100" : field.kind === "date" ? "2026-01-15" : field.kind === "bool" ? "true" : "Sample"

function fieldAxes(rows: readonly RuleRow[], bench: RuleBench): Axis[] {
  const points = new Map<string, string[]>()
  const reach = (tree: Formula, target: string | undefined) => {
    if (typeof tree === "string") {
      const { formula } = bench.measure(tree)
      if (formula) return reach(parseFormula(formula), target)
      points.set(tree, [...points.get(tree) ?? [], ...(target === undefined ? [] : [target])])
      return
    }
    const still = tree.op === "mul" ? "1" : "0"
    reach(tree.left, target === undefined ? undefined : tree.op === "sub" ? target : still)
    reach(tree.right, target === undefined ? undefined : tree.op === "sub" ? still : target)
  }
  for (const part of rows.flatMap(row => row.parts)) {
    const wordless = part.operator === "present" || part.operator === "empty"
    reach(parseFormula(part.field), wordless ? undefined : part.other ? sampleOf(bench.measure(part.field)) : part.value)
    if (part.other) reach(parseFormula(part.value), sampleOf(bench.measure(part.value)))
  }
  return [...points].map(([key, values]) => ({ key, values: boundaryValues(bench.measure(key), values) }))
}

export function reviewRows(table: readonly RuleRow[], fields: readonly Measure[], actions: readonly string[]): RuleReport {
  const rows = table.filter(row => !row.off), bench = ruleBench(fields), gaps = ruleGaps(rows, fields, actions)
  const matched = new Set<string>(), decided = new Set<string>(), reached = new Set<string>()
  const before = new Map(rows.map(row => [row.key, new Set<string>()])), overlapped = new Map(rows.map(row => [row.key, new Set<string>()]))
  const refused: RuleReport["refused"] = {}, passes: RuleReport["passed"] = {}
  const every = explore(rows, actions, measureAxes(rows, bench), bench, (action, _, __, hits) => {
    if (!hits.length) reached.add(action)
    hits.forEach((row, place) => {
      matched.add(row.key)
      if (place) before.get(row.key)!.add(hits[0]!.key)
      else decided.add(row.key)
    })
  })
  const some = explore(rows, actions, fieldAxes(rows, bench), bench, (action, record, people, hits, active) => {
    if (!hits.length) for (const row of active) passes[row.key] ??= { action, record, people }
    hits.forEach((row, place) => {
      if (place) overlapped.get(row.key)!.add(hits[0]!.key)
      else refused[row.key] ??= { action, record, people }
    })
  })
  if (!every || !some) return { complete: false, gaps, findings: [], blocked: [], refused: {}, passed: {} }
  const loose = new Set(rows.filter(row => row.parts.some(part => part.other)).map(row => row.key))
  const findings = rows.flatMap((row): RuleFinding[] => {
    const by = [...before.get(row.key)!], shared = [...overlapped.get(row.key)!]
    if (!loose.has(row.key) && !matched.has(row.key)) return [{ key: row.key, kind: "never", by: [] }]
    if (!loose.has(row.key) && !by.some(key => loose.has(key)) && !decided.has(row.key)) return [{ key: row.key, kind: "covered", by }]
    return shared.length ? [{ key: row.key, kind: "partial", by: shared }] : []
  })
  const blocked = actions.filter(action => !reached.has(action) && !rows.some(row => rowApplies(row, action) && loose.has(row.key)))
  return { complete: true, gaps, findings, blocked, refused, passed: passes }
}

export type RuleField = Measure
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
  const { fields } = sheet, bench = ruleBench(fields)
  const record = typedRecord(fields, Object.fromEntries(fields.map(field => [field.key, typed["try.value." + field.key] ?? ""])))
  const steps = sheet.paths.find(path => path.action === typed["try.action"])?.steps ?? ["create"]
  const creator = typed["try.who.create"] ?? ""
  let updater = creator
  for (const action of steps) {
    const actor = typed["try.who." + action] ?? ""
    const blank = action === "create" || action === "edit" ? fields.find(field => field.required && field.kind === "text" && !String(record[field.key]).trim()) : undefined
    if (blank) return { row: "", outcome: "refused", at: action, reason: "missing_field" }
    const row = decideRow(sheet.rows, bench, action, record, { creator: actor === creator, updater: actor === updater })
    if (row) return { row, outcome: "refused", at: action, reason: "rule" }
    updater = actor
  }
  return { row: "", outcome: "allowed", at: steps.at(-1)!, reason: "" }
}
