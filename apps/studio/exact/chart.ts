export type ChartKind = "bar" | "grouped" | "stacked" | "line" | "area"
export type ValueStyle = "number" | "currency" | "quantity" | "percent"
export type ValueFormat = { style: ValueStyle; currency?: string; unit?: string; digits?: number }
export type ChartInput = {
  kind: ChartKind
  format: ValueFormat
  series: readonly { id: string; label: string; tone?: string; hollow?: boolean }[]
  points: readonly { id: string; label: string; values: readonly (number | null)[] }[]
  loading?: boolean
  formatter?: (value: number) => string
}
export type ChartValue = { id: string; series: string; tone: string; value: number; base: number; shown: string; present: boolean; top: boolean; hollow: boolean }
export type ChartPoint = { id: string; label: string; total: string; values: ChartValue[] }
export type ChartTick = { value: number; label: string }
export type ChartSeries = { id: string; label: string; tone: string; hollow: boolean }
export type ChartData = {
  kind: ChartKind; state: "ready" | "loading" | "empty"; unit: string; summary: string
  low: number; high: number; gutter: number; everyWide: number; everyMid: number; everyNarrow: number
  series: ChartSeries[]; points: ChartPoint[]; ticks: ChartTick[]
}
export type Scale = { low: number; high: number; step: number; values: number[] }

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
    const tops = values.map((v, i) => v.present && !values.slice(i + 1).some(o => o.present && (o.value >= 0) === (v.value >= 0)))
    return { values, tops, up, down }
  })
}

export function chartData(input: ChartInput): ChartData {
  if (!kinds.includes(input.kind)) throw TypeError("Unknown chart kind " + input.kind)
  checkFormat(input.format)
  if (input.format.style === "currency" && input.format.digits === undefined && input.points.every(p => p.values.every(v => v === null || Number.isInteger(v))))
    input = { ...input, format: { ...input.format, digits: 0 } }
  const ids = new Set<string>()
  const series = input.series.map((s, i) => {
    if (!s.id || ids.has(s.id)) throw TypeError("Chart series need unique ids")
    ids.add(s.id)
    const tone = s.tone ?? chartTones[i % chartTones.length]!
    if (!(chartTones as readonly string[]).includes(tone)) throw TypeError("Unknown chart tone " + tone)
    return { id: s.id, label: s.label, tone, hollow: s.hollow === true }
  })
  if (series.length > 8) throw RangeError("A chart shows at most 8 series")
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
  const ticks = scale.values.map(value => ({ value, label: state !== "ready" ? "" : input.formatter ? show(value) : formatTick(value, scale.step, format, reach) }))
  const points = state === "loading" ? [] : input.points.map((p, i) => {
    const layer = layered[i]!
    const values = p.values.map((v, s) => ({
      id: series[s]!.id, series: series[s]!.label, tone: series[s]!.tone, hollow: series[s]!.hollow, value: v ?? 0, base: stacked ? layer.values[s]!.base : 0, present: v !== null,
      shown: v === null ? "—" : show(v), top: stacked ? layer.tops[s]! : v !== null,
    }))
    const sum = p.values.reduce<number>((a, v) => exact(a + (v ?? 0)), 0)
    return { id: p.id, label: p.label, total: series.length > 1 && values.some(v => v.present) ? show(sum) : "", values }
  })
  const first = points[0], last = points[points.length - 1]
  const summary = state === "loading" ? "Loading chart" : state === "empty" ? "No data" :
    `${input.kind === "line" || input.kind === "area" ? "Line" : "Bar"} chart of ${series.map(s => s.label).join(", ")}` +
    `, ${points.length} ${points.length === 1 ? "point" : "points"} from ${first!.label} to ${last!.label}` +
    `, scale ${show(scale.low)} to ${show(scale.high)}`
  return {
    kind: input.kind, state, unit, summary, low: scale.low, high: scale.high,
    gutter: Math.max(28, most(ticks.map(t => textWidth(t.label, 6.6))) + 10),
    ...labelSteps(points.length, Math.max(24, most(points.map(p => textWidth(p.label, 6.4))) + 8)),
    series, points, ticks,
  }
}

export const plotWidths = { wide: 860, mid: 420, narrow: 260 }

export function labelSteps(count: number, label: number) {
  const step = (width: number) => Math.max(1, Math.ceil(count * label / width))
  return { everyWide: step(plotWidths.wide), everyMid: step(plotWidths.mid), everyNarrow: step(plotWidths.narrow) }
}

export const plotInset = { top: 8, bottom: 1 }

export function plotY(chart: Pick<ChartData, "low" | "high">, value: number, height: number) {
  const span = height - plotInset.top - plotInset.bottom
  return plotInset.top + (chart.high - value) / (chart.high - chart.low) * span
}

export function bandCenter(index: number, count: number, width: number, rtl: boolean) {
  const band = width / count
  return rtl ? width - (index + 0.5) * band : (index + 0.5) * band
}

export function barBox(chart: Pick<ChartData, "kind" | "series" | "low" | "high">, point: number, series: number,
  value: ChartValue, count: number, width: number, height: number, rtl: boolean) {
  const band = width / count
  const center = bandCenter(point, count, width, rtl)
  const groups = chart.kind === "stacked" ? 1 : chart.series.length
  const group = Math.min(band * 0.68, chart.kind === "stacked" || groups === 1 ? 44 : groups * 22)
  const slot = group / groups
  const gap = groups > 1 && slot > 6 ? 2 : 0
  const order = chart.kind === "stacked" ? 0 : rtl ? groups - 1 - series : series
  const x = center - group / 2 + order * slot + gap / 2
  const zero = Math.min(chart.high, Math.max(chart.low, 0))
  const from = plotY(chart, chart.kind === "stacked" ? value.base : zero, height)
  const to = plotY(chart, chart.kind === "stacked" ? value.base + value.value : value.value, height)
  const lift = chart.kind === "stacked" && value.base !== 0 ? 1 : 0
  const top = Math.min(from, to), bottom = Math.max(from, to), w = Math.max(1, slot - gap)
  if (value.value >= 0) return { x, y: top, w, h: Math.max(0, bottom - lift - top), up: true }
  const y = Math.min(bottom, top + lift)
  return { x, y, w, h: bottom - y, up: false }
}

type Ctx = {
  clearRect(x: number, y: number, w: number, h: number): void
  beginPath(): void
  moveTo(x: number, y: number): void
  lineTo(x: number, y: number): void
  closePath(): void
  arc(x: number, y: number, r: number, start: number, end: number): void
  roundRect(x: number, y: number, w: number, h: number, radii: number | number[]): void
  setLineDash(segments: number[]): void
  fill(): void
  stroke(): void
  fillStyle: unknown
  strokeStyle: unknown
  lineWidth: number
  lineJoin: string
  lineCap: string
  globalAlpha: number
}
type Frame = { width: number; height: number }
type DrawChart = Pick<ChartData, "kind" | "state" | "low" | "high" | "series" | "points" | "ticks">

export const hollowStroke = 1.5
export const hollowTint = 0.18

export const chartSurfaces = { chartGrid: 2, chartSeries: 4 }

function drawGrid(chart: DrawChart, ctx: Ctx, frame: Frame) {
  ctx.strokeStyle = "currentColor"
  ctx.lineWidth = 1
  const zero = Math.min(chart.high, Math.max(chart.low, 0))
  for (const tick of chart.ticks) {
    const y = Math.round(plotY(chart, tick.value, frame.height)) + 0.5
    ctx.globalAlpha = tick.value === zero ? 1 : 0.6
    ctx.beginPath()
    ctx.moveTo(0, y)
    ctx.lineTo(frame.width, y)
    ctx.stroke()
  }
  ctx.globalAlpha = 1
}

function drawBars(chart: DrawChart, index: number, active: number, rtl: boolean, ctx: Ctx, frame: Frame) {
  const count = chart.points.length
  const hollow = chart.series[index]?.hollow === true
  ctx.fillStyle = "currentColor"
  ctx.strokeStyle = "currentColor"
  ctx.lineWidth = hollowStroke
  chart.points.forEach((point, i) => {
    const value = point.values[index]
    if (!value?.present || value.value === 0) return
    const box = barBox(chart, i, index, value, count, frame.width, frame.height, rtl)
    if (box.h <= 0) return
    const r = value.top ? Math.min(3, box.w / 2, box.h) : 0
    const radii = box.up ? [r, r, 0, 0] : [0, 0, r, r]
    const dim = active >= 0 && active !== i ? 0.4 : 1
    ctx.globalAlpha = hollow ? hollowTint * dim : dim
    ctx.beginPath()
    ctx.roundRect(box.x, box.y, box.w, box.h, radii)
    ctx.fill()
    if (!hollow || box.w <= hollowStroke || box.h <= hollowStroke) return
    const inset = hollowStroke / 2
    ctx.globalAlpha = dim
    ctx.beginPath()
    ctx.roundRect(box.x + inset, box.y + inset, box.w - hollowStroke, box.h - hollowStroke, radii.map(x => Math.max(0, x - inset)))
    ctx.stroke()
  })
  ctx.globalAlpha = 1
}

function drawLine(chart: DrawChart, index: number, active: number, rtl: boolean, ctx: Ctx, frame: Frame) {
  const count = chart.points.length
  const zero = plotY(chart, Math.min(chart.high, Math.max(chart.low, 0)), frame.height)
  const runs: { x: number; y: number }[][] = [[]]
  chart.points.forEach((point, i) => {
    const value = point.values[index]
    if (!value?.present) { if (runs[runs.length - 1]!.length) runs.push([]); return }
    runs[runs.length - 1]!.push({ x: bandCenter(i, count, frame.width, rtl), y: plotY(chart, value.value, frame.height) })
  })
  ctx.fillStyle = "currentColor"
  ctx.strokeStyle = "currentColor"
  for (const run of runs.filter(r => r.length)) {
    if (chart.kind === "area" && run.length > 1) {
      ctx.globalAlpha = 0.14
      ctx.beginPath()
      ctx.moveTo(run[0]!.x, zero)
      for (const p of run) ctx.lineTo(p.x, p.y)
      ctx.lineTo(run[run.length - 1]!.x, zero)
      ctx.closePath()
      ctx.fill()
      ctx.globalAlpha = 1
    }
    ctx.lineWidth = 2
    ctx.setLineDash(chart.series[index]?.hollow ? [5, 4] : [])
    ctx.lineJoin = "round"
    ctx.lineCap = "round"
    ctx.beginPath()
    run.forEach((p, i) => i === 0 ? ctx.moveTo(p.x, p.y) : ctx.lineTo(p.x, p.y))
    ctx.stroke()
    if (run.length === 1) dot(ctx, run[0]!.x, run[0]!.y, 2.5)
  }
  const focus = chart.points[active]?.values[index]
  if (focus?.present) dot(ctx, bandCenter(active, count, frame.width, rtl), plotY(chart, focus.value, frame.height), 4)
}

function dot(ctx: Ctx, x: number, y: number, r: number) {
  ctx.beginPath()
  ctx.arc(x, y, r, 0, Math.PI * 2)
  ctx.fill()
}

export function drawChart(surface: string, args: unknown, ctx: Ctx, frame: Frame) {
  ctx.clearRect(0, 0, frame.width, frame.height)
  const list = args as readonly unknown[]
  const chart = list[0] as DrawChart
  if (chart.state !== "ready" || frame.width <= 0 || frame.height <= 0) return false
  if (surface === "chartGrid") drawGrid(chart, ctx, frame)
  else if (surface === "chartSeries") {
    const [, index, active, rtl] = list as [unknown, number, number, boolean]
    if (chart.kind === "line" || chart.kind === "area") drawLine(chart, index, active, rtl, ctx, frame)
    else drawBars(chart, index, active, rtl, ctx, frame)
  }
  return false
}
