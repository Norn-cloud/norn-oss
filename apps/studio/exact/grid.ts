import { chartTones, checkFormat, formatValue, type ValueFormat } from "./chart.ts"
import type { IdentityMark } from "./identity.ts"

export type GridKind = "text" | "number" | "quantity" | "currency" | "date" | "status" | "reference" | "action"
export type GridEditor = "" | "text" | "number" | "date" | "choice" | "switch" | "custom"
export type GridMark = "" | "added" | "removed" | "saving" | "off"
export type GridOption = { value: string; label: string }
export type GridColumnInput = {
  id: string; label: string; kind: GridKind; note?: string; unit?: string; currency?: string; digits?: number; width?: number
  sortable?: boolean; press?: boolean; total?: "sum"; editor?: GridEditor; options?: readonly GridOption[]
}
export type GridValueInput = {
  value: string | number | null; text?: string; note?: string; tone?: string; icon?: string; ref?: string
  who?: IdentityMark; mark?: GridMark; disabled?: boolean; reason?: string; editor?: GridEditor; options?: readonly GridOption[]
}
export type GridInputValue = string | number | null | GridValueInput
export type GridSourceRow = {
  key: string; values: Readonly<Record<string, GridInputValue>>
  parent?: string; unloaded?: boolean; heading?: string; note?: string; tag?: string; lit?: boolean; fixed?: boolean
}
export type GridSource = { columns: readonly GridColumnInput[]; rows: readonly GridSourceRow[]; foot?: readonly GridSourceRow[] }
export type SortDir = "asc" | "desc"
export type GridPart = { kind: "ready" | "loading" } | { kind: "empty" | "refused" | "no-access"; text: string } | { kind: "error"; text: string; retry: boolean }
export type GridOptions = {
  sortBy?: string; sortDir?: SortDir; limit: number; start?: number; loading?: boolean; folded?: readonly string[]
  fit?: "row" | "content"; pin?: boolean; movable?: boolean; total?: string; row?: string; column?: string
  part?: GridPart
}
export type GridColumn = {
  id: string; label: string; note: string; kind: GridKind; width: number; numeric: boolean; sortable: boolean; sort: "" | SortDir; press: boolean
}
export type GridCell = {
  id: string; label: string; kind: GridKind; text: string; full: string; note: string; tone: string; icon: string; ref: string; width: number; numeric: boolean
  value: string; editor: GridEditor; options: GridOption[]; mark: GridMark; disabled: boolean; reason: string; who: IdentityMark[]
}
export type GridRow = {
  key: string; kind: "data" | "group"; label: string; note: string; tag: string; cells: GridCell[]
  level: number; fold: "" | "open" | "closed"; lit: boolean; movable: boolean
}
export type GridData = {
  state: GridPart["kind"]; text: string; retry: boolean; columns: GridColumn[]; rows: GridRow[]; foot: GridRow[]
  total: number; shown: number; start: number; extent: number; hasMore: boolean
  sortBy: string; sortDir: SortDir; width: number; fit: "row" | "content"; pin: boolean; tree: boolean; movable: boolean; row: string; column: string
}
export type GridEvent = { kind: "sort" | "rows" | "open" | "press" | "change" | "move" | "fold" | "retry"; row: string; column: string; value: string; at: number }

const kinds: readonly GridKind[] = ["text", "number", "quantity", "currency", "date", "status", "reference", "action"]
const widths: Record<GridKind, number> = { text: 200, number: 120, quantity: 132, currency: 148, date: 124, status: 140, reference: 168, action: 168 }
const numericKinds = new Set<GridKind>(["number", "quantity", "currency"])
const editors: readonly GridEditor[] = ["", "text", "number", "date", "choice", "switch", "custom"]
const marks: readonly GridMark[] = ["", "added", "removed", "saving", "off"]
export const contentRows = 500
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

function checkParents(source: GridSource) {
  const parents = new Map<string, string | undefined>(source.rows.map(r => [r.key, r.parent]))
  const sound = new Set<string>()
  for (const key of parents.keys()) {
    const path = new Set<string>()
    for (let at: string | undefined = key; at !== undefined && !sound.has(at); at = parents.get(at)) {
      if (!parents.has(at)) throw TypeError("Unknown parent row " + at)
      if (path.has(at)) throw TypeError("Grid rows form a loop at " + at)
      path.add(at)
    }
    for (const at of path) sound.add(at)
  }
  if (source.foot?.some(r => r.parent !== undefined || r.heading !== undefined)) throw TypeError("Fixed last rows stand alone")
}

export function checkSource(source: GridSource) {
  if (checked.has(source)) return
  const ids = new Set<string>()
  for (const c of source.columns) {
    if (!c.id || ids.has(c.id)) throw TypeError("Grid columns need unique ids")
    if (!kinds.includes(c.kind)) throw TypeError("Unknown grid column kind " + c.kind)
    if (numericKinds.has(c.kind)) checkFormat(format(c))
    if (c.width !== undefined && (!Number.isFinite(c.width) || c.width < 64 || c.width > 480)) throw RangeError("Grid column widths are 64 to 480 px")
    if (c.editor !== undefined && !editors.includes(c.editor)) throw TypeError("Unknown grid editor " + c.editor)
    if (c.total !== undefined && !numericKinds.has(c.kind)) throw TypeError("Only number columns have totals")
    ids.add(c.id)
  }
  if (ids.size === 0) throw TypeError("A grid needs at least one column")
  const keys = new Set<string>()
  for (const r of [...source.rows, ...source.foot ?? []]) {
    if (!r.key || keys.has(r.key)) throw TypeError("Grid rows need unique keys")
    keys.add(r.key)
  }
  checkParents(source)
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
  const mark = extra?.mark ?? ""
  if (!marks.includes(mark)) throw TypeError("Unknown grid mark " + mark)
  const editor = extra?.editor ?? column.editor ?? ""
  const options = extra?.options ?? column.options ?? []
  if (editor === "choice" && options.length === 0) throw TypeError("Choice cells need options")
  const base = {
    id: column.id, label: column.label, kind: column.kind, width: column.width ?? widths[column.kind], numeric: numericKinds.has(column.kind), ref: "",
    note: extra?.note ?? "", icon: extra?.icon ?? "", value: v === null ? "" : String(v), editor, options: [...options],
    mark, disabled: extra?.disabled ?? false, reason: extra?.reason ?? "", who: extra?.who ? [extra.who] : [],
  }
  const tone = extra?.tone ?? (column.kind === "status" || column.kind === "action" ? "neutral" : "")
  if (tone && !(chartTones as readonly string[]).includes(tone)) throw TypeError("Unknown status tone " + tone)
  if (v === null || v === "") return { ...base, tone: "", text: extra?.text ?? "—", full: extra?.text ?? "" }
  const text = extra?.text ?? (numericKinds.has(column.kind) ? formatNumeric(v, column)
    : column.kind === "date" ? formatDay(v) : editor === "choice" ? options.find(o => o.value === v)?.label ?? String(v)
    : column.kind === "status" ? humanize(String(v)) : String(v))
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

type Place = { at: number; level: number; fold: "" | "open" | "closed" }
type Flat = { places: Place[]; count: number }
const flats = new WeakMap<GridSource, Map<string, Flat>>()
const families = new WeakMap<GridSource, Map<string, number[]> | null>()

function family(source: GridSource) {
  const hit = families.get(source)
  if (hit !== undefined) return hit
  if (!source.rows.some(r => r.parent !== undefined || r.heading !== undefined || r.unloaded)) {
    families.set(source, null)
    return null
  }
  const children = new Map<string, number[]>()
  source.rows.forEach((r, i) => {
    const siblings = children.get(r.parent ?? "")
    if (siblings) siblings.push(i)
    else children.set(r.parent ?? "", [i])
  })
  families.set(source, children)
  return children
}

function flatten(source: GridSource, children: Map<string, number[]>, sortBy: string, dir: SortDir, folded: readonly string[]) {
  const closed = new Set(folded)
  const cacheKey = JSON.stringify([sortBy, dir, [...closed].sort()])
  let cache = flats.get(source)
  const hit = cache?.get(cacheKey)
  if (hit) return hit
  const rank = new Int32Array(source.rows.length)
  if (sortBy) sortOrder(source, sortBy, dir).forEach((row, i) => { rank[row] = i })
  const arranged = (key: string) => sortBy ? [...children.get(key) ?? []].sort((a, b) => rank[a]! - rank[b]!) : children.get(key) ?? []
  const places: Place[] = []
  const stack = [{ rows: arranged(""), next: 0, level: 0 }]
  while (stack.length > 0) {
    const frame = stack[stack.length - 1]!
    if (frame.next === frame.rows.length) { stack.pop(); continue }
    const at = frame.rows[frame.next++]!
    const row = source.rows[at]!
    const parent = children.has(row.key)
    const fold = !parent ? row.unloaded ? "closed" : "" : closed.has(row.key) ? "closed" : "open"
    places.push({ at, level: frame.level, fold })
    if (fold === "open") stack.push({ rows: arranged(row.key), next: 0, level: row.heading === undefined ? frame.level + 1 : frame.level })
  }
  const flat = { places, count: source.rows.reduce((n, r) => n + (r.heading === undefined ? 1 : 0), 0) }
  if (!cache || cache.size > 32) flats.set(source, cache = new Map())
  cache.set(cacheKey, flat)
  return flat
}

type Exact = { units: bigint; scale: number }

function exact(value: string | number): Exact {
  const text = String(value).trim().replace("−", "-")
  if (!decimal.test(text)) throw TypeError("Totals need plain decimal values, not " + text)
  const [whole, part = ""] = text.split(".")
  return { units: BigInt(whole + part), scale: part.length }
}

function plus(a: Exact, b: Exact): Exact {
  const scale = Math.max(a.scale, b.scale)
  return { units: a.units * 10n ** BigInt(scale - a.scale) + b.units * 10n ** BigInt(scale - b.scale), scale }
}

const times = (a: Exact, b: Exact): Exact => ({ units: a.units * b.units, scale: a.scale + b.scale })

function plain({ units, scale }: Exact) {
  const digits = (units < 0n ? -units : units).toString().padStart(scale + 1, "0")
  const part = scale ? digits.slice(-scale).replace(/0+$/, "") : ""
  return (units < 0n ? "-" : "") + digits.slice(0, digits.length - scale) + (part ? "." + part : "")
}

const sums = new WeakMap<GridSource, Map<string, Record<string, string | null>>>()

function rollUp(source: GridSource) {
  const hit = sums.get(source)
  if (hit) return hit
  const columns = source.columns.filter(c => c.total === "sum")
  const children = family(source) ?? new Map([["", source.rows.map((_, i) => i)]])
  const totals = new Map<string, Record<string, string | null>>()
  const downward: string[] = [""]
  for (let i = 0; i < downward.length; i++)
    for (const at of children.get(downward[i]!) ?? []) if (children.has(source.rows[at]!.key)) downward.push(source.rows[at]!.key)
  for (const key of columns.length > 0 ? downward.reverse() : []) {
    totals.set(key, Object.fromEntries(columns.map(column => {
      let sum: Exact | null = { units: 0n, scale: 0 }
      for (const at of children.get(key) ?? []) {
        const row = source.rows[at]!
        const given = raw(row.values[column.id])
        const value: string | number | null = given === null || given === "" ? totals.get(row.key)?.[column.id] ?? null : given
        sum = sum === null || value === null ? null : plus(sum, exact(value))
      }
      return [column.id, sum === null ? null : plain(sum)]
    })))
  }
  sums.set(source, totals)
  return totals
}

export function gridData(source: GridSource, options: GridOptions): GridData {
  checkSource(source)
  if (!Number.isInteger(options.limit) || options.limit < 1) throw RangeError("Grid limit must be a positive whole number")
  const from = options.start ?? 0
  if (!Number.isInteger(from) || from < 0) throw RangeError("Grid start must be a whole number")
  const sortBy = options.sortBy ?? ""
  const sortDir = options.sortDir ?? "asc"
  if (sortDir !== "asc" && sortDir !== "desc") throw TypeError("Grid sort direction is asc or desc")
  if (sortBy && source.columns.find(c => c.id === sortBy)?.sortable === false) throw TypeError("Grid column " + sortBy + " is not sortable")
  const fit = options.fit ?? "row"
  const movable = options.movable ?? false
  if (movable && sortBy) throw TypeError("Rows keep their own order while they can be moved")
  const columns = source.columns.map(c => ({
    id: c.id, label: c.label, note: c.note ?? "", kind: c.kind, width: c.width ?? widths[c.kind], numeric: numericKinds.has(c.kind),
    sortable: c.sortable !== false && !movable, sort: c.id === sortBy ? sortDir : "" as "" | SortDir, press: c.press ?? false,
  }))
  const children = family(source)
  const flat = children ? flatten(source, children, sortBy, sortDir, options.folded ?? []) : undefined
  const order = sortBy && !flat ? sortOrder(source, sortBy, sortDir) : undefined
  const count = flat ? flat.places.length : source.rows.length
  if (fit === "content" && count > contentRows) throw RangeError("Rows that fit their content stop at " + contentRows)
  const part = options.part ?? { kind: options.loading ? "loading" : "ready" }
  if (options.part && options.loading) throw TypeError("Give a grid one state")
  if ("text" in part && !part.text.trim()) throw TypeError("A grid that shows no rows says why")
  const state = part.kind === "ready" && count === 0 ? "empty" : part.kind
  const start = Math.min(from, Math.max(0, count - options.limit))
  const end = state === "ready" ? Math.min(count, start + options.limit) : start
  const totals = rollUp(source)
  const line = (row: GridSourceRow, level: number, fold: Place["fold"], moves: boolean): GridRow => {
    const group = row.heading !== undefined
    const own = totals.get(row.key)
    const cells = group ? [] : source.columns.map(c => {
      const given = row.values[c.id]
      return cell(c, own && c.total === "sum" && raw(given) === null ? own[c.id] : given)
    })
    return { key: row.key, kind: group ? "group" : "data", cells, note: row.note ?? "", tag: row.tag ?? "",
      label: group ? row.heading! : cells.map((c, j) => columns[j]!.label + ": " + (c.full || "—") + (c.note ? ", " + c.note : "")).join(", "),
      level, fold, lit: row.lit ?? false, movable: moves && !row.fixed && !group }
  }
  const rows = Array.from({ length: end - start }, (_, i) => {
    const place = flat?.places[start + i]
    return line(source.rows[place ? place.at : order ? order[start + i]! : start + i]!, place?.level ?? 0, place?.fold ?? "", movable)
  })
  const foot = (state === "ready" ? source.foot ?? [] : []).map(r => line(r, 0, "", false))
  if (options.total !== undefined && state === "ready") {
    const label = source.columns[0]!
    const sum = totals.get("")
    if (!sum || label.total) throw TypeError("A total row needs a label column and a column with totals")
    foot.push(line({ key: "@total", values: { ...Object.fromEntries(source.columns.map(c => [c.id, { value: null, text: "", editor: "" as const }])), ...sum, [label.id]: { value: options.total, text: options.total, ref: "", editor: "" as const } } }, 0, "", false))
  }
  return { state, text: "text" in part ? part.text : "", retry: part.kind === "error" && part.retry, columns, rows, foot, total: flat ? flat.count : count, shown: rows.reduce((n, r) => n + (r.kind === "data" ? 1 : 0), 0),
    start, extent: options.start === undefined ? rows.length : count, hasMore: state === "ready" && end < count, sortBy, sortDir,
    width: columns.reduce((a, c) => a + c.width, 0), fit, pin: options.pin ?? columns[0]!.width <= 260, 
    tree: !!children && source.rows.some(r => r.heading === undefined && (children.has(r.key) || r.unloaded)),
    movable, row: options.row ?? "", column: options.column ?? "" }
}

export type BillLine = { key: string; parent?: string; item: string; note?: string; quantity: string | number; unit: string; cost?: string | number | null }
export type BillLabels = { item: string; each: string; needed: string; price: string; cost: string }

export function billOfMaterials(lines: readonly BillLine[], currency: string, labels: BillLabels): GridSource {
  const byKey = new Map(lines.map(line => [line.key, line]))
  if (byKey.size !== lines.length) throw TypeError("Grid rows need unique keys")
  const parents = new Set(lines.map(line => line.parent))
  const needed = new Map<string, Exact>()
  function need(line: BillLine, below: ReadonlySet<string>): Exact {
    const known = needed.get(line.key)
    if (known) return known
    if (below.has(line.key)) throw TypeError("Grid rows form a loop at " + line.key)
    const parent = line.parent === undefined ? undefined : byKey.get(line.parent)
    if (line.parent !== undefined && !parent) throw TypeError("Unknown parent row " + line.parent)
    const total = parent ? times(need(parent, new Set([...below, line.key])), exact(line.quantity)) : exact(line.quantity)
    needed.set(line.key, total)
    return total
  }
  const amount = (value: Exact | string | number, unit: string) => {
    const text = typeof value === "object" ? plain(value) : String(value)
    return { value: text, text: groupedText(text, undefined) + " " + unit }
  }
  const quantity = { kind: "quantity", unit: "unit", sortable: false } as const
  return {
    columns: [{ id: "item", label: labels.item, kind: "text", width: 260 }, { id: "each", label: labels.each, ...quantity },
      { id: "needed", label: labels.needed, ...quantity }, { id: "price", label: labels.price, kind: "currency", currency },
      { id: "cost", label: labels.cost, kind: "currency", currency, total: "sum" }],
    rows: lines.map(line => {
      const total = need(line, new Set())
      const leaf = !parents.has(line.key)
      const price = leaf ? line.cost ?? null : null
      return { key: line.key, ...line.parent === undefined ? {} : { parent: line.parent }, values: {
        item: { value: line.item, note: line.note ?? "" }, each: amount(line.quantity, line.unit), needed: amount(total, line.unit),
        price, cost: price === null ? null : plain(times(total, exact(price))) } }
    }),
  }
}

export function moveRow<T extends { key: string }>(rows: readonly T[], key: string, before: string): T[] {
  const moved = rows.find(r => r.key === key)
  if (!moved || key === before) return [...rows]
  const rest = rows.filter(r => r !== moved)
  const at = before === "" ? rest.length : rest.findIndex(r => r.key === before)
  if (at < 0) throw TypeError("Unknown row " + before)
  return [...rest.slice(0, at), moved, ...rest.slice(at)]
}

export function nextSort(current: Pick<GridData, "sortBy" | "sortDir">, column: string): { sortBy: string; sortDir: SortDir } {
  return current.sortBy === column ? { sortBy: column, sortDir: current.sortDir === "asc" ? "desc" : "asc" } : { sortBy: column, sortDir: "asc" }
}
