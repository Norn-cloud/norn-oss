export class DecodeError extends Error {}

export type Json = Readonly<Record<string, unknown>>

export const isJson = (value: unknown): value is Json => typeof value === "object" && value !== null && !Array.isArray(value)

export const obj = (value: unknown, at: string): Json => {
  if (!isJson(value)) throw new DecodeError(`${at} is not an object`)
  return value
}

export const str = (value: unknown, at: string): string => {
  if (typeof value !== "string" || value === "") throw new DecodeError(`${at} is not text`)
  return value
}

export const text = (value: unknown, at: string): string | null => (value === null || value === undefined ? null : str(value, at))

const WHOLE = /^(0|[1-9]\d*)$/

export const int = (value: unknown, at: string): number => {
  const parsed = typeof value === "number" ? value : typeof value === "string" && WHOLE.test(value) ? Number(value) : Number.NaN
  if (!Number.isSafeInteger(parsed) || parsed < 0) throw new DecodeError(`${at} is not a whole number`)
  return parsed
}

export const bool = (value: unknown, at: string): boolean => {
  if (typeof value !== "boolean") throw new DecodeError(`${at} is not a boolean`)
  return value
}

export const list = <T>(value: unknown, at: string, each: (item: unknown, at: string) => T): readonly T[] => {
  if (!Array.isArray(value)) throw new DecodeError(`${at} is not a list`)
  return value.map((item: unknown, index) => each(item, `${at}/${index}`))
}

export const oneOf = <T extends string>(value: unknown, at: string, values: readonly T[]): T => {
  const found = values.find((candidate) => candidate === value)
  if (found === undefined) throw new DecodeError(`${at} is not one of ${values.join(", ")}`)
  return found
}

export interface ReceiptRef {
  readonly receiptHash: string
  readonly commitSeq: number
}

export const receipt = (value: Json, at: string): ReceiptRef => ({
  receiptHash: str(value["receiptHash"], `${at}/receiptHash`),
  commitSeq: int(value["commitSeq"], `${at}/commitSeq`),
})

export type Decoded<T> = { readonly kind: "ok"; readonly item: T } | { readonly kind: "malformed"; readonly problem: string }

export const decoding = <T>(read: () => T): Decoded<T> => {
  try {
    return { kind: "ok", item: read() }
  } catch (error) {
    if (error instanceof DecodeError) return { kind: "malformed", problem: error.message }
    throw error
  }
}

export interface LearningRecord {
  readonly id: string
  readonly objectType: string
  readonly version: number
  readonly values: Json
  readonly offers: readonly string[] | null
}

const offersOf = (value: unknown): readonly string[] | null =>
  Array.isArray(value) ? value.flatMap((id: unknown) => (typeof id === "string" ? [id] : [])) : null

export const recordOf = (value: unknown, objectType: string): LearningRecord => {
  const record = obj(value, "")
  if (record["objectType"] !== objectType) throw new DecodeError(`/objectType is ${String(record["objectType"])}, not ${objectType}`)
  return { id: str(record["id"], "/id"), objectType, version: int(record["version"], "/version"), values: obj(record["values"], "/values"), offers: offersOf(record["offers"]) }
}

export type Row<T> =
  | { readonly kind: "ok"; readonly item: T }
  | { readonly kind: "withheld"; readonly id: string }
  | { readonly kind: "malformed"; readonly id: string; readonly problem: string }

export interface Clause {
  readonly property: string
  readonly op: string
  readonly value: unknown
}

export interface Total {
  readonly count: number
  readonly approximate: boolean
}

export interface Page<T> {
  readonly rows: readonly Row<T>[]
  readonly served: readonly Clause[] | null
  readonly next: string | null
  readonly total: Total | null
  readonly quarantineCount: number
}

const servedOf = (document: Json): readonly Clause[] | null => {
  const echo = document["query"]
  if (!isJson(echo) || !Array.isArray(echo["sort"])) return null
  const filter = echo["filter"]
  const all: unknown = isJson(filter) ? filter["all"] : undefined
  if (!Array.isArray(all)) return []
  return all.flatMap((clause: unknown) =>
    isJson(clause) && typeof clause["property"] === "string" && typeof clause["op"] === "string" ? [{ property: clause["property"], op: clause["op"], value: clause["value"] }] : [],
  )
}

const totalOf = (document: Json): Total | null => {
  const total = document["total"]
  if (!isJson(total) || typeof total["approximate"] !== "boolean") return null
  try {
    return { count: int(total["count"], "/total/count"), approximate: total["approximate"] }
  } catch {
    return null
  }
}

const idOf = (entry: unknown, index: number): string => (isJson(entry) && typeof entry["id"] === "string" ? entry["id"] : `#${index + 1}`)

export const pageOf = <T>(document: unknown, decode: (record: unknown) => T): Decoded<Page<T>> =>
  decoding(() => {
    const page = obj(document, "")
    const records = list(page["records"], "/records", (entry) => entry)
    const rows = records.map((entry, index): Row<T> => {
      const id = idOf(entry, index)
      if (isJson(entry) && entry["withheld"] === true) return { kind: "withheld", id }
      const decoded = decoding(() => decode(entry))
      return decoded.kind === "ok" ? { kind: "ok", item: decoded.item } : { kind: "malformed", id, problem: decoded.problem }
    })
    const next = typeof page["next"] === "string" ? page["next"] : typeof page["scannedThrough"] === "string" ? page["scannedThrough"] : null
    const quarantined = decoding(() => int(page["quarantineCount"], "/quarantineCount"))
    return { rows, served: servedOf(page), next, total: totalOf(page), quarantineCount: quarantined.kind === "ok" ? quarantined.item : 0 }
  })

export const okRows = <T>(rows: readonly Row<T>[]): readonly T[] => rows.flatMap((row) => (row.kind === "ok" ? [row.item] : []))

export const rowId = <T extends { readonly id: string }>(row: Row<T>): string => (row.kind === "ok" ? row.item.id : row.id)

export const totalText = (total: Total): string => `${total.approximate ? "About " : ""}${total.count.toLocaleString("en-US")} record${total.count === 1 ? "" : "s"}`

export const DATA_CHANGED = "Data changed, reloaded."
export const SERVER_QUERY_UNAVAILABLE = "This cell doesn't sort or filter records on the server yet. Records show in the cell's own order."
export const PAGE_SIZE = 50
