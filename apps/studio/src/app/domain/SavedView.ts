import { Schema } from "effect"

import { payloadField } from "./Definition.ts"

export const ClauseOp = Schema.Literals(["eq", "ne", "in", "contains", "prefix", "lt", "lte", "gt", "gte", "between", "empty", "present"])
export type ClauseOp = typeof ClauseOp.Type

export const Clause = Schema.Struct({ property: Schema.String, op: ClauseOp, value: Schema.optionalKey(Schema.Unknown) })
export type Clause = typeof Clause.Type

export const Predicate = Schema.Struct({ all: Schema.Array(Clause) })
export type Predicate = typeof Predicate.Type

export const SavedView = Schema.Struct({
  title: Schema.String,
  description: Schema.optionalKey(Schema.String),
  space: Schema.optionalKey(Schema.String),
  objectType: Schema.String,
  filter: Schema.optionalKey(Predicate),
  sort: Schema.optionalKey(Schema.String),
  columns: Schema.optionalKey(Schema.Array(Schema.String)),
})
export type SavedView = typeof SavedView.Type

export const StoredView = Schema.Struct({ id: Schema.String, version: Schema.Number, updatedAtMs: Schema.optionalKey(Schema.Number), view: SavedView })
export type StoredView = typeof StoredView.Type

export const DEFAULT_SPACES = ["Operations", "Data", "Analysis"] as const

export const OP_WORDS: Readonly<Record<ClauseOp, string>> = {
  eq: "is",
  ne: "is not",
  in: "is one of",
  contains: "contains",
  prefix: "starts with",
  lt: "is below",
  lte: "is at most",
  gt: "is above",
  gte: "is at least",
  between: "is between",
  empty: "is empty",
  present: "has a value",
}

export const VALUELESS: ReadonlySet<ClauseOp> = new Set(["empty", "present"])

export const OPS_BY_KIND: Readonly<Record<string, readonly ClauseOp[]>> = {
  text: ["eq", "ne", "contains", "prefix", "empty", "present"],
  integer: ["eq", "ne", "lt", "lte", "gt", "gte", "empty", "present"],
  decimal: ["eq", "ne", "lt", "lte", "gt", "gte", "empty", "present"],
  date: ["eq", "ne", "lt", "lte", "gt", "gte", "empty", "present"],
  timestamp: ["eq", "ne", "lt", "lte", "gt", "gte", "empty", "present"],
  duration: ["eq", "ne", "lt", "lte", "gt", "gte", "empty", "present"],
  boolean: ["eq", "empty", "present"],
  enum: ["eq", "ne", "empty", "present"],
}

export const opsFor = (kind: string): readonly ClauseOp[] => OPS_BY_KIND[kind] ?? ["eq", "ne", "empty", "present"]

export const LIMITS = { sortKeys: 3, clauses: 8 } as const

export const SortKey = Schema.Struct({ property: Schema.String, direction: Schema.Literals(["asc", "desc"]) })
export type SortKey = typeof SortKey.Type

export const sortText = (sort: readonly SortKey[]): string | undefined => (sort.length === 0 ? undefined : sort.map(({ property, direction }) => `${property}:${direction}`).join(","))

export const sortKeys = (text: string | undefined): readonly SortKey[] =>
  (text ?? "")
    .split(",")
    .filter((part) => part !== "")
    .flatMap((part) => {
      const [property = "", direction] = part.split(":")
      return property !== "" && (direction === "asc" || direction === "desc") ? [{ property, direction }] : []
    })

export const sortWords = (text: string | undefined, label: (property: string) => string): string =>
  sortKeys(text).map(({ property, direction }) => `${label(property)} ${direction === "asc" ? "ascending" : "descending"}`).join(", ")

export const clauseValueText = (clause: Clause): string =>
  clause.value === undefined || VALUELESS.has(clause.op) ? "" : typeof clause.value === "string" ? clause.value : typeof clause.value === "boolean" ? (clause.value ? "yes" : "no") : JSON.stringify(clause.value)

export const clauseWords = (clause: Clause, label: (property: string) => string): string => `${label(clause.property)} ${OP_WORDS[clause.op]}${VALUELESS.has(clause.op) ? "" : ` ${clauseValueText(clause)}`}`

export const clauseOf = (property: string, op: ClauseOp, text: string, kind: string): Clause =>
  VALUELESS.has(op) ? { property, op } : kind === "boolean" ? { property, op, value: text === "true" } : { property, op, value: text }

const MAX_TITLE_CHARS = 120
const COPY_SUFFIX = " (copy)"

export const viewPrefix = (objectType: string): string => `studio.view.${objectType.toLowerCase().replaceAll(/[^a-z0-9]+/g, "_")}.`

export const newViewId = (objectType: string, title: string, random: string): string =>
  `${viewPrefix(objectType)}${title.toLowerCase().replaceAll(/[^a-z0-9]+/g, "_").replaceAll(/^_+|_+$/g, "").slice(0, 40) || "view"}_${random}`

export const duplicateView = (view: SavedView): SavedView => ({ ...view, title: `${[...view.title.trim()].slice(0, MAX_TITLE_CHARS - COPY_SUFFIX.length).join("").trimEnd()}${COPY_SUFFIX}` })

export const viewField = (pointer: string | null): string | null => {
  const head = payloadField(pointer)[0]
  return head === "title" || head === "description" || head === "space" || head === "objectType" || head === "filter" || head === "sort" || head === "columns" ? head : null
}

export const cleanView = (view: SavedView): SavedView => {
  const description = view.description?.trim() ?? ""
  const space = view.space?.trim() ?? ""
  const sort = view.sort?.trim() ?? ""
  return {
    title: view.title.trim(),
    ...(description === "" ? {} : { description }),
    ...(space === "" ? {} : { space }),
    objectType: view.objectType,
    ...(view.filter === undefined || view.filter.all.length === 0 ? {} : { filter: view.filter }),
    ...(sort === "" ? {} : { sort }),
    ...(view.columns === undefined || view.columns.length === 0 ? {} : { columns: view.columns }),
  }
}

export const viewTitle = (view: Pick<SavedView, "title">): string => view.title || "Untitled view"

export const RecordRow = Schema.Struct({
  id: Schema.String,
  values: Schema.optionalKey(Schema.NullOr(Schema.Record(Schema.String, Schema.Unknown))),
  withheld: Schema.optionalKey(Schema.Boolean),
})
export type RecordRow = typeof RecordRow.Type

export const RecordsPage = Schema.Struct({
  records: Schema.Array(RecordRow),
  total: Schema.optionalKey(Schema.NullOr(Schema.Struct({ count: Schema.NumberFromString, approximate: Schema.Boolean }))),
})
export type RecordsPage = typeof RecordsPage.Type

export const cellText = (value: unknown): string => (value === null || value === undefined ? "—" : typeof value === "string" ? value : typeof value === "boolean" ? (value ? "Yes" : "No") : JSON.stringify(value))
