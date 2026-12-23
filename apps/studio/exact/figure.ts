import { chartData, chartTones, seriesTones, type ChartSeries } from "./chart.ts"
import { localDate, localDayOf, localInstant } from "./record-model.ts"

export type Reading = number | null
export type Show = (value: number) => string

export type LimitData = { ready: boolean; state: "under" | "at" | "over"; value: string; limit: string; gap: string; fill: number; mark: number }
export type PartInput = { id: string; label: string; value: Reading; tone?: string }
export type Part = { id: string; label: string; shown: string; tone: string; share: number }
export type PartsData = { ready: boolean; total: string; rest: string; over: string; mark: number; parts: Part[] }
export type TrendStop = { id: string; label: string; shown: string; x: number; y: number }
export type TrendData = { ready: boolean; current: number; turn: "" | "up" | "down" | "same"; change: string; since: string; low: string; high: string; line: ChartSeries; stops: TrendStop[] }
export type MarksData = { ready: boolean; state: "same" | "more" | "less"; expected: string; actual: string; gap: string; low: string; high: string; from: number; to: number; start: number; span: number; allowed: string; broken: boolean; room: number }
export type DateInput = { id: string; label: string; at: string | null; tone?: string }
export type DateStop = { id: string; label: string; shown: string; tone: string; x: number; from: number; width: number; place: "past" | "today" | "ahead" }
export type DatesData = { ready: boolean; now: string; nowAt: number; next: number; days: number; length: number; stops: DateStop[] }

const round = (value: number) => Number(value.toFixed(3))
const minus = (a: number, b: number) => Number((a - b).toPrecision(15))
const known = (values: readonly Reading[]): values is readonly number[] => values.every(value => value !== null && Number.isFinite(value))

function tone(value: string | undefined, fallback: string) {
  if (value !== undefined && !(chartTones as readonly string[]).includes(value)) throw TypeError("Unknown figure tone " + value)
  return value ?? fallback
}

function distinct(ids: readonly string[]) {
  if (ids.some(id => !id) || new Set(ids).size !== ids.length) throw TypeError("Figure entries need unique ids")
}

export function limitBar(input: { value: Reading; limit: Reading; show: Show }): LimitData {
  const pair = [input.value, input.limit]
  if (!known(pair) || pair[0]! < 0 || pair[1]! <= 0) return { ready: false, state: "under", value: "", limit: "", gap: "", fill: 0, mark: 0 }
  const [value, limit] = pair as [number, number], gap = minus(limit, value), reach = Math.max(value, limit)
  return { ready: true, state: gap > 0 ? "under" : gap < 0 ? "over" : "at", value: input.show(value), limit: input.show(limit),
    gap: gap ? input.show(Math.abs(gap)) : "", fill: round(value / reach * 100), mark: round(limit / reach * 100) }
}

export function partsBar(input: { total: Reading; parts: readonly PartInput[]; show: Show }): PartsData {
  distinct(input.parts.map(part => part.id))
  if (input.parts.length > seriesTones.length) throw RangeError("A parts bar shows at most " + seriesTones.length + " parts")
  const tones = input.parts.map((part, i) => tone(part.tone, seriesTones[i]!))
  const values = [input.total, ...input.parts.map(part => part.value)]
  if (!input.parts.length || !known(values) || values[0]! <= 0 || values.some(value => value! < 0))
    return { ready: false, total: "", rest: "", over: "", mark: 0, parts: [] }
  const [total = 0, ...held] = values as number[], sum = Number(held.reduce((a, value) => a + value, 0).toPrecision(15)), rest = minus(total, sum), reach = Math.max(total, sum)
  return { ready: true, total: input.show(total), rest: rest > 0 ? input.show(rest) : "", over: rest < 0 ? input.show(-rest) : "", mark: round(total / reach * 100),
    parts: input.parts.map((part, i) => ({ id: part.id, label: part.label, shown: input.show(held[i]!), tone: tones[i]!, share: round(held[i]! / reach * 100) })) }
}

const noLine: ChartSeries = { id: "", label: "", tone: "indigo", hollow: false, shape: "dot", under: "", steep: "", over: "", area: "" }

export function trendLine(input: { points: readonly { id: string; label: string; value: Reading }[]; current: string; show: Show }): TrendData {
  distinct(input.points.map(point => point.id))
  const values = input.points.map(point => point.value), current = input.points.findIndex(point => point.id === input.current)
  if (current < 0 && input.points.length) throw TypeError("Unknown current point " + input.current)
  if (values.length < 2 || !known(values)) return { ready: false, current: 0, turn: "", change: "", since: "", low: "", high: "", line: noLine, stops: [] }
  const chart = chartData({ kind: "line", format: { style: "number" }, formatter: input.show, series: [{ id: "trend", label: "", tone: "indigo" }],
    points: input.points.map(({ id, label, value }) => ({ id, label, values: [value] })) })
  const moved = minus(values[current]!, values[0]!)
  return { ready: true, current, turn: current === 0 ? "" : moved > 0 ? "up" : moved < 0 ? "down" : "same", change: current && moved ? input.show(Math.abs(moved)) : "", since: current ? input.points[0]!.label : "", low: input.show(Math.min(...values)), high: input.show(Math.max(...values)), line: chart.series[0]!,
    stops: chart.points.map((point, i) => ({ id: point.id, label: point.label, shown: point.values[0]!.shown, x: round((i + 0.5) * 100 / values.length),
      y: round((chart.high - values[i]!) / (chart.high - chart.low) * 100) })) }
}

export function twoMarks(input: { expected: Reading; actual: Reading; allowed?: Reading; show: Show }): MarksData {
  const pair = [input.expected, input.actual], margin = input.allowed ?? null
  if (margin !== null && !(Number.isFinite(margin) && margin >= 0)) throw RangeError("An allowed difference is zero or more")
  if (!known(pair)) return { ready: false, state: "same", expected: "", actual: "", gap: "", low: "", high: "", from: 0, to: 0, start: 0, span: 0, allowed: "", broken: false, room: 0 }
  const [expected, actual] = pair as [number, number], gap = minus(actual, expected), size = Math.abs(gap)
  const usual = margin ? margin * 2 : Math.abs(expected) / 10 || size || 1, reach = usual * Math.max(1, Math.ceil(minus(size / usual, 1e-9)))
  const to = round(50 + gap / reach * 50)
  return { ready: true, state: gap > 0 ? "more" : gap < 0 ? "less" : "same", expected: input.show(expected), actual: input.show(actual), gap: gap ? input.show(size) : "",
    low: input.show(minus(expected, reach)), high: input.show(minus(expected, -reach)), from: 50, to, start: Math.min(50, to), span: round(Math.abs(to - 50)),
    allowed: margin === null ? "" : input.show(margin), broken: margin !== null && size > margin, room: margin === null ? 0 : round(margin / reach * 100) }
}

const dayOnly = /^\d{4}-\d{2}-\d{2}$/

function instant(at: string) {
  const time = Date.parse(at)
  if (!Number.isFinite(time)) throw TypeError("Unreadable date " + at)
  return time
}

export function dateLine(input: { dates: readonly DateInput[]; now: string; locale: string; focus?: string; span?: boolean }): DatesData {
  distinct(input.dates.map(date => date.id))
  const dated = input.dates.filter((date): date is DateInput & { at: string } => date.at !== null)
    .map(date => ({ ...date, tone: tone(date.tone, "indigo"), time: instant(date.at) })).sort((a, b) => a.time - b.time)
  const today = localDayOf(input.now), moment = dated.every(date => dayOnly.test(date.at)) ? today : input.now, now = instant(moment)
  const shown = (at: string) => dayOnly.test(at) ? localDate(at, input.locale) : localInstant(at, input.locale)
  if (dated.length < 2) return { ready: false, now: "", nowAt: 0, next: 0, days: 0, length: 0, stops: [] }
  const low = Math.min(now, dated[0]!.time), high = Math.max(now, dated[dated.length - 1]!.time)
  const at = (time: number) => high === low ? 50 : round((time - low) / (high - low) * 100)
  const places = dated.map(date => at(date.time)), edges = [0, ...places.slice(1).map((x, i) => round((x + places[i]!) / 2)), 100]
  const stops = dated.map((date, i): DateStop => ({ id: date.id, label: date.label, shown: shown(date.at), tone: date.tone, x: places[i]!, from: edges[i]!, width: round(edges[i + 1]! - edges[i]!),
    place: localDayOf(date.at) === today ? "today" : date.time < now ? "past" : "ahead" }))
  const chosen = stops.findIndex(stop => stop.id === input.focus), next = chosen < 0 ? stops.findIndex(stop => stop.place !== "past") : chosen
  const told = next < 0 ? stops.length - 1 : next
  return { ready: true, now: shown(moment), nowAt: at(now), next: told, days: Math.round((Date.parse(dated[told]!.at.slice(0, 10)) - Date.parse(today)) / 86400000),
    length: input.span ? Math.round((Date.parse(dated.at(-1)!.at.slice(0, 10)) - Date.parse(dated[0]!.at.slice(0, 10))) / 86400000) + 1 : 0, stops }
}
