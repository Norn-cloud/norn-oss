import { Schema } from "effect"

import { day, groupDigits } from "../../lib/format.ts"
import type { Artifact } from "../../lib/wire.ts"
import { atScale } from "./Records.ts"

const Count = Schema.NumberFromString

export const TransformColumn = Schema.Struct({
  name: Schema.String,
  type: Schema.String,
  nullable: Schema.Boolean,
  additivity: Schema.String,
  identity: Schema.optionalKey(Schema.NullOr(Schema.String)),
  origins: Schema.Array(Schema.Struct({ input: Schema.String, property: Schema.String })),
  markings: Schema.optionalKey(Schema.Array(Schema.String)),
  currencyFrom: Schema.optionalKey(Schema.NullOr(Schema.String)),
  unitFrom: Schema.optionalKey(Schema.Array(Schema.String)),
  label: Schema.optionalKey(Schema.NullOr(Schema.String)),
})
export type TransformColumn = typeof TransformColumn.Type

export const TransformRow = Schema.Struct({
  rowId: Schema.String,
  values: Schema.Record(Schema.String, Schema.Unknown),
  memberCount: Count,
})
export type TransformRow = typeof TransformRow.Type

export const TransformPage = Schema.Struct({
  transform: Schema.String,
  version: Schema.String,
  engine: Schema.String,
  commits: Count,
  columns: Schema.Array(TransformColumn),
  grain: Schema.Array(Schema.String),
  rows: Schema.Array(TransformRow),
  totalRows: Count,
  withheld: Schema.Record(Schema.String, Count),
  excluded: Count,
  complete: Schema.Boolean,
  nodeRows: Schema.optionalKey(Schema.Record(Schema.String, Count)),
  nextAfter: Schema.NullOr(Schema.String),
})
export type TransformPage = typeof TransformPage.Type

export const TransformLineage = Schema.Struct({
  transform: Schema.String,
  rowId: Schema.String,
  commits: Count,
  values: Schema.Record(Schema.String, Schema.Unknown),
  members: Schema.Array(Schema.Struct({ input: Schema.String, objectType: Schema.String, id: Schema.String, version: Schema.String })),
})
export type TransformLineage = typeof TransformLineage.Type

export const TransformNode = Schema.Struct({
  id: Schema.String,
  op: Schema.String,
  inputs: Schema.Array(Schema.String),
  grain: Schema.Array(Schema.String),
  columns: Schema.Array(TransformColumn),
})
export type TransformNode = typeof TransformNode.Type

export const TransformPlan = Schema.Struct({
  transform: Schema.String,
  version: Schema.String,
  viewId: Schema.String,
  inputs: Schema.Array(Schema.Struct({ alias: Schema.String, objectType: Schema.String, artifactId: Schema.String, version: Schema.String })),
  nodes: Schema.Array(TransformNode),
  output: Schema.String,
})
export type TransformPlan = typeof TransformPlan.Type

export const TransformDiagnostic = Schema.Struct({
  code: Schema.String,
  severity: Schema.String,
  message: Schema.String,
  span: Schema.NullOr(Schema.Struct({ pointer: Schema.String })),
})
export type TransformDiagnostic = typeof TransformDiagnostic.Type

export const CompiledTransform = Schema.Struct({
  admitted: Schema.Boolean,
  plan: Schema.NullOr(TransformPlan),
  diagnostics: Schema.Array(TransformDiagnostic),
})
export type CompiledTransform = typeof CompiledTransform.Type

export interface TransformEntry {
  readonly id: string
  readonly title: string
  readonly version: string
  readonly inputs: readonly string[]
  readonly output: string
}

type Declared = Readonly<Record<string, unknown>>

const isRecord = (value: unknown): value is Declared => typeof value === "object" && value !== null && !Array.isArray(value)
const recordAt = (value: unknown, key: string): Declared | undefined => (isRecord(value) && isRecord(value[key]) ? value[key] : undefined)
const textAt = (value: unknown, key: string): string | undefined => (isRecord(value) && typeof value[key] === "string" ? value[key] : undefined)
const strings = (value: unknown): readonly string[] => (Array.isArray(value) ? value.filter((item): item is string => typeof item === "string") : [])
const named = (value: unknown): readonly Declared[] => (Array.isArray(value) ? value.filter(isRecord) : [])

export const transformsOf = (artifacts: readonly Artifact[]): readonly TransformEntry[] =>
  artifacts
    .flatMap((artifact): readonly TransformEntry[] => {
      const payload: unknown = artifact.payload
      const calc = recordAt(payload, "calc")
      if (artifact.kind !== "derived" || textAt(calc, "kind") !== "relational") return []
      const inputs = isRecord(payload) ? named(payload["inputs"]) : []
      return [{
        id: artifact.artifactId,
        title: artifact.name,
        version: artifact.version,
        inputs: inputs.flatMap((input) => {
          const id = textAt(input, "artifactId")
          return id === undefined ? [] : [id.replace(/\.entity$/, "")]
        }),
        output: textAt(calc, "output") ?? "",
      }]
    })
    .toSorted((a, b) => a.id.localeCompare(b.id))

const declaredNodes = (artifacts: readonly Artifact[], transform: string): Declared => {
  const artifact = artifacts.find(({ artifactId }) => artifactId === transform)
  return recordAt(recordAt(artifact?.payload, "calc"), "nodes") ?? {}
}

export const nodeDeclaration = (artifacts: readonly Artifact[], transform: string, node: string | undefined): Declared | undefined => {
  if (node === undefined) return undefined
  const declared = declaredNodes(artifacts, transform)[node]
  return isRecord(declared) ? declared : undefined
}

export const nodeDefinition = (artifacts: readonly Artifact[], transform: string, node: string | undefined): string | undefined => {
  const declared = nodeDeclaration(artifacts, transform, node)
  return declared === undefined ? undefined : JSON.stringify(declared, null, 2)
}

export const grainsOf = (artifacts: readonly Artifact[], transform: string): ReadonlyMap<string, string> => {
  const grains = new Map<string, string>()
  for (const node of Object.values(declaredNodes(artifacts, transform))) {
    if (textAt(node, "op") !== "aggregate" || !isRecord(node)) continue
    for (const key of named(node["groupBy"])) {
      const column = textAt(key, "column")
      const grain = textAt(key, "grain")
      if (column !== undefined && grain !== undefined) grains.set(column, grain)
    }
  }
  return grains
}

const monthYear = new Intl.DateTimeFormat("en-GB", { month: "short", year: "numeric", timeZone: "UTC" })

export const periodOf = (text: string, grain: string): string => {
  if (!/^\d{4}-\d{2}-\d{2}$/.test(text)) return text
  const at = `${text}T00:00:00Z`
  if (Number.isNaN(Date.parse(at))) return text
  const [year = "", month = "1"] = text.split("-")
  switch (grain) {
    case "week":
      return `Week of ${day(at)}`
    case "month":
      return monthYear.format(new Date(at))
    case "quarter":
      return `Q${Math.floor((Number(month) - 1) / 3) + 1} ${year}`
    case "year":
      return year
    default:
      return day(at)
  }
}

const arrow = (direction: unknown): string => (direction === "desc" ? "↓" : "↑")
const list = (items: readonly string[]): string => (items.length <= 1 ? (items[0] ?? "") : `${items.slice(0, -1).join(", ")} and ${items.at(-1) ?? ""}`)
const spaced = (name: unknown): string => (typeof name === "string" ? name.replaceAll("_", " ") : "?")
const FUNCTIONS: Readonly<Record<string, string>> = {
  sum: "sum of",
  count: "count",
  count_distinct: "count of distinct",
  min: "smallest",
  max: "largest",
  row_number: "row number",
  rank: "rank",
  dense_rank: "dense rank",
  lag: "previous",
  lead: "next",
  running_sum: "running sum of",
}

const measure = (item: Declared): string => {
  const fn = typeof item["fn"] === "string" ? (FUNCTIONS[item["fn"]] ?? item["fn"]) : "?"
  const column = typeof item["column"] === "string" ? ` ${spaced(item["column"])}` : ""
  return `${spaced(item["name"])} = ${fn}${column}`
}

const ordered = (value: unknown): readonly string[] => named(value).map((key) => `${spaced(key["column"])} ${arrow(key["direction"])}`)

export const describeStep = (step: Declared, inputs: ReadonlyMap<string, string>): string => {
  switch (step["op"]) {
    case "scan": {
      const alias = typeof step["input"] === "string" ? step["input"] : "?"
      return `Every ${inputs.get(alias) ?? alias} record`
    }
    case "filter":
      return `Keep the rows of ${spaced(step["input"])} where ${typeof step["predicate"] === "string" ? step["predicate"].replaceAll("input.", "") : "?"}`
    case "project":
      return `From ${spaced(step["input"])}: ${list(named(step["columns"]).map((column) => spaced(column["name"])))}`
    case "join": {
      const on = recordAt(step, "on")
      const kind = step["kind"] === "left" ? "Left join" : "Join"
      const link = recordAt(on, "link")
      const key = recordAt(on, "key")
      const right = typeof step["right"] === "string" ? step["right"] : "?"
      const left = typeof step["left"] === "string" ? step["left"] : "?"
      if (link !== undefined) return `${kind} ${right} on ${left}.${textAt(link, "link") ?? "?"} = ${right}.id`
      if (key !== undefined) return `${kind} ${right} on ${left}.${strings(key["left"]).join(" + ")} = ${right}'s ${spaced(key["right"])}`
      return `${kind} ${right}`
    }
    case "aggregate": {
      const keys = named(step["groupBy"]).map((key) => (typeof key["grain"] === "string" ? `${spaced(key["column"])} by ${key["grain"]}` : spaced(key["column"])))
      const per = keys.length === 0 ? "in total" : `per ${list(keys)}`
      return `Totals of ${spaced(step["input"])} ${per}: ${list(named(step["measures"]).map(measure))}`
    }
    case "window": {
      const partition = strings(step["partitionBy"]).map(spaced)
      const per = partition.length === 0 ? "" : `, per ${list(partition)}`
      return `Window over ${spaced(step["input"])}${per}, ordered by ${list(ordered(step["orderBy"]))}: ${list(named(step["columns"]).map(measure))}`
    }
    case "union":
      return `Every row of ${list(strings(step["inputs"]).map(spaced))}, named in ${spaced(step["branch"])}`
    case "dedupe":
      return `One row per ${list(strings(step["key"]).map(spaced))} of ${spaced(step["input"])}, keeping the ${step["keep"] === "last" ? "last" : "first"} by ${list(ordered(step["orderBy"]))}`
    default:
      return typeof step["op"] === "string" ? step["op"] : "?"
  }
}

export const scaleOf = (type: string): number | undefined => {
  const declared = /^decimal<(\d+)>$/.exec(type)
  return declared?.[1] === undefined ? undefined : Number(declared[1])
}

export const exactValue = (value: unknown, scale?: number): string => {
  if (value === null || value === undefined) return "—"
  if (typeof value === "string") return scale === undefined ? value : atScale(value, scale)
  return JSON.stringify(value) ?? ""
}

export const columnTitle = (column: { readonly name: string; readonly label?: string | null | undefined }): string => column.label ?? column.name

export const contract = (column: TransformColumn): string =>
  `${column.type}${column.nullable ? "?" : ""}${column.additivity === "undeclared" ? "" : ` · ${column.additivity.replaceAll("_", " ")}`}`

export const numeric = (column: TransformColumn): boolean => column.type.startsWith("decimal") || column.type === "integer" || column.type === "number"

export const displayed = (row: TransformRow, column: TransformColumn, grains: ReadonlyMap<string, string>): string => {
  const value = row.values[column.name]
  const exact = exactValue(value, scaleOf(column.type))
  if (value === null || value === undefined) return exact
  const grain = grains.get(column.name)
  if (grain !== undefined && typeof value === "string") return periodOf(value, grain)
  if (!numeric(column)) return exact
  const sources = [...(column.unitFrom ?? []), ...(column.currencyFrom === undefined || column.currencyFrom === null ? [] : [column.currencyFrom])]
  const unit = sources.map((source) => row.values[source]).filter((part): part is string => typeof part === "string" && part !== "").join(" ")
  return unit === "" ? groupDigits(exact) : `${groupDigits(exact)} ${unit}`
}

export const checkRequest = (sql: string) => ({ id: "studio.checked_query", title: "Checked query", version: "0.1.0", sql })

export const PLAN = { width: 220, gapX: 64, gapY: 28, height: 76 } as const

export const planLayout = (nodes: readonly TransformNode[]): ReadonlyMap<string, { readonly x: number; readonly y: number }> => {
  const ids = new Set(nodes.map(({ id }) => id))
  const depth = new Map<string, number>()
  for (const node of nodes) depth.set(node.id, Math.max(0, ...node.inputs.filter((input) => ids.has(input) && input !== node.id).map((input) => (depth.get(input) ?? 0) + 1)))
  const columns = new Map<number, string[]>()
  for (const node of nodes) {
    const at = depth.get(node.id) ?? 0
    columns.set(at, [...(columns.get(at) ?? []), node.id])
  }
  const tallest = Math.max(1, ...[...columns.values()].map((column) => column.length))
  const positions = new Map<string, { x: number; y: number }>()
  for (const [at, column] of columns) {
    const offset = ((tallest - column.length) * (PLAN.height + PLAN.gapY)) / 2
    column.forEach((id, row) => positions.set(id, { x: at * (PLAN.width + PLAN.gapX), y: offset + row * (PLAN.height + PLAN.gapY) }))
  }
  return positions
}
