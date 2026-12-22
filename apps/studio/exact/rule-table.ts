import type { AppRule, Comparison } from "./blueprint.ts"
import { isRecordDate, namesPerson } from "./record-model.ts"
import { isPerson, splitAmount } from "./record-fields.ts"
import { atScale, calculate, chosenCurrency, comparableMeasures, compareExact, exactText, exactValue, formulaText, measureOf, numeric, parseFormula, typedAmount, type Formula, type Measure } from "./formula.ts"

export type CellOperator = Comparison["operator"] | "empty"
export type RulePart = { id: string; field: string; operator: CellOperator; value: string; need: boolean; other: boolean }
export type RulePerson = "" | "creator" | "updater" | "both" | `not:${string}` | `only:${string}`
export type RuleRow = { key: string; label: string; on: string; person: RulePerson; either: boolean; off: boolean; parts: RulePart[] }
export type RulePeople = { creator: boolean; updater: boolean; actor?: string }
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
const person = (rule: AppRule): RulePerson => plain(rule) ? "" : namesPerson(rule) ? `${rule.kind === "only_person" ? "only" : "not"}:${rule.field}` : rule.kind!.slice("different_".length) as RulePerson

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
    const [mode, field = ""] = row.person.split(":")
    if (!field && (on === "all" || on === "create")) throw Error("Choose Edit or a workflow step first. A new record has no earlier person to compare with.")
    if (row.parts.some(part => part.operator === "empty")) throw Error("A person check cannot be combined with “is empty”. Put the empty field in its own rule.")
    if (row.either) throw Error("A person check cannot be combined with “any of these”. Split the conditions into separate rules first.")
    if (row.parts.length > whenLimit) throw Error("A person check can have up to six conditions.")
    return { ...own, kind: (field ? mode === "only" ? "only_person" : "different_person" : "different_" + row.person) as AppRule["kind"], field, operator: "present", value: "",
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

const wordy = (kind: string) => kind === "text" || kind === "money" || kind === "person" || kind === "link"

export function partMatches(part: Pick<RulePart, "field" | "operator" | "value" | "other"> & { need?: boolean }, bench: RuleBench, record: RuleRecord) {
  const { kind } = bench.measure(part.field), { operator } = part
  let value = bench.read(record, part.field)
  if (operator === "empty" || operator === "present") return wordy(kind) && (typeof value === "string" && value.trim() !== "") === (operator === "present")
  let against = part.other ? bench.read(record, part.value) : part.value
  if (value === undefined || against === undefined || (kind === "person" && (!value || !against))) return false
  if (kind === "money") {
    const left = splitAmount(value), right = splitAmount(against), named = (key: string) => bench.measure(key).currency.replace(/^@.*/, "")
    if (left && right) {
      const own = left.currency || named(part.field), other = right.currency || (part.other ? named(part.value) : own)
      if (own !== other) return !!part.need
      value = left.amount
      against = right.amount
    }
  }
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
    const [mode, field] = row.person.split(":"), named = !!field && !!people.actor && record[field] === people.actor
    const same = field ? named === (mode === "not") : row.person === "both" ? people.creator || people.updater : people[row.person as "creator" | "updater"]
    return same && row.parts.every(hit)
  }
  const needs = row.parts.filter(part => part.need)
  const rest = row.parts.filter(part => !part.need)
  return row.parts.length > 0 && rest.every(hit) && (row.either ? needs.some(hit) : needs.every(hit))
}

export function decideRow(rows: readonly RuleRow[], bench: RuleBench, action: string, record: RuleRecord, people: RulePeople) {
  return rows.find(row => !row.off && rowApplies(row, action) && rowRefuses(row, bench, record, people))?.key ?? ""
}

const ordered: readonly CellOperator[] = ["gt", "ge", "lt", "le"]
export const operatorsFor = ({ kind, required }: Pick<Measure, "kind" | "required">): CellOperator[] => kind === "text" || kind === "person" ? ["eq", "ne", "empty", "present"] : kind === "link" ? ["empty", "present"] : kind === "bool" ? ["eq", "ne"]
  : [...ordered, "eq", "ne", ...(kind === "money" && !required ? ["empty" as const, "present" as const] : [])]

export function checkedPart(fields: readonly Measure[], typed: { field: string; operator: string; value: string; other: boolean }): Omit<RulePart, "id" | "need"> {
  const known = new Map(fields.map(field => [field.key, field]))
  if (!typed.field) throw Error("Choose a field for this condition.")
  const settle = (text: string) => {
    const tree = parseFormula(known.get(text)?.formula || text), measure = measureOf(tree, known)
    return { measure, key: formulaText(tree) }
  }
  const { measure, key } = settle(typed.field), operator = operatorsFor(measure).find(item => item === typed.operator)
  if (!operator) throw Error("This comparison does not fit " + measure.label + ". Choose another one.")
  if (operator === "present" || operator === "empty") return { field: key, operator, value: "", other: false }
  if (typed.other) {
    if (!typed.value) throw Error("Choose what to compare " + measure.label + " with.")
    const against = settle(typed.value)
    comparableMeasures(measure, against.measure)
    return { field: key, operator, value: against.key, other: true }
  }
  if (numeric(measure.kind)) return { field: key, operator, value: typedAmount(measure, typed.value), other: false }
  if (measure.kind === "date" && !isRecordDate(typed.value)) throw Error("Choose a date for " + measure.label + ".")
  if (measure.kind === "bool" && typed.value !== "true" && typed.value !== "false") throw Error("Choose Yes or No for " + measure.label + ".")
  if (measure.kind === "person" && !isPerson(typed.value)) throw Error("Choose a person for " + measure.label + ".")
  if (!typed.value) throw Error("Enter a value for " + measure.label + ".")
  return { field: key, operator, value: typed.value, other: false }
}

function readTyped(field: Measure, value: string) {
  if (!value.trim()) return field.kind === "int" ? 0 : field.kind === "money" && (!field.required || field.currency === chosenCurrency) ? "" : "0"
  try {
    const exact = typedAmount(field, value)
    return field.kind === "int" ? Number(exact) : exact
  } catch { return "" }
}

export function typedRecord(fields: readonly Measure[], values: Record<string, string>): RuleRecord {
  return Object.fromEntries(fields.filter(field => !field.formula).map(field => {
    const value = values[field.key] ?? ""
    return [field.key, numeric(field.kind) ? readTyped(field, value) : field.kind === "bool" ? value === "true" : value]
  }))
}

const numberLimit = 1_000_000_000n
const wide = 10n ** 18n
const limitsOf = (field: Measure) => {
  const low = exactValue(field.lo), high = exactValue(field.hi), most = field.formula ? wide : numberLimit * 10n ** BigInt(field.scale)
  return { low: (low && atScale(low, field.scale)) ?? -most, high: (high && atScale(high, field.scale)) ?? most }
}

export const rulePerson = "user:reader"

export function boundaryValues(field: Measure, values: readonly string[]): (string | number | boolean)[] {
  if (field.kind === "bool") return [true, false]
  const blank = field.required ? [] : [""]
  if (field.currency === chosenCurrency) {
    const known = values.flatMap(value => splitAmount(value) ?? []), named = [...new Set(known.map(item => item.currency || "USD"))]
    const near = named.flatMap(currency => boundaryValues({ ...field, required: true, currency, scale: 2 }, known.filter(item => (item.currency || "USD") === currency).map(item => item.amount)).map(value => value + " " + currency))
    return [...near, named.includes("USD") ? "100 EUR" : "100 USD", ...blank]
  }
  if (field.kind === "person") return [...new Set([rulePerson, "user:someone", ...values.filter(isPerson), ...blank])]
  if (field.kind === "link") return ["LINK-1", ...blank]
  if (numeric(field.kind)) {
    const { low, high } = limitsOf(field)
    const near = values.flatMap(value => {
      const exact = exactValue(value)
      if (!exact) return []
      const at = atScale(exact, field.scale) ?? exact.units / 10n ** BigInt(exact.scale - field.scale)
      return [at - 1n, at, at + 1n]
    })
    const kept = [...new Set(near.length ? near : [10n ** BigInt(field.scale)])].filter(value => value >= low && value <= high).sort((a, b) => a < b ? -1 : 1)
    return [...kept.map(units => field.kind === "int" ? Number(units) : exactText({ units, scale: field.scale })), ...(field.kind === "money" ? blank : [])]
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

export const usedMeasures = (rows: readonly RuleRow[]) => [...new Set(rows.flatMap(row => row.parts.flatMap(part => part.other ? [part.field, part.value] : [part.field])))]

export function ruleGaps(rows: readonly RuleRow[], fields: readonly Measure[], actions: readonly string[]): RuleGap[] {
  const gaps: RuleGap[] = [], bench = ruleBench(fields)
  for (const field of usedMeasures(rows).map(bench.measure)) if (numeric(field.kind) && field.currency !== chosenCurrency) for (const action of actions) {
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

const productOf = (key: string, bench: RuleBench) => {
  const tree = parseFormula(bench.measure(key).formula || key)
  return typeof tree === "object" && tree.op === "mul" ? [formulaText(tree.left), formulaText(tree.right)] : []
}

function signsAgree(record: RuleRecord, products: readonly { key: string; factors: string[] }[], bench: RuleBench) {
  const sign = (key: string) => {
    const value = exactValue(bench.read(record, key))
    return value && (value.units > 0n ? 1 : value.units < 0n ? -1 : 0)
  }
  return products.every(({ key, factors }) => {
    const own = sign(key), parts = factors.map(sign)
    return own === undefined || parts.some(part => part === undefined) || own === parts.reduce<number>((all, part) => all * part!, 1)
  })
}

function explore(rows: readonly RuleRow[], actions: readonly string[], axes: readonly Axis[], bench: RuleBench, seen: Seen) {
  const products = axes.map(({ key }) => ({ key, factors: productOf(key, bench) })).filter(({ factors }) => factors.length)
  const people: RulePeople[] = rows.some(row => row.person && !row.person.includes(":"))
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
      const known = { ...who, actor: rulePerson }
      if (signsAgree(record, products, bench)) seen(action, record, known, active.filter(row => rowRefuses(row, bench, record, known)), active)
    }
  }
  return true
}

const namedFields = (rows: readonly RuleRow[]) => rows.flatMap(row => row.person.includes(":") ? [row.person.split(":")[1]!] : [])

function measureAxes(rows: readonly RuleRow[], bench: RuleBench): Axis[] {
  const parts = rows.flatMap(row => row.parts), used = [...new Set([...usedMeasures(rows), ...namedFields(rows)])]
  const signed = new Set(used.flatMap(key => { const factors = productOf(key, bench); return factors.length ? [key, ...factors] : [] }))
  return used.map(key => ({ key, values: boundaryValues(bench.measure(key), [...signed.has(key) ? ["0"] : [], ...parts.flatMap(part => part.operator === "present" || part.operator === "empty" ? []
    : part.other ? (part.field === key || part.value === key ? [String(sampleOf(bench.measure(key)))] : []) : part.field === key ? [part.value] : [])]) }))
}

const sampleOf = (field: Measure) => field.currency === chosenCurrency ? "100 EUR" : field.kind === "person" ? rulePerson : numeric(field.kind) ? "100" : field.kind === "date" ? "2026-01-15" : field.kind === "bool" ? "true" : "Sample"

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
  for (const field of namedFields(rows)) reach(field, undefined)
  return [...points].map(([key, values]) => ({ key, values: boundaryValues(bench.measure(key), values) }))
}

function related(rows: readonly RuleRow[], bench: RuleBench): RuleRow[][] {
  const groups: { rows: RuleRow[]; keys: Set<string> }[] = []
  for (const row of rows) {
    const keys = new Set([...fieldAxes([row], bench).map(axis => axis.key), ...(row.person && !row.person.includes(":") ? ["@person"] : [])])
    const joined = groups.filter(group => [...keys].some(key => group.keys.has(key)))
    for (const group of joined) groups.splice(groups.indexOf(group), 1)
    groups.push({ rows: [...joined.flatMap(group => group.rows), row], keys: new Set([...keys, ...joined.flatMap(group => [...group.keys])]) })
  }
  return groups.map(group => rows.filter(row => group.rows.includes(row)))
}

export function reviewRows(table: readonly RuleRow[], fields: readonly Measure[], actions: readonly string[]): RuleReport {
  const rows = table.filter(row => !row.off), bench = ruleBench(fields), gaps = ruleGaps(rows, fields, actions), groups = related(rows, bench)
  const matched = new Set<string>(), decided = new Set<string>(), loose = new Set(rows.filter(row => row.parts.some(part => part.other)).map(row => row.key))
  const before = new Map(rows.map(row => [row.key, new Set<string>()])), overlapped = new Map(rows.map(row => [row.key, new Set<string>()]))
  const own: RuleReport["refused"] = {}, blocked = new Set<string>(), easy = groups.map(() => new Map<string, RuleRecord>())
  for (const [index, group] of groups.entries()) {
    const reached = new Set<string>()
    const every = explore(group, actions, measureAxes(group, bench), bench, (action, _, __, hits) => {
      if (!hits.length) reached.add(action)
      hits.forEach((row, place) => {
        matched.add(row.key)
        if (place) before.get(row.key)!.add(hits[0]!.key)
        else decided.add(row.key)
      })
    })
    const some = explore(group, actions, fieldAxes(group, bench), bench, (action, record, people, hits) => {
      if (!hits.length && !people.creator && !people.updater && !easy[index]!.has(action)) easy[index]!.set(action, record)
      hits.forEach((row, place) => {
        if (place) overlapped.get(row.key)!.add(hits[0]!.key)
        else own[row.key] ??= { action, record, people }
      })
    })
    if (!every || !some) return { complete: false, gaps, findings: [], blocked: [], refused: {}, passed: {} }
    for (const action of actions) if (!reached.has(action) && !group.some(row => rowApplies(row, action) && loose.has(row.key))) blocked.add(action)
  }
  const joined = (action: string, but = -1): RuleRecord | undefined => {
    const parts = easy.map((found, index) => index === but ? {} : found.get(action))
    return parts.every(part => part) ? Object.assign({}, ...parts) : undefined
  }
  const refused: RuleReport["refused"] = {}, passed: RuleReport["passed"] = {}
  for (const row of rows) {
    const example = own[row.key], rest = example && joined(example.action, groups.findIndex(group => group.includes(row)))
    if (example && rest) refused[row.key] = { ...example, record: { ...rest, ...example.record } }
    const action = actions.find(id => rowApplies(row, id) && joined(id))
    if (action) passed[row.key] = { action, record: joined(action)!, people: { creator: false, updater: false } }
  }
  const findings = rows.flatMap((row): RuleFinding[] => {
    const order = (keys: Set<string>) => rows.filter(item => keys.has(item.key)).map(item => item.key)
    const by = order(before.get(row.key)!), shared = order(overlapped.get(row.key)!)
    if (!loose.has(row.key) && !matched.has(row.key)) return [{ key: row.key, kind: "never", by: [] }]
    if (!loose.has(row.key) && !by.some(key => loose.has(key)) && !decided.has(row.key)) return [{ key: row.key, kind: "covered", by }]
    return shared.length ? [{ key: row.key, kind: "partial", by: shared }] : []
  })
  return { complete: true, gaps, findings, blocked: [...blocked], refused, passed }
}

export type RuleField = Measure
export type RuleOrigin = { row: string; state: "source" | "changed" | "clash" | "added"; person: string; at: string; source: RulePart[]; before: RulePart[] }
export type RuleSheet = {
  rows: RuleRow[]
  fields: RuleField[]
  measures: RuleField[]
  members: { id: string; label: string }[]
  source: boolean
  origins: RuleOrigin[]
  locked: { key: string; label: string; actions: string[] }[]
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
    const blank = action === "create" || action === "edit" ? fields.find(field => field.required && wordy(field.kind) && !String(record[field.key]).trim()) : undefined
    if (blank) return { row: "", outcome: "refused", at: action, reason: "missing_field" }
    const row = decideRow(sheet.rows, bench, action, record, { creator: actor === creator, updater: actor === updater, actor: "user:" + actor })
    if (row) return { row, outcome: "refused", at: action, reason: "rule" }
    updater = actor
  }
  return { row: "", outcome: "allowed", at: steps.at(-1)!, reason: "" }
}
