import { viewWidget, type ViewWidget } from "./view-widgets.ts"
import { mixedCurrencies } from "./view-sources.ts"
import { formatDate, formatMoney, formatNumber, signedText } from "./record-model.ts"

type Field = {
  id: string; label: string; type: string; value: string; display: string; missing: boolean; technical: boolean
  source: { kind: string; field: string }; currency?: string
}
type Row = { key: string; fields: Field[] }
export type PageWidget = { page: string; widget: ViewWidget }
export type ChartPoint = { id: string; label: string; value: number; display: string; tone: string; share: number }
export type SurfaceKind = ViewWidget["kind"] | "table"
type Metric = { id: string; label: string; value: string; tone: string }
type Entry = { key: string; title: string; subtitle: string; when: string; image: string; offset: number; span: number }
type Group = { id: string; label: string; entries: Entry[] }
export type ViewSurface = {
  id: string; kind: SurfaceKind; title: string; axis: string; chartKind: string; valueLabel: string; partial: boolean
  metrics: Metric[]; points: ChartPoint[]; columns: { id: string; label: string; numeric: boolean }[]
  records: { key: string; cells: { id: string; display: string; numeric: boolean; missing: boolean }[] }[]
  groups: Group[]
}

const record = (v: unknown): v is Record<string, unknown> => !!v && typeof v === "object" && !Array.isArray(v)
const numericKinds = ["int", "decimal", "quantity"]
const aggregateKinds = ["count", "sum", "avg", "min", "max"]
const numeric = (f: Field) => numericKinds.includes(f.type)
const aggregate = (f: Field) => aggregateKinds.includes(f.source.kind)
const day = 86_400_000

export function pageWidgets(profile: unknown, view: string): PageWidget[] {
  if (!record(profile) || profile.viewPages === undefined) return []
  if (!Array.isArray(profile.viewPages) || profile.viewPages.length > 24) throw Error("Invalid report catalog")
  return profile.viewPages.flatMap(page => {
    if (!record(page) || typeof page.title !== "string" || !page.title.trim() || !Array.isArray(page.widgets))
      throw Error("Invalid report catalog")
    return page.widgets.map(viewWidget).filter(widget => widget.view === view).map(widget => ({ page: page.title as string, widget }))
  })
}

export function viewShape(rows: readonly Row[]) {
  const fields = rows[0]?.fields ?? []
  if (fields.length && fields.every(aggregate)) return "aggregate"
  return fields.some(aggregate) ? "grouped" : "rows"
}

function surface(id: string, kind: SurfaceKind, title: string, partial: boolean): ViewSurface {
  return { id, kind, title, axis: "", chartKind: "", valueLabel: "", partial, metrics: [], points: [], columns: [], records: [], groups: [] }
}

function cell(row: Row, id: string | undefined) {
  return id === undefined ? undefined : row.fields.find(f => f.id === id)
}

const mixed = (f: Field) => f.currency === "" && aggregate(f)

function shown(f: Field | undefined) {
  return !f || f.missing ? "" : f.display || f.value
}

function sum(values: string[]) {
  const scale = Math.max(0, ...values.map(v => v.split(".")[1]?.length ?? 0))
  const units = values.reduce((total, v) => {
    const [whole, fraction = ""] = v.replace(/^-/, "").split(".")
    const amount = BigInt(whole! + fraction.padEnd(scale, "0"))
    return total + (v.startsWith("-") ? -amount : amount)
  }, 0n)
  const digits = (units < 0n ? -units : units).toString().padStart(scale + 1, "0")
  return (units < 0n ? "-" : "") + (scale ? digits.slice(0, -scale) + "." + digits.slice(-scale) : digits)
}

function metricsOf(rows: readonly Row[], columns: readonly string[], locale: string): Metric[] {
  return columns.flatMap(id => {
    const fields = rows.map(row => cell(row, id)).filter((f): f is Field => !!f)
    const first = fields[0]
    if (!first) return []
    const present = fields.filter(f => !f.missing)
    if (rows.length === 1) return [{ id, label: first.label, value: shown(first) || "—", tone: "neutral" }]
    if (present.some(f => f.currency === "")) return [{ id, label: first.label, value: mixedCurrencies, tone: "neutral" }]
    const currencies = [...new Set(present.map(f => f.currency ?? ""))].sort()
    if (!currencies.length) return [{ id, label: first.label, value: "—", tone: "neutral" }]
    return currencies.map(currency => {
      const total = sum(present.filter(f => (f.currency ?? "") === currency).map(f => f.value)), plain = first.type === "int"
      return { id: currencies.length > 1 ? id + "-" + currency : id, label: currency && (plain || currencies.length > 1) ? first.label + " · " + currency : first.label,
        value: signedText(currency && !plain ? formatMoney(total, currency) : formatNumber(total), locale), tone: "neutral" }
    })
  })
}

function pointsOf(rows: readonly Row[], label: string, value: string, kind: string): ChartPoint[] {
  const points = rows.flatMap(row => {
    const amount = cell(row, value)
    const number = amount && !amount.missing && !mixed(amount) ? Number(amount.value) : NaN
    if (!Number.isFinite(number)) return []
    const tone = kind === "waterfall" ? (number < 0 ? "rose" : "emerald") : "indigo"
    return [{ id: row.key, label: shown(cell(row, label)) || "—", value: number, display: shown(amount), tone, share: 0, currency: amount?.currency ?? "" }]
  })
  const peaks = new Map<string, number>()
  for (const p of points) peaks.set(p.currency, Math.max(peaks.get(p.currency) ?? 0, Math.abs(p.value)))
  return points.map(({ currency, ...p }) => ({ p, peak: peaks.get(currency)! })).map(({ p, peak }) => ({ ...p, share: peak ? Math.round(Math.abs(p.value) / peak * 100) : 0 }))
}

function moment(f: Field | undefined) {
  if (!f || f.missing) return NaN
  return Date.parse(f.type === "date" ? f.value + "T00:00:00Z" : f.value)
}

function schedule(rows: readonly Row[], widget: Extract<ViewWidget, { start: string }>, title: string): Group[] {
  const items = rows.map(row => {
    const start = cell(row, widget.start), end = cell(row, widget.end), group = cell(row, widget.group)
    const from = moment(start), until = moment(end)
    return { row, start, end, group, from, until: Number.isFinite(until) && until >= from ? until : from + (start?.type === "date" ? day : 0) }
  }).filter(item => Number.isFinite(item.from)).sort((a, b) => a.from - b.from)
  const low = Math.min(...items.map(i => i.from)), high = Math.max(...items.map(i => i.until))
  const range = high - low
  const entry = (item: typeof items[number]): Entry => {
    const span = range > 0 ? Math.max(2, Math.round((item.until - item.from) / range * 100)) : 100
    return {
      key: item.row.key, title: shown(cell(item.row, widget.title)) || "—", subtitle: widget.kind === "roster" ? "" : shown(item.group),
      when: [shown(item.start), shown(item.end)].filter(Boolean).join(" – "), image: "",
      offset: range > 0 ? Math.min(100 - span, Math.round((item.from - low) / range * 100)) : 0, span,
    }
  }
  const lanes = new Map<string, Group>()
  for (const item of items) {
    const id = widget.kind === "calendar" ? new Date(item.from).toISOString().slice(0, 10) : widget.group ? shown(item.group) : ""
    const label = widget.kind === "calendar" ? formatDate(id) : id || title
    const lane = lanes.get(id) ?? { id: id || "all", label, entries: [] }
    lane.entries.push(entry(item))
    lanes.set(id, lane)
  }
  return [...lanes.values()]
}

const safeImage = (value: string) => /^https:\/\/[^\s"'<>]+$/.test(value) || /^\/(?!\/)[^\s"'<>]*$/.test(value) ? value : ""

function fromWidget({ page, widget }: PageWidget, index: number, rows: readonly Row[], partial: boolean, locale: string): ViewSurface {
  const id = widget.kind + "-" + index
  if (widget.kind === "metrics") return { ...surface(id, "metrics", page, partial), metrics: metricsOf(rows, widget.columns, locale) }
  if (widget.kind === "chart") {
    const chartKind = widget.chartKind ?? "bar"
    const valueLabel = rows[0] ? cell(rows[0], widget.value)?.label ?? "" : ""
    return { ...surface(id, "chart", page, partial), chartKind, valueLabel, points: pointsOf(rows, widget.label, widget.value, chartKind) }
  }
  if (widget.kind === "gallery") return { ...surface(id, "gallery", page, false), groups: [{ id: "all", label: page, entries: rows.map(row => ({
    key: row.key, title: shown(cell(row, widget.title)) || "—", subtitle: shown(cell(row, widget.subtitle)), when: "",
    image: safeImage(shown(cell(row, widget.image))), offset: 0, span: 100 })) }] }
  return { ...surface(id, widget.kind, page, false), groups: schedule(rows, widget, page) }
}

function table(rows: readonly Row[]): ViewSurface {
  const columns = (rows[0]?.fields ?? []).filter(f => !f.technical).map(f => ({ id: f.id, label: f.label, numeric: numeric(f) }))
  return { ...surface("table", "table", "", false), columns, records: rows.map(row => ({ key: row.key,
    cells: columns.map(c => { const f = cell(row, c.id); return { id: c.id, display: shown(f), numeric: c.numeric, missing: !f || f.missing } }) })) }
}

export function viewSurfaces(rows: readonly Row[], widgets: readonly PageWidget[], partial: boolean, locale = "en"): ViewSurface[] {
  const shape = viewShape(rows)
  const listed = (s: ViewSurface) => s.kind !== "metrics" && s.kind !== "chart"
  if (widgets.length) {
    const surfaces = widgets.map((w, i) => fromWidget(w, i, rows, partial, locale))
    return surfaces.some(listed) || shape === "aggregate" ? surfaces : [...surfaces, table(rows)]
  }
  const fields = rows[0]?.fields ?? []
  if (shape === "aggregate" && rows.length <= 1)
    return [{ ...surface("metrics", "metrics", "", partial), metrics: metricsOf(rows, fields.map(f => f.id), locale) }]
  if (shape === "grouped") {
    const labels = fields.filter(f => !f.technical && !numeric(f))
    const values = fields.filter(numeric)
    if (labels.length === 1 && values.length === 1) {
      const [label, value] = [labels[0]!, values[0]!]
      return [{ ...surface("chart", "chart", value.label, partial), axis: label.label, chartKind: "bar", valueLabel: value.label,
        points: pointsOf(rows, label.id, value.id, "bar") }, table(rows)]
    }
  }
  return [table(rows)]
}
