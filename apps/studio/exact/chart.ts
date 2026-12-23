import { listed } from "./record-model.ts"

export type ChartKind = "bar" | "grouped" | "stacked" | "line" | "area"
export type PlotKind = "scatter" | "range" | "waterfall"
export type ValueStyle = "number" | "currency" | "quantity" | "percent"
export type ValueFormat = { style: ValueStyle; currency?: string; unit?: string; digits?: number }
export type ChartInput = {
  kind: ChartKind
  format: ValueFormat
  series: readonly { id: string; label: string; tone?: string; hollow?: boolean; joins?: string }[]
  points: readonly { id: string; label: string; values: readonly (number | null)[] }[]
  totals?: boolean
  now?: number
  at?: number
  loading?: boolean
  formatter?: (value: number) => string
}
export type MarkShape = "dot" | "square" | "diamond" | "line"
type PlotSeries = { id: string; label: string; tone?: string; hollow?: boolean; shape?: MarkShape }
export type ScatterInput = {
  kind: "scatter"
  series: readonly PlotSeries[]
  axes: readonly [PlotAxis, PlotAxis]
  points: readonly { id: string; label: string; series: string; at: readonly [number, number]; shown?: readonly [string, string]; picked?: boolean }[]
  loading?: boolean
}
export type PlotAxis = { label: string; format: ValueFormat; whole?: boolean }
export type RangeInput = {
  kind: "range"
  format: ValueFormat
  series: readonly Omit<PlotSeries, "hollow">[]
  points: readonly { id: string; label: string; values: readonly (number | null)[]; low: number | null; high: number | null }[]
  at?: number
  loading?: boolean
}
type WaterfallBar = { id: string; label: string; value: number }
export type WaterfallInput = {
  kind: "waterfall"
  format: ValueFormat
  digits: number
  start?: WaterfallBar
  steps: readonly WaterfallBar[]
  end: WaterfallBar
  tones: readonly [up: string, down: string]
  loading?: boolean
}
export type ChartMark = { id: string; tone: string; hollow: boolean; shape: MarkShape; series: number; picked: boolean; x: number; y: number }
export type ChartColumn = { value: number; label: string; x: number }
export type ChartBand = { id: string; present: boolean; y: number; h: number; shown: string }
export type ChartValue = {
  id: string; series: string; tone: string; value: number; base: number; shown: string; present: boolean; lone: boolean; top: boolean; hollow: boolean
  x: number; w: number; y: number; h: number; cap: number; foot: number; edge: string; turn: number; drop: number
}
export type ChartPoint = { id: string; label: string; total: string; values: ChartValue[] }
export type ChartTick = { value: number; label: string; y: number; zero: boolean }
export type ChartSeries = { id: string; label: string; tone: string; hollow: boolean; shape: MarkShape; under: string; steep: string; over: string; area: string }
export type ChartData = {
  kind: ChartKind | PlotKind; state: "ready" | "loading" | "empty"; unit: string; summary: string
  low: number; high: number; gutter: number; everyWide: number; everyMid: number; everyNarrow: number; lined: boolean; group: string
  series: ChartSeries[]; points: ChartPoint[]; ticks: ChartTick[]
  axes: { id: string; label: string }[]; marks: ChartMark[]; columns: ChartColumn[]; bands: ChartBand[]; now: number; at: number; cut: string
}
export type Scale = { low: number; high: number; step: number; values: number[] }

export const seriesTones = ["indigo", "violet", "sky", "gold", "neutral", "remainder"] as const
export const chartTones = ["indigo", "amber", "emerald", "violet", "rose", "sky", "gold", "neutral", "remainder"] as const
const kinds: readonly ChartKind[] = ["bar", "grouped", "stacked", "line", "area"]
const styles: readonly ValueStyle[] = ["number", "currency", "quantity", "percent"]

const exact = (value: number) => Number(value.toPrecision(12))

function niceStep(raw: number) {
  const power = 10 ** Math.floor(Math.log10(raw))
  const fraction = raw / power
  const nice = fraction <= 1 ? 1 : fraction <= 2 ? 2 : fraction <= 2.5 ? 2.5 : fraction <= 5 ? 5 : 10
  return exact(nice * power)
}

export function niceScale(min: number, max: number, count = 5, zero = true): Scale {
  if (!Number.isFinite(min) || !Number.isFinite(max) || min > max) throw RangeError("Chart range must be finite and ordered")
  if (!Number.isInteger(count) || count < 2) throw RangeError("Chart tick count must be at least 2")
  let lo = zero ? Math.min(min, 0) : min
  let hi = zero ? Math.max(max, 0) : max
  if (lo === hi) {
    const pad = lo === 0 ? 1 : Math.abs(lo) / 10
    if (!zero || lo !== 0) lo = zero && lo >= 0 ? 0 : lo - pad
    hi = zero && hi <= 0 && lo < 0 ? 0 : hi + pad
  }
  const step = niceStep((hi - lo) / (count - 1))
  const first = Math.floor(exact(lo / step)), last = Math.ceil(exact(hi / step))
  const values = Array.from({ length: last - first + 1 }, (_, i) => exact((first + i) * step))
  return { low: values[0]!, high: values[values.length - 1]!, step, values }
}

function grouped(digits: string) {
  return digits.replace(/\B(?=(\d{3})+(?!\d))/g, ",")
}

function plain(value: number, digits: number) {
  const fixed = Math.abs(value).toFixed(digits)
  const [whole, part] = fixed.split(".")
  const negative = value < 0 && Number(fixed) !== 0
  return (negative ? "−" : "") + grouped(whole!) + (part ? "." + part : "")
}

function digitsFor(value: number, format: ValueFormat) {
  if (format.digits !== undefined) return format.digits
  if (format.style === "currency") return 2
  return Number.isInteger(value) ? 0 : Math.abs(value) >= 100 ? 1 : 2
}

export function checkFormat(format: ValueFormat) {
  if (!styles.includes(format.style)) throw TypeError("Unknown value style " + format.style)
  if (format.style === "currency" && !/^[A-Z]{3}$/.test(format.currency ?? "")) throw TypeError("A currency format needs an ISO currency code")
  if (format.style === "quantity" && !format.unit?.trim()) throw TypeError("A quantity format needs a unit")
  if (format.digits !== undefined && (!Number.isInteger(format.digits) || format.digits < 0 || format.digits > 6))
    throw RangeError("Format digits must be 0 to 6")
}

export function unitLabel(format: ValueFormat) {
  return format.style === "currency" ? format.currency! : format.style === "quantity" ? format.unit!.trim()
    : format.style === "percent" ? "%" : format.unit?.trim() ?? ""
}

export function formatValue(value: number, format: ValueFormat) {
  if (!Number.isFinite(value)) throw RangeError("Chart values must be finite")
  const text = plain(value, digitsFor(value, format))
  if (format.style === "percent") return text + "%"
  const unit = unitLabel(format)
  return unit ? text + " " + unit : text
}

const magnitudes = [[1e12, "T"], [1e9, "B"], [1e6, "M"], [1e3, "K"]] as const

export function formatTick(value: number, step: number, format: ValueFormat, reach = Math.abs(value)) {
  if (value === 0) return format.style === "percent" ? "0%" : "0"
  const [size, suffix] = magnitudes.find(([size]) => reach >= size) ?? [1, ""]
  const scaled = exact(value / size)
  const unit = exact(step / size)
  const digits = Array.from({ length: 13 }, (_, d) => d).find(d => Number(unit.toFixed(d)) === unit) ?? 12
  return plain(scaled, Number.isInteger(scaled) ? 0 : digits) + suffix + (format.style === "percent" ? "%" : "")
}

const textWidth = (text: string, em: number) => Math.ceil([...text].length * em)
const least = (xs: readonly number[]) => xs.reduce((a, x) => x < a ? x : a, Infinity)
const most = (xs: readonly number[]) => xs.reduce((a, x) => x > a ? x : a, -Infinity)

function stacks(points: ChartInput["points"]) {
  return points.map(point => {
    let up = 0, down = 0
    const values = point.values.map(v => {
      if (v === null) return { value: 0, base: 0, present: false }
      const base = v >= 0 ? up : down
      if (v >= 0) up = exact(up + v); else down = exact(down + v)
      return { value: v, base, present: true }
    })
    const tops = values.map((v, i) => v.present && !values.slice(i + 1).some(o => o.present && o.value !== 0 && (o.value >= 0) === (v.value >= 0)))
    return { values, tops, up, down }
  })
}

function seriesOf(input: readonly PlotSeries[]): ChartSeries[] {
  const ids = new Set<string>()
  if (input.length > 8) throw RangeError("A chart shows at most 8 series")
  return input.map((s, i) => {
    if (!s.id || ids.has(s.id)) throw TypeError("Chart series need unique ids")
    ids.add(s.id)
    const tone = s.tone ?? seriesTones[i % seriesTones.length]!
    if (!(chartTones as readonly string[]).includes(tone)) throw TypeError("Unknown chart tone " + tone)
    return { id: s.id, label: s.label, tone, hollow: s.hollow ?? (s.tone === undefined && i >= seriesTones.length), shape: s.shape ?? "dot", under: "", steep: "", over: "", area: "" }
  })
}

function uniquePoints(points: readonly { id: string }[]) {
  if (points.some(p => !p.id) || new Set(points.map(p => p.id)).size !== points.length) throw TypeError("Chart points need unique ids")
}

const flatShape = { x: 0, w: 100, h: 0, cap: 0, foot: 0, edge: "0", turn: 0, drop: 0, base: 0, lone: false, top: true }

function wholeScale(min: number, max: number): Scale {
  const scale = niceScale(min, max)
  if (Number.isInteger(scale.step)) return scale
  const step = scale.step < 1 ? 1 : 5, first = Math.floor(scale.low / step)
  const values = Array.from({ length: Math.ceil(max / step) - first + 1 }, (_, i) => (first + i) * step)
  return { low: values[0]!, high: values[values.length - 1]!, step, values }
}

function pointAt(at: number | undefined, count: number) {
  if (at !== undefined && at !== -1 && !(Number.isInteger(at) && at >= 0 && at < count)) throw RangeError("The point to start on must be in the chart")
  return at ?? -1
}

function scatterData(input: ScatterInput): ChartData {
  const series = seriesOf(input.series)
  uniquePoints(input.points)
  for (const axis of input.axes) checkFormat(axis.format)
  if (input.points.some(p => p.at.some(v => !Number.isFinite(v)))) throw RangeError("Chart values must be finite")
  if (input.points.some(p => !series.some(s => s.id === p.series))) throw TypeError("Each chart mark needs a series")
  const state = input.loading ? "loading" : input.points.length ? "ready" : "empty"
  const sorted = state === "loading" ? [] : [...input.points].sort((a, b) => a.at[0] - b.at[0] || a.at[1] - b.at[1])
  const span = (axis: 0 | 1) => {
    const values = sorted.map(p => p.at[axis])
    if (!values.length) return niceScale(0, 1)
    return input.axes[axis].whole ? wholeScale(Math.min(0, least(values)), Math.max(1, most(values))) : niceScale(least(values), most(values), 5, false)
  }
  const across = span(0), up = span(1)
  const part = (value: number, scale: Scale) => exact((value - scale.low) / (scale.high - scale.low) * 100)
  const tick = (value: number, scale: Scale, axis: 0 | 1) => state !== "ready" ? "" : formatTick(value, scale.step, input.axes[axis].format, Math.max(Math.abs(scale.low), Math.abs(scale.high)))
  const ticks = up.values.map(value => ({ value, y: exact(100 - part(value, up)), zero: value === up.low, label: tick(value, up, 1) }))
  const shown = (p: ScatterInput["points"][number], axis: 0 | 1) => p.shown?.[axis] ?? formatValue(p.at[axis], input.axes[axis].format)
  const tone = (id: string) => series.find(s => s.id === id)!
  const points = sorted.map(p => ({ id: p.id, label: p.label, total: "", values: input.axes.map((axis, i) => ({
    ...flatShape, id: String(i), series: axis.label, tone: tone(p.series).tone, hollow: tone(p.series).hollow, value: p.at[i as 0 | 1], shown: shown(p, i as 0 | 1), present: true,
    y: exact(100 - part(p.at[1], up)) })) }))
  return {
    kind: "scatter", state, unit: "", lined: false, group: "", series, points, ticks, bands: [], now: -1, at: -1, cut: "",
    summary: listed(input.axes.map(axis => axis.label)), low: up.low, high: up.high,
    gutter: Math.max(28, most(ticks.map(t => textWidth(t.label, 6.6))) + 10), everyWide: 1, everyMid: 1, everyNarrow: 1,
    axes: input.axes.map((axis, i) => ({ id: String(i), label: axis.label })),
    columns: across.values.map(value => ({ value, x: part(value, across), label: tick(value, across, 0) })),
    marks: sorted.map(p => ({ id: p.id, tone: tone(p.series).tone,
      hollow: tone(p.series).hollow, shape: tone(p.series).shape, series: series.findIndex(s => s.id === p.series), picked: p.picked === true, x: part(p.at[0], across), y: exact(100 - part(p.at[1], up)) })),
  }
}

function rangeData(input: RangeInput): ChartData {
  const series = seriesOf(input.series)
  checkFormat(input.format)
  uniquePoints(input.points)
  for (const p of input.points) {
    if (p.values.length !== series.length || !series.length) throw TypeError("Each chart point needs one value per series")
    if ([...p.values, p.low, p.high].some(v => v !== null && !Number.isFinite(v))) throw RangeError("Chart values must be finite")
    const value = p.values[0] ?? null
    if ((p.low === null) !== (p.high === null) || (p.low !== null && p.high !== null && (p.low > p.high || (value !== null && (value < p.low || value > p.high)))))
      throw RangeError("A range needs its value between its low and high")
  }
  const all = input.points.flatMap(p => [...p.values, p.low, p.high].filter((v): v is number => v !== null))
  const state = input.loading ? "loading" : all.length ? "ready" : "empty"
  const scale = state === "ready" ? niceScale(least(all), most(all), 5, true) : niceScale(0, 1, 5)
  const at = (value: number) => exact((scale.high - value) / (scale.high - scale.low) * 100)
  const show = (value: number) => formatValue(value, input.format)
  const kept = state === "loading" ? [] : input.points
  const points = kept.map((p, i) => ({ id: p.id, label: p.label, total: "", values: p.values.map((v, s) => {
    const next = kept[i + 1]?.values[s] ?? null, y = at(v ?? 0), then = v === null || next === null ? y : at(next)
    return { ...flatShape, id: series[s]!.id, series: series[s]!.label, tone: series[s]!.tone, hollow: series[s]!.hollow, value: v ?? 0, present: v !== null, y,
      shown: v === null ? "—" : show(v), turn: Math.min(y, then), drop: exact(Math.abs(then - y)) }
  }) }))
  const ticks = scale.values.map(value => ({ value, y: at(value), zero: value === 0, label: state === "ready" ? formatTick(value, scale.step, input.format, Math.max(Math.abs(scale.low), Math.abs(scale.high))) : "" }))
  return {
    kind: "range", state, unit: unitLabel(input.format), lined: false, group: "", series, points, ticks, marks: [], columns: [], now: -1, at: state === "ready" ? pointAt(input.at, points.length) : -1, cut: "", axes: series.map(({ id, label }) => ({ id, label })),
    summary: state === "ready" ? listed([`${points[0]!.label} – ${points[points.length - 1]!.label}`, `${show(least(all))} – ${show(most(all))}`]) : "", low: scale.low, high: scale.high,
    gutter: Math.max(28, most(ticks.map(t => textWidth(t.label, 6.6))) + 10),
    ...labelSteps(points.length, Math.max(24, most(points.map(p => textWidth(p.label, 6.4))) + 8)),
    bands: kept.map(p => p.low === null || p.high === null ? { id: p.id, present: false, y: 0, h: 0, shown: "—" }
      : { id: p.id, present: true, y: at(p.high), h: exact(at(p.low) - at(p.high)), shown: show(p.low) + " – " + show(p.high) }),
  }
}

function waterfallData(input: WaterfallInput): ChartData {
  const bars = [...input.start ? [input.start] : [], ...input.steps, input.end]
  uniquePoints(bars)
  if (!Number.isInteger(input.digits) || input.digits < 0 || input.digits > 6 || bars.some(bar => !Number.isSafeInteger(bar.value))) throw RangeError("A waterfall needs whole amounts in the smallest unit")
  const size = 10 ** input.digits, format = { ...input.format, digits: input.format.digits ?? (bars.every(bar => bar.value % size === 0) ? 0 : input.digits) }
  checkFormat(format)
  if (input.steps.reduce((sum, step) => sum + step.value, input.start?.value ?? 0) !== input.end.value) throw RangeError("The steps must add up to the end")
  const series = seriesOf([{ id: "up", label: "Up", tone: input.tones[0] }, { id: "down", label: "Down", tone: input.tones[1] }, { id: "total", label: "Total", tone: "indigo" }])
  const state = input.loading ? "loading" : input.steps.length ? "ready" : "empty"
  let level = 0
  const spans = state !== "ready" ? [] : bars.map((bar, i) => {
    const total = i === bars.length - 1 || (i === 0 && !!input.start), from = total ? 0 : level
    level = from + bar.value
    return { bar, total, from: from / size, to: level / size }
  })
  const levels = spans.map(span => span.to), lowest = least(levels), highest = most(levels), short = !!input.start && state === "ready" && lowest > 0 && highest - lowest < highest / 2
  const all = spans.flatMap(span => [span.from, span.to])
  const scale = state !== "ready" ? niceScale(0, 1, 5) : short ? niceScale(Math.max(0, lowest - Math.max(highest - lowest, highest / 100)), highest, 5, false) : niceScale(least(all), most(all), 5, true)
  const at = (value: number) => exact((scale.high - value) / (scale.high - scale.low) * 100)
  const show = (value: number, signed: boolean) => (signed && value > 0 ? "+" : "") + formatValue(value, format)
  const points = spans.map(({ bar, total, from: start, to }) => ({ from: total && short ? scale.low : start, bar, total, to })).map(({ bar, total, from, to }) => ({ id: bar.id, label: bar.label, total: "", values: series.map(s => {
    const own = s.id === (total ? "total" : bar.value < 0 ? "down" : "up"), y = Math.min(at(from), at(to))
    return { ...flatShape, id: s.id, series: s.label, tone: s.tone, hollow: false, value: own ? bar.value / size : 0, base: own ? from : 0, present: own, y: own ? y : 0,
      h: own ? exact(Math.abs(at(from) - at(to))) : 0, cap: to >= from ? 3 : 0, foot: to >= from ? 0 : 3, shown: own ? show(bar.value / size, !total || !input.start) : "—" }
  }) }))
  const ticks = scale.values.map(value => ({ value, y: at(value), zero: value === 0, label: state === "ready" ? formatTick(value, scale.step, format, Math.max(Math.abs(scale.low), Math.abs(scale.high))) : "" }))
  return {
    kind: "waterfall", state, unit: unitLabel(format), lined: false, group: "56px", series, points, ticks, marks: [], columns: [], bands: [], now: -1, at: -1, cut: short ? formatTick(scale.low, scale.step, format, Math.max(Math.abs(scale.low), Math.abs(scale.high))) : "", axes: series.map(({ id, label }) => ({ id, label })),
    summary: listed(spans.map(({ bar, total }) => bar.label + " " + show(bar.value / size, !total || !input.start))), low: scale.low, high: scale.high,
    gutter: Math.max(28, most(ticks.map(t => textWidth(t.label, 6.6))) + 10), ...labelSteps(points.length, Math.max(24, most(points.map(p => textWidth(p.label, 6.4))) + 8)),
  }
}

export function chartData(input: ChartInput | ScatterInput | RangeInput | WaterfallInput): ChartData {
  return input.kind === "waterfall" ? waterfallData(input) : input.kind === "scatter" ? scatterData(input) : input.kind === "range" ? rangeData(input) : barData(input)
}

function barData(input: ChartInput): ChartData {
  if (!kinds.includes(input.kind)) throw TypeError("Unknown chart kind " + input.kind)
  checkFormat(input.format)
  if (input.format.style === "currency" && input.format.digits === undefined && input.points.every(p => p.values.every(v => v === null || Number.isInteger(v))))
    input = { ...input, format: { ...input.format, digits: 0 } }
  const series = seriesOf(input.series)
  const pointIds = new Set<string>()
  for (const p of input.points) {
    if (!p.id || pointIds.has(p.id)) throw TypeError("Chart points need unique ids")
    pointIds.add(p.id)
    if (p.values.length !== series.length) throw TypeError("Each chart point needs one value per series")
    for (const v of p.values) if (v !== null && !Number.isFinite(v)) throw RangeError("Chart values must be finite")
  }
  const stacked = input.kind === "stacked"
  const layered = stacks(input.points)
  const present = input.points.flatMap(p => p.values.filter((v): v is number => v !== null))
  const state = input.loading ? "loading" : present.length === 0 ? "empty" : "ready"
  const format = input.format
  const show = input.formatter ?? ((value: number) => formatValue(value, format))
  const unit = input.formatter ? "" : unitLabel(format)
  const zero = input.kind !== "line"
  const scale = state !== "ready" ? niceScale(0, 1, 5) : stacked
    ? niceScale(least(layered.map(l => l.down)), most(layered.map(l => l.up)), 5, true)
    : niceScale(least(present), most(present), 5, zero)
  const reach = Math.max(Math.abs(scale.low), Math.abs(scale.high))
  const lined = input.kind === "line" || input.kind === "area"
  const groups = stacked || lined ? 1 : series.length
  const level = Math.min(scale.high, Math.max(scale.low, 0))
  const at = (value: number) => exact(Math.min(100, Math.max(0, (scale.high - value) / (scale.high - scale.low) * 100)))
  const ticks = scale.values.map(value => ({ value, y: at(value), zero: value === level, label: state !== "ready" ? "" : input.formatter ? show(value) : formatTick(value, scale.step, format, reach) }))
  const points = state === "loading" ? [] : input.points.map((p, i) => {
    const layer = layered[i]!
    const values = p.values.map((v, s) => {
      const value = v ?? 0, base = stacked ? layer.values[s]!.base : 0, top = stacked ? layer.tops[s]! : v !== null
      const from = at(stacked ? base : level), to = at(stacked ? base + value : value)
      return {
        id: series[s]!.id, series: series[s]!.label, tone: series[s]!.tone, hollow: series[s]!.hollow, value, base, present: v !== null,
        lone: lined && v !== null && (input.points[i - 1]?.values[s] ?? null) === null && (input.points[i + 1]?.values[s] ?? null) === null,
        shown: v === null ? "—" : show(v), top, ...barShape(groups, stacked ? 0 : s, Math.min(from, to), Math.abs(from - to), value >= 0, top, series[s]!.hollow, stacked && base !== 0),
      }
    })
    const sum = p.values.reduce<number>((a, v) => exact(a + (v ?? 0)), 0)
    return { id: p.id, label: p.label, total: input.totals !== false && series.length > 1 && values.some(v => v.present) ? show(sum) : "", values }
  })
  const joined = input.series.map(({ joins }) => {
    const from = series.findIndex(s => s.id === joins)
    if (joins !== undefined && from < 0) throw TypeError("Unknown series to join " + joins)
    return from
  })
  const plotted = (i: number) => {
    const own = input.points.map(p => p.values[i]!), joins = joined[i]!, start = own.findIndex(value => value !== null)
    return own.map((value, at) => joins >= 0 && at === start - 1 ? input.points[at]!.values[joins]! : value)
  }
  if (input.now !== undefined && !(input.now >= 0 && input.now <= 100)) throw RangeError("The mark for now must be inside the plot")
  const first = points[0], last = points[points.length - 1]
  const summary = state === "ready" ? listed([`${first!.label} – ${last!.label}`, `${show(scale.low)} – ${show(scale.high)}`]) : ""
  return {
    kind: input.kind, state, unit, summary, low: scale.low, high: scale.high, lined, group: (groups === 1 ? 44 : groups * 22) + "px",
    gutter: Math.max(28, most(ticks.map(t => textWidth(t.label, 6.6))) + 10),
    ...labelSteps(points.length, Math.max(24, most(points.map(p => textWidth(p.label, 6.4))) + 8)),
    series: lined && state === "ready" ? series.map((s, i) => ({ ...s, ...curve(plotted(i), at, at(level), input.kind === "area", s.hollow) })) : series,
    points, ticks, axes: series.map(({ id, label }) => ({ id, label })), marks: [], columns: [], bands: [], now: state === "ready" ? input.now ?? -1 : -1, at: state === "ready" ? pointAt(input.at, points.length) : -1, cut: "",
  }
}

const percent = (value: number) => Number(value.toFixed(3)) + "%"
const corner = (x: number, y: number) => percent(x) + " " + percent(y)
const beyond = 200
const plotShape = 3

type Spot = { x: number; y: number }

function slopes(lines: readonly Spot[][]) {
  const flat: Spot[][] = [], steep: Spot[][] = []
  for (const line of lines) {
    let current: Spot[][] | undefined
    for (let i = 1; i < line.length; i++) {
      const from = line[i - 1]!, to = line[i]!
      const next = Math.abs(to.y - from.y) > Math.abs(to.x - from.x) * plotShape ? steep : flat
      if (next === current) next[next.length - 1]!.push(to)
      else next.push([from, to])
      current = next
    }
  }
  return { flat, steep }
}

function curve(values: readonly (number | null)[], at: (value: number) => number, level: number, filled: boolean, dashed: boolean) {
  const runs: Spot[][] = []
  values.forEach((value, i) => {
    if (value === null) return
    if (i === 0 || values[i - 1] === null) runs.push([])
    runs[runs.length - 1]!.push({ x: (i + 0.5) * 100 / values.length, y: at(value) })
  })
  const lines = runs.filter(run => run.length > 1)
  if (!lines.length) return { under: "", steep: "", over: "", area: "" }
  const down = (floor: number, parts = lines) => !parts.length ? "" : "polygon(" + parts.map(run =>
    [corner(run[0]!.x, floor), ...run.map(p => corner(p.x, p.y)), corner(run[run.length - 1]!.x, floor)].join(", ")).join(", ") + ")"
  const all = lines.flat(), first = all[0]!, last = all[all.length - 1]!
  const over = [corner(-beyond, -beyond), corner(-beyond, first.y), ...all.map(p => corner(p.x, p.y)), corner(beyond, last.y), corner(beyond, -beyond)]
  const { flat, steep } = dashed ? slopes(lines) : { flat: lines, steep: [] }
  return { under: down(beyond, flat), steep: down(beyond, steep), over: "polygon(" + over.join(", ") + ")", area: filled ? down(level) : "" }
}

const hollowStroke = 1.5

function barShape(groups: number, slot: number, y: number, h: number, up: boolean, top: boolean, hollow: boolean, cut: boolean) {
  const round = top ? 3 : 0
  return {
    x: exact(slot * 100 / groups), w: exact(100 / groups), y, h,
    cap: up ? round : 0, foot: up ? 0 : round,
    edge: hollow ? `${hollowStroke}px` : !cut ? "0" : up ? "0 0 1px 0" : "1px 0 0 0", turn: 0, drop: 0,
  }
}

export const plotWidths = { wide: 860, mid: 420, narrow: 260 }

export function labelSteps(count: number, label: number) {
  const step = (width: number) => Math.max(1, Math.ceil(count * label / width))
  return { everyWide: step(plotWidths.wide), everyMid: step(plotWidths.mid), everyNarrow: step(plotWidths.narrow) }
}
