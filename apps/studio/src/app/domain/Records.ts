import { Schema } from "effect"

import type { Field } from "../../lib/catalog.ts"
import { groupDigits, readableTime } from "../../lib/format.ts"

export const RecordValues = Schema.Record(Schema.String, Schema.Unknown)
export type RecordValues = typeof RecordValues.Type

export const MaskMode = Schema.Literals(["pseudonym", "redacted", "null", "last-n", "refuse"])
export type MaskMode = typeof MaskMode.Type

export const MaskedProperty = Schema.Struct({
  markings: Schema.Array(Schema.String),
  mode: MaskMode,
  revealable: Schema.Boolean,
})
export type MaskedProperty = typeof MaskedProperty.Type

export const ObjectRecord = Schema.Struct({
  id: Schema.String,
  objectType: Schema.String,
  version: Schema.String,
  values: Schema.NullOr(RecordValues),
  withheld: Schema.optionalKey(Schema.Boolean),
  withheldProperties: Schema.optionalKey(Schema.Array(Schema.String)),
  masked: Schema.optionalKey(Schema.Record(Schema.String, MaskedProperty)),
})
export type ObjectRecord = typeof ObjectRecord.Type

export const Direction = Schema.Literals(["asc", "desc"])
export type Direction = typeof Direction.Type

export const SortKey = Schema.Struct({ property: Schema.String, direction: Direction })
export type SortKey = typeof SortKey.Type

export const Op = Schema.Literals(["eq", "ne", "in", "contains", "prefix", "lt", "lte", "gt", "gte", "between", "empty", "present"])
export type Op = typeof Op.Type

export const Clause = Schema.Struct({
  property: Schema.String,
  op: Op,
  value: Schema.optionalKey(Schema.Union([Schema.String, Schema.Boolean, Schema.Array(Schema.String)])),
})
export type Clause = typeof Clause.Type

export const Predicate = Schema.Struct({ all: Schema.Array(Clause) })
export type Predicate = typeof Predicate.Type

export const Total = Schema.Struct({ count: Schema.NumberFromString, approximate: Schema.Boolean })
export type Total = typeof Total.Type

export const Served = Schema.Struct({ sort: Schema.Array(SortKey), filter: Schema.optionalKey(Schema.NullOr(Predicate)) })
export type Served = typeof Served.Type

export const ObjectPage = Schema.Struct({
  objectType: Schema.String,
  records: Schema.Array(ObjectRecord),
  quarantineCount: Schema.optionalKey(Schema.NumberFromString),
  scannedThrough: Schema.optionalKey(Schema.NullOr(Schema.String)),
  next: Schema.optionalKey(Schema.NullOr(Schema.String)),
  total: Schema.optionalKey(Schema.NullOr(Total)),
  query: Schema.optionalKey(Schema.NullOr(Served)),
})
export type ObjectPage = typeof ObjectPage.Type

export const RecordsQuery = Schema.Struct({
  sort: Schema.Array(SortKey),
  filter: Schema.NullOr(Predicate),
  limit: Schema.Number,
  after: Schema.optionalKey(Schema.String),
})
export type RecordsQuery = typeof RecordsQuery.Type

export const LIMITS = { pageSize: 50, maxPageSize: 200, sortKeys: 3, clauses: 8, inValues: 50 } as const
export const PAGE_SIZES = [50, 100, LIMITS.maxPageSize] as const

export const EMPTY_QUERY: RecordsQuery = { sort: [], filter: null, limit: LIMITS.pageSize }

export const SERVER_QUERY_UNAVAILABLE = "This cell doesn't sort or filter records on the server yet. Records show in the cell's own order."
export const DATA_CHANGED = "Data changed, reloaded."
export const SNAPSHOT_MOVED = "object.snapshot_moved"
export const WITHHELD = "Withheld"
export const WITHHELD_ROW = "Withheld: you can't see this record's values"
export const WITHHELD_HINT = "The server withheld this record's values from your role. Nothing is shown in their place."
export const WITHHELD_PROPERTY_HINT = "The server withheld this value from your role."

const ORDERED: readonly Op[] = ["eq", "ne", "lt", "lte", "gt", "gte", "between"]
const PRESENCE: readonly Op[] = ["empty", "present"]

export const opsFor = (field: Field): readonly Op[] => {
  switch (field.scalar.kind) {
    case "text":
      return ["eq", "ne", "in", "contains", "prefix", ...PRESENCE]
    case "integer":
    case "decimal":
      return ["eq", "ne", "in", "lt", "lte", "gt", "gte", "between", ...PRESENCE]
    case "date":
    case "timestamp":
    case "duration":
      return [...ORDERED, ...PRESENCE]
    case "boolean":
      return ["eq", ...PRESENCE]
    case "enum":
      return ["eq", "ne", "in", ...PRESENCE]
    default:
      return []
  }
}

export const sortable = (field: Field): boolean => opsFor(field).length > 0

export const queryParams = (query: RecordsQuery): Readonly<Record<string, string>> => ({
  limit: String(query.limit),
  ...(query.sort.length === 0 ? {} : { sort: query.sort.map(({ property, direction }) => `${property}:${direction}`).join(",") }),
  ...(query.filter === null || query.filter.all.length === 0 ? {} : { filter: JSON.stringify(query.filter) }),
  ...(query.after === undefined ? {} : { after: query.after }),
})

export const cycleSort = (sort: readonly SortKey[], property: string, add: boolean): readonly SortKey[] => {
  const current = sort.find((key) => key.property === property)
  const rest = sort.filter((key) => key.property !== property)
  const next: SortKey | null = current === undefined ? { property, direction: "asc" } : current.direction === "asc" ? { property, direction: "desc" } : null
  if (!add) return next === null ? [] : [next]
  if (next === null) return rest
  return current === undefined ? [...sort, next].slice(0, LIMITS.sortKeys) : sort.map((key) => (key.property === property ? next : key))
}

export const nextCursor = (page: ObjectPage): string | undefined =>
  typeof page.next === "string" ? page.next : page.next === null ? undefined : (page.scannedThrough ?? undefined)

export const totalText = (total: Total): string => `${total.approximate ? "About " : ""}${total.count.toLocaleString("en-US")} record${total.count === 1 ? "" : "s"}`

export const isWithheld = (record: ObjectRecord): boolean => record.withheld === true || record.values === null

export const propertyWithheld = (record: ObjectRecord, property: string): boolean => record.withheldProperties?.includes(property) === true

export const maskedOf = (record: ObjectRecord, property: string): MaskedProperty | undefined => record.masked?.[property]

export const recordName = (record: ObjectRecord): string => {
  const label = record.values?.["label"]
  if (typeof label === "string" && label !== "") return label
  const display = record.values?.["display_name"]
  if (typeof display === "string" && display !== "") return display
  return record.id
}

export const NAME_PROPERTIES: readonly string[] = ["label", "display_name"]
export const HIDDEN_FIELDS: ReadonlySet<string> = new Set(["id", ...NAME_PROPERTIES])

export const factLabel = (field: Field): string => field.label ?? field.id.replaceAll("_", " ")

export const alignRight = (field: Field): boolean => field.scalar.kind === "decimal" || field.scalar.kind === "integer" || field.scalar.kind === "duration"

const exactText = (value: unknown): string => (typeof value === "string" ? value : JSON.stringify(value) ?? "")

export const atScale = (text: string, scale: number | undefined): string => {
  if (scale === undefined || scale <= 0 || scale > 2 || !/^-?\d+(\.\d+)?$/.test(text)) return text
  const [whole = text, fraction = ""] = text.split(".")
  return fraction.length >= scale ? text : `${whole}.${fraction.padEnd(scale, "0")}`
}

export const factText = (field: Field, values: RecordValues): string => {
  const value = values[field.id]
  if (value === null || value === undefined) return "—"
  const decimal = field.decimal
  if (decimal !== undefined) {
    const text = atScale(exactText(value), decimal.scale)
    const currency = decimal.currencyFrom === undefined ? undefined : values[decimal.currencyFrom]
    const named = decimal.unitFrom?.map((property) => values[property]).find((found) => typeof found === "string" && found !== "")
    const unit = decimal.unit ?? (typeof named === "string" ? named : typeof currency === "string" ? currency : undefined)
    const per = decimal.perUnit === undefined ? "" : ` per ${decimal.perUnit}`
    return unit === undefined ? `${text}${per}` : `${text} ${unit}${per}`
  }
  return exactText(value)
}

export const cellText = (field: Field, record: ObjectRecord): string => {
  if (isWithheld(record) || propertyWithheld(record, field.id)) return WITHHELD
  const masked = maskedOf(record, field.id)
  const value = record.values?.[field.id]
  if (masked !== undefined && masked.mode === "refuse") return WITHHELD
  if (value === null || value === undefined) return "—"
  if (field.scalar.kind === "boolean") return value === true ? "Yes" : value === false ? "No" : exactText(value)
  return field.decimal === undefined ? exactText(value) : factText(field, record.values ?? {})
}

export const cellDisplay = (field: Field, record: ObjectRecord): string => {
  const exact = cellText(field, record)
  const value = record.values?.[field.id]
  if (exact === WITHHELD || value === null || value === undefined || maskedOf(record, field.id) !== undefined) return exact
  if (field.decimal !== undefined || field.scalar.kind === "integer") return groupDigits(exact)
  if (field.scalar.kind === "enum" && typeof value === "string") return field.valueLabels?.get(value) ?? value.replaceAll("_", " ")
  if ((field.scalar.kind === "timestamp" || field.scalar.kind === "date") && typeof value === "string") return readableTime(value)
  return exact
}
