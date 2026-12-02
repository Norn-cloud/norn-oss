import { Schema } from "effect"

import type { Field } from "../../lib/catalog.ts"
import { LIMITS, Op, cellDisplay, opsFor, type Clause, type Predicate } from "./Records.ts"

export const DraftClause = Schema.Struct({
  property: Schema.String,
  op: Op,
  value: Schema.String,
  high: Schema.String,
  values: Schema.Array(Schema.String),
})
export type DraftClause = typeof DraftClause.Type

export const OP_LABEL: Readonly<Record<Op, string>> = {
  eq: "is",
  ne: "is not",
  in: "is one of",
  contains: "contains",
  prefix: "starts with",
  lt: "is less than",
  lte: "is at most",
  gt: "is more than",
  gte: "is at least",
  between: "is between",
  empty: "has no value",
  present: "has a value",
}

export const filterable = (fields: readonly Field[]): readonly Field[] => fields.filter((field) => opsFor(field).length > 0)

export const blankClause = (field: Field): DraftClause => ({ property: field.id, op: opsFor(field)[0] ?? "eq", value: field.scalar.kind === "boolean" ? "true" : "", high: "", values: [] })

export const toPredicate = (draft: readonly DraftClause[], fields: readonly Field[]): Predicate | null => {
  if (draft.length === 0) return null
  const all = draft.map((clause): Clause => {
    const kind = fields.find(({ id }) => id === clause.property)?.scalar.kind
    switch (clause.op) {
      case "empty":
      case "present":
        return { property: clause.property, op: clause.op }
      case "between":
        return { property: clause.property, op: "between", value: [clause.value.trim(), clause.high.trim()] }
      case "in":
        return {
          property: clause.property,
          op: "in",
          value: kind === "enum" ? clause.values : clause.value.split("\n").map((line) => line.trim()).filter((line) => line !== "").slice(0, LIMITS.inValues),
        }
      default:
        return { property: clause.property, op: clause.op, value: kind === "boolean" ? clause.value === "true" : clause.value.trim() }
    }
  })
  return { all }
}

const textOf = (value: unknown): string => (typeof value === "string" ? value : typeof value === "boolean" ? String(value) : "")

export const fromPredicate = (predicate: Predicate | null): readonly DraftClause[] =>
  (predicate?.all ?? []).map((clause) => {
    const value = clause.value
    const list = Array.isArray(value) ? value.map(textOf) : []
    return {
      property: clause.property,
      op: clause.op,
      value: Array.isArray(value) ? (clause.op === "between" ? (list[0] ?? "") : clause.op === "in" ? list.join("\n") : "") : textOf(value),
      high: clause.op === "between" ? (list[1] ?? "") : "",
      values: clause.op === "in" ? list : [],
    }
  })

export const sameDraft = (a: readonly DraftClause[], b: readonly DraftClause[]): boolean => JSON.stringify(a) === JSON.stringify(b)

export const settled = (draft: readonly DraftClause[], fields: readonly Field[]): readonly DraftClause[] => fromPredicate(toPredicate(draft, fields))

const nameOf = (field: Field | undefined, property: string): string => field?.label ?? property.replaceAll("_", " ")

export const valueText = (field: Field | undefined, value: unknown): string => {
  if (typeof value === "boolean") return value ? "Yes" : "No"
  if (field === undefined || typeof value !== "string") return textOf(value)
  return cellDisplay(field, { id: "", objectType: "", version: "", values: { [field.id]: value } })
}

export const clauseText = (clause: Clause, field: Field | undefined): string => {
  const name = nameOf(field, clause.property)
  const value = clause.value
  const list = Array.isArray(value) ? value : []
  switch (clause.op) {
    case "eq":
      return `${name} is ${valueText(field, value)}`
    case "ne":
      return `${name} is not ${valueText(field, value)}`
    case "in":
      return `${name} is ${list.map((item) => valueText(field, item)).join(" or ")}`
    case "contains":
      return `${name} contains ${textOf(value)}`
    case "prefix":
      return `${name} starts with ${textOf(value)}`
    case "lt":
      return `${name} below ${textOf(value)}`
    case "lte":
      return `${name} at most ${textOf(value)}`
    case "gt":
      return `${name} above ${textOf(value)}`
    case "gte":
      return `${name} at least ${textOf(value)}`
    case "between":
      return `${name} from ${list[0] ?? ""} to ${list[1] ?? ""}`
    case "empty":
      return `${name} is empty`
    case "present":
      return `${name} has a value`
  }
}

export const withoutClause = (filter: Predicate | null, index: number): Predicate | null => {
  const rest = (filter?.all ?? []).filter((_, at) => at !== index)
  return rest.length === 0 ? null : { all: rest }
}

export const chosen = (filter: Predicate | null, property: string): readonly (string | boolean)[] => {
  const clause = filter?.all.find((candidate) => candidate.property === property && (candidate.op === "eq" || candidate.op === "in"))
  const value = clause?.value
  if (typeof value === "string" || typeof value === "boolean") return [value]
  return value ?? []
}

export const without = (filter: Predicate | null, property: string): Predicate | null => {
  const rest = (filter?.all ?? []).filter((clause) => !(clause.property === property && (clause.op === "eq" || clause.op === "in")))
  return rest.length === 0 ? null : { all: rest }
}

export const toggled = (filter: Predicate | null, property: string, value: string | boolean): Predicate | null => {
  const current = chosen(filter, property)
  const next = current.includes(value) ? current.filter((held) => held !== value) : typeof value === "boolean" ? [value] : [...current, value]
  const others = without(filter, property)?.all ?? []
  const first = next[0]
  const own: readonly Clause[] = first === undefined ? [] : next.length === 1 ? [{ property, op: "eq", value: first }] : [{ property, op: "in", value: next.map(String) }]
  const all = [...others, ...own]
  return all.length === 0 ? null : { all }
}

export const narrowedProperties = (filter: Predicate | null): readonly string[] => [
  ...new Set((filter?.all ?? []).filter((clause) => clause.op === "eq" || clause.op === "in").map(({ property }) => property)),
]

export const countText = (count: number, lowerBound: boolean): string => `${lowerBound ? "≥ " : ""}${count.toLocaleString("en-US")}`

export const diagnosticsAt = <D extends { readonly pointer: string | null }>(diagnostics: readonly D[], prefix: string): readonly D[] =>
  diagnostics.filter(({ pointer }) => pointer !== null && (pointer === prefix || pointer.startsWith(`${prefix}/`)))
