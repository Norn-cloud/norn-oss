import { chartTones, checkFormat, formatValue, type ValueFormat } from "./chart.ts"

export type GridKind = "text" | "number" | "quantity" | "currency" | "date" | "status" | "reference"
export type GridColumnInput = {
  id: string; label: string; kind: GridKind; unit?: string; currency?: string; digits?: number; width?: number; sortable?: boolean
}
export type GridInputValue = string | number | null | { value: string | number | null; text?: string; tone?: string; ref?: string }
export type GridSourceRow = { key: string; values: Readonly<Record<string, GridInputValue>> }
export type GridSource = { columns: readonly GridColumnInput[]; rows: readonly GridSourceRow[] }
export type SortDir = "asc" | "desc"
export type GridOptions = { sortBy?: string; sortDir?: SortDir; limit: number; loading?: boolean }
export type GridColumn = { id: string; label: string; kind: GridKind; width: number; numeric: boolean; sortable: boolean; sort: "" | SortDir }
export type GridCell = { id: string; kind: GridKind; text: string; full: string; tone: string; ref: string; width: number; numeric: boolean }
export type GridRow = { key: string; label: string; cells: GridCell[] }
export type GridData = {
  state: "ready" | "loading" | "empty"; columns: GridColumn[]; rows: GridRow[]; total: number; hasMore: boolean
  sortBy: string; sortDir: SortDir; width: number
}

const kinds: readonly GridKind[] = ["text", "number", "quantity", "currency", "date", "status", "reference"]
const widths: Record<GridKind, number> = { text: 200, number: 120, quantity: 132, currency: 148, date: 124, status: 140, reference: 168 }
const numericKinds = new Set<GridKind>(["number", "quantity", "currency"])
const months = "Jan Feb Mar Apr May Jun Jul Aug Sep Oct Nov Dec".split(" ")
const decimal = /^[-−]?(0|[1-9]\d*)(\.\d+)?$/
const labelled = /(?:^|_)(?:status|state|stage|phase|outcome|decision|kind|category|priority|severity)$/

export function gridKind(viewKind: string, name: string, hasCurrency = false): GridKind {
  if (viewKind === "int" || viewKind === "decimal") return hasCurrency ? "currency" : "number"
  if (viewKind === "quantity") return "quantity"
  if (viewKind === "date" || viewKind === "instant") return "date"
  if (viewKind === "enum" || viewKind === "bool") return "status"
  if (viewKind === "record" || viewKind === "reference") return "reference"
  return viewKind === "text" && labelled.test(name) ? "status" : "text"
}

function format(column: GridColumnInput): ValueFormat {
  const digits = column.digits === undefined ? {} : { digits: column.digits }
  return column.kind === "currency" ? { style: "currency", currency: column.currency!, ...digits }
    : column.kind === "quantity" ? { style: "quantity", unit: column.unit!, ...digits } : { style: "number", ...digits }
}

const checked = new WeakSet<GridSource>()

export function checkSource(source: GridSource) {
  if (checked.has(source)) return
  const ids = new Set<string>()
  for (const c of source.columns) {
    if (!c.id || ids.has(c.id)) throw TypeError("Grid columns need unique ids")
    if (!kinds.includes(c.kind)) throw TypeError("Unknown grid column kind " + c.kind)
    if (numericKinds.has(c.kind)) checkFormat(format(c))
    if (c.width !== undefined && (!Number.isFinite(c.width) || c.width < 64 || c.width > 480)) throw RangeError("Grid column widths are 64 to 480 px")
    ids.add(c.id)
  }
  if (ids.size === 0) throw TypeError("A grid needs at least one column")
  const keys = new Set<string>()
  for (const r of source.rows) {
    if (!r.key || keys.has(r.key)) throw TypeError("Grid rows need unique keys")
    keys.add(r.key)
  }
  checked.add(source)
}

function raw(value: GridInputValue | undefined) {
  return value !== null && typeof value === "object" ? value.value : value ?? null
}

function groupedText(text: string, digits: number | undefined) {
  const negative = text.startsWith("-") || text.startsWith("−")
  const [whole, part = ""] = text.replace(/^[-−]/, "").split(".")
  const fraction = digits === undefined || part.length >= digits ? part : part.padEnd(digits, "0")
  return (negative && /[1-9]/.test(whole! + part) ? "−" : "") + whole!.replace(/\B(?=(\d{3})+(?!\d))/g, ",") + (fraction ? "." + fraction : "")
}

export function formatNumeric(value: string | number, column: GridColumnInput) {
  const f = format(column)
  if (typeof value === "number") return formatValue(value, f)
  const text = value.trim()
  if (!decimal.test(text)) return text
  const digits = f.digits ?? (f.style === "currency" ? 2 : undefined)
  const shown = groupedText(text, digits)
  return f.style === "currency" ? shown + " " + f.currency : f.style === "quantity" ? shown + " " + f.unit!.trim() : shown
}

export function formatDay(value: string | number) {
  const iso = typeof value === "number" ? new Date(value).toISOString() : value.trim()
  const match = /^(\d{4})-(\d{2})-(\d{2})(?:[T ](\d{2}):(\d{2}))?/.exec(iso)
  const month = match ? months[Number(match[2]) - 1] : undefined
  if (!match || !month) return iso
  return Number(match[3]) + " " + month + " " + match[1] + (match[4] ? ", " + match[4] + ":" + match[5] : "")
}

const humanize = (text: string) => text.replace(/[_-]+/g, " ").trim().replace(/^\p{Ll}/u, c => c.toUpperCase())

function cell(column: GridColumnInput, value: GridInputValue | undefined): GridCell {
  const v = raw(value)
  const extra = value !== null && typeof value === "object" ? value : undefined
  const width = column.width ?? widths[column.kind]
  const base = { id: column.id, kind: column.kind, width, numeric: numericKinds.has(column.kind), tone: "", ref: "" }
  if (v === null || v === "") return { ...base, text: "—", full: "" }
  const text = extra?.text ?? (numericKinds.has(column.kind) ? formatNumeric(v, column)
    : column.kind === "date" ? formatDay(v) : column.kind === "status" ? humanize(String(v)) : String(v))
  const tone = column.kind === "status" ? extra?.tone ?? "neutral" : ""
  if (tone && !(chartTones as readonly string[]).includes(tone)) throw TypeError("Unknown status tone " + tone)
  return { ...base, text, full: text, tone, ref: column.kind === "reference" ? extra?.ref ?? String(v) : "" }
}

type Key = number | string | null

function sortKey(column: GridColumnInput, value: GridInputValue | undefined): Key {
  const v = raw(value)
  if (v === null || v === "") return null
  if (numericKinds.has(column.kind)) {
    const n = typeof v === "number" ? v : Number(v.trim().replace("−", "-"))
    return Number.isFinite(n) ? n : null
  }
  if (column.kind === "date") return typeof v === "number" ? new Date(v).toISOString() : v.trim()
  const extra = value !== null && typeof value === "object" ? value.text : undefined
  return (extra ?? String(v)).toLowerCase()
}

const orders = new WeakMap<GridSource, Map<string, Int32Array>>()

export function sortOrder(source: GridSource, sortBy: string, dir: SortDir) {
  const cacheKey = sortBy + "\u0000" + dir
  let cache = orders.get(source)
  const hit = cache?.get(cacheKey)
  if (hit) return hit
  const column = source.columns.find(c => c.id === sortBy)
  if (!column) throw TypeError("Unknown grid sort column " + sortBy)
  const keys = source.rows.map(r => sortKey(column, r.values[sortBy]))
  const order = Int32Array.from(source.rows, (_, i) => i)
  const sign = dir === "asc" ? 1 : -1
  order.sort((a, b) => {
    const x = keys[a]!, y = keys[b]!
    if (x === null || y === null) return x === y ? a - b : x === null ? 1 : -1
    return x < y ? -sign : x > y ? sign : a - b
  })
  if (!cache) orders.set(source, cache = new Map())
  cache.set(cacheKey, order)
  return order
}

export function gridRanks(source: GridSource) {
  checkSource(source)
  const ranks = source.rows.map(() => [] as number[])
  for (const column of source.columns) {
    let rank = 0, last: Key = null
    sortOrder(source, column.id, "asc").forEach((row, i) => {
      const key = sortKey(column, source.rows[row]!.values[column.id])
      if (i > 0 && key !== last) rank++
      last = key
      ranks[row]!.push(rank)
    })
  }
  return ranks
}

export function gridData(source: GridSource, options: GridOptions): GridData {
  checkSource(source)
  if (!Number.isInteger(options.limit) || options.limit < 1) throw RangeError("Grid limit must be a positive whole number")
  const sortBy = options.sortBy ?? ""
  const sortDir = options.sortDir ?? "asc"
  if (sortDir !== "asc" && sortDir !== "desc") throw TypeError("Grid sort direction is asc or desc")
  if (sortBy && source.columns.find(c => c.id === sortBy)?.sortable === false) throw TypeError("Grid column " + sortBy + " is not sortable")
  const columns = source.columns.map(c => ({
    id: c.id, label: c.label, kind: c.kind, width: c.width ?? widths[c.kind], numeric: numericKinds.has(c.kind),
    sortable: c.sortable !== false, sort: c.id === sortBy ? sortDir : "" as "" | SortDir,
  }))
  const total = source.rows.length
  const state = options.loading ? "loading" : total === 0 ? "empty" : "ready"
  const end = state === "ready" ? Math.min(total, options.limit) : 0
  const order = sortBy ? sortOrder(source, sortBy, sortDir) : undefined
  const rows = Array.from({ length: end }, (_, i) => {
    const row = source.rows[order ? order[i]! : i]!
    const cells = source.columns.map(c => cell(c, row.values[c.id]))
    return { key: row.key, cells, label: cells.map((c, j) => columns[j]!.label + ": " + (c.full || "—")).join(", ") }
  })
  return { state, columns, rows, total, hasMore: state === "ready" && end < total, sortBy, sortDir, width: columns.reduce((a, c) => a + c.width, 0) }
}

export function nextSort(current: Pick<GridData, "sortBy" | "sortDir">, column: string): { sortBy: string; sortDir: SortDir } {
  return current.sortBy === column ? { sortBy: column, sortDir: current.sortDir === "asc" ? "desc" : "asc" } : { sortBy: column, sortDir: "asc" }
}
