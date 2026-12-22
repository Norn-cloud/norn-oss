import { chartData } from "./chart.ts"
import type { IdentityMark } from "./identity.ts"
import { localDate } from "./record-model.ts"

export const noMark: IdentityMark = { shape: "circle", picture: "", initials: "", icon: "", tone: "neutral" }
export const sameMark = (a: IdentityMark, b: IdentityMark) => a.shape === b.shape && a.picture === b.picture && a.initials === b.initials && a.icon === b.icon && a.tone === b.tone

export type TimelineInput = { id: string; at: number | string; title: string; detail: string; mark: IdentityMark; refused: boolean; approved?: boolean; fold: string; plain?: boolean }
export type TimelineOptions = {
  now: number; open: readonly string[]; locale: string; foldTitle: (events: readonly TimelineInput[]) => string
  grouped?: boolean; quiet?: boolean; top?: number
}
export type TimelineKind = "day" | "hour" | "quiet" | "event" | "fold"
export type TimelineRow = {
  id: string; kind: TimelineKind; level: number; y: number; h: number; stop: number; near: "" | "today" | "yesterday"; day: string; time: string
  title: string; detail: string; mark: IdentityMark; refused: boolean; approved: boolean; count: number; unit: "" | "hours" | "days"; open: boolean; plain: boolean; up: boolean; down: boolean
}
export type TimelineData = { grouped: boolean; height: number; from: number; to: number; count: number; rows: TimelineRow[] }

export const timelineHeights: Readonly<Record<TimelineKind, number>> = { day: 40, hour: 28, quiet: 32, event: 56, fold: 56 }
const nearby = 3000
const busyDay = 12
const quietHours = 2
const hourMs = 3600000
const dayMs = 24 * hourMs
const dayOnly = /^\d{4}-\d{2}-\d{2}$/
const two = (value: number) => String(value).padStart(2, "0")

const localDay = (at: number) => {
  const date = new Date(at)
  return `${date.getFullYear()}-${two(date.getMonth() + 1)}-${two(date.getDate())}`
}
const clock = (at: number) => two(new Date(at).getHours()) + ":" + two(new Date(at).getMinutes())
const dayNumber = (day: string) => Date.parse(day) / dayMs

type Placed = { event: TimelineInput; day: string; at: number | null; hour: number }
type Line = Omit<TimelineRow, "y" | "h" | "stop" | "up" | "down">

function placed(event: TimelineInput): Placed {
  if (typeof event.at === "string") {
    if (!dayOnly.test(event.at) || !Number.isFinite(Date.parse(event.at))) throw TypeError("Unreadable event day " + event.at)
    return { event, day: event.at, at: null, hour: -1 }
  }
  if (!Number.isFinite(event.at) || Number.isNaN(new Date(event.at).getTime())) throw TypeError("Unreadable event time " + event.at)
  return { event, day: localDay(event.at), at: event.at, hour: new Date(event.at).getHours() }
}

const newest = (a: Placed, b: Placed) => a.day === b.day ? (b.at ?? -Infinity) === (a.at ?? -Infinity) ? 0 : (b.at ?? -Infinity) > (a.at ?? -Infinity) ? 1 : -1 : a.day < b.day ? 1 : -1

function runs(items: readonly Placed[]) {
  const groups: Placed[][] = [], latest = new Map<string, Placed[]>()
  for (const item of items) {
    const { fold, plain, refused, approved } = item.event, own = fold && !plain && !refused && !approved ? latest.get(fold) : undefined, near = own?.at(-1)
    if (own && near && (near.at === null ? item.at === null : item.at !== null && near.at - item.at <= hourMs)) { own.push(item); continue }
    const group = [item]
    groups.push(group)
    if (fold && !plain && !refused && !approved) latest.set(fold, group)
  }
  return groups
}

function lay(events: readonly TimelineInput[], options: TimelineOptions) {
  const ids = new Set<string>()
  for (const { id, refused, approved } of events) {
    if (refused && approved) throw TypeError("An event is refused or approved, not both " + id)
    if (!id || ids.has(id)) throw TypeError("Timeline events need unique ids")
    ids.add(id)
  }
  const grouped = options.grouped !== false, open = new Set(options.open), today = localDay(options.now), name = (day: string) => localDate(day, options.locale)
  const items = events.map(placed).sort(newest), lines: Line[] = []
  const days: Placed[][] = []
  for (const item of items) if (days.at(-1)?.[0]!.day === item.day) days.at(-1)!.push(item); else days.push([item])
  days.forEach((list, d) => {
    const day = list[0]!.day, away = dayNumber(today) - dayNumber(day), near: Line["near"] = away === 0 ? "today" : away === 1 ? "yesterday" : ""
    const label = name(day), blank = { level: 1, near, day: label, time: "", title: "", detail: "", mark: noMark, refused: false, approved: false, count: 0, unit: "" as const, open: false, plain: false }
    const newer = days[d - 1]?.[0]!.day, empty = newer ? dayNumber(newer) - dayNumber(day) - 1 : 0
    if (grouped && options.quiet !== false && empty > 0) lines.push({ ...blank, id: "quiet:" + day, kind: "quiet", count: empty, unit: "days" })
    if (grouped) lines.push({ ...blank, id: "day:" + day, kind: "day", count: list.length })
    const entries = grouped ? runs(list) : list.map(item => [item]), hours = new Map<number, number>()
    for (const [first, ...rest] of entries) if (first!.at !== null) hours.set(first!.hour, (hours.get(first!.hour) ?? 0) + 1 + rest.length)
    const busy = grouped && list.length >= busyDay && hours.size > 1
    const minutes = new Map<string, number>()
    if (!grouped) for (const { at } of list) if (at !== null) minutes.set(clock(at), (minutes.get(clock(at)) ?? 0) + 1)
    let hour = -1, oldest: number | null = null
    for (const run of entries) {
      const first = run[0]!, last = run.at(-1)!
      const gap = oldest !== null && first.at !== null ? Math.floor((oldest - first.at) / hourMs) : 0
      if (grouped && options.quiet !== false && gap >= quietHours) lines.push({ ...blank, id: "quiet:" + first.event.id, kind: "quiet", count: gap, unit: "hours" })
      if (busy && first.at !== null && hour !== first.hour) lines.push({ ...blank, id: `hour:${day}:${first.hour}`, kind: "hour", time: two(first.hour) + ":00", count: hours.get(first.hour)! })
      const line = ({ event, at }: Placed, level: number): Line => {
        const { id, title, detail, mark, refused } = event
        return { ...blank, id, kind: "event", level, title, detail, mark, refused, approved: event.approved === true, plain: event.plain === true,
          time: at === null ? "" : clock(at) + ((minutes.get(clock(at)) ?? 0) > 1 ? ":" + two(new Date(at).getSeconds()) : "") }
      }
      if (run.length === 1) lines.push(line(first, 1))
      else {
        const id = "fold:" + last.event.id, shown = open.has(id), alone = run.every(item => sameMark(item.event.mark, first.event.mark))
        lines.push({ ...line(first, 1), ...alone ? {} : { mark: noMark }, id, kind: "fold", title: options.foldTitle(run.map(item => item.event)), detail: "", count: run.length, open: shown })
        if (shown) for (const item of run) lines.push(line(item, 2))
      }
      hour = first.hour
      if (last.at !== null) oldest = oldest === null ? last.at : Math.min(oldest, last.at)
    }
  })
  const joins = (line: Line | undefined) => line !== undefined && line.kind !== "quiet" && line.kind !== "day"
  let y = 0, stop = 0
  const rows = lines.map((line, i): TimelineRow => {
    const h = timelineHeights[line.kind], row = { ...line, y, h, stop: (line.kind === "event" && !line.plain) || line.kind === "fold" ? stop++ : -1,
      up: joins(line) && joins(lines[i - 1]), down: joins(line) && joins(lines[i + 1]) }
    y += h
    return row
  })
  return { rows, height: y, count: stop, grouped }
}

const kept = new WeakMap<readonly TimelineInput[], { key: string; layout: ReturnType<typeof lay> }>()

export function timelineData(events: readonly TimelineInput[], options: TimelineOptions): TimelineData {
  const key = JSON.stringify([localDay(options.now), options.locale, options.open, options.grouped !== false, options.quiet !== false])
  const held = kept.get(events), layout = held?.key === key ? held.layout : lay(events, options)
  kept.set(events, { key, layout })
  const { rows, height, count, grouped } = layout
  if (options.top === undefined) return { grouped, height, from: 0, to: height, count, rows }
  const top = Math.max(0, Math.min(options.top, height)), low = top - nearby, high = top + nearby
  const shown = rows.filter(row => row.y + row.h > low && row.y < high), last = shown.at(-1)
  return { grouped, height, from: shown[0]?.y ?? 0, to: last ? last.y + last.h : 0, count, rows: shown }
}

export type StripUnit = "hour" | "day" | "week" | "month"
export type StripBar = { id: string; at: number; from: number; to: number; label: string; day: string; until: string; count: number; refused: number; y: number; h: number }
export type StripPick = { count: number; refused: number; first: string; last: string }
export type StripData = { ready: boolean; from: number; to: number; first: string; last: string; picked: StripPick[]; bars: StripBar[] }

function unitFor(span: number): StripUnit {
  return span <= 2 * dayMs ? "hour" : span <= 62 * dayMs ? "day" : span <= 400 * dayMs ? "week" : "month"
}

function edge(at: number, unit: StripUnit, step: number) {
  const date = new Date(at), year = date.getFullYear(), month = date.getMonth(), day = date.getDate()
  return unit === "hour" ? new Date(year, month, day, date.getHours() + step).getTime() : unit === "day" ? new Date(year, month, day + step).getTime()
    : unit === "week" ? new Date(year, month, day - (date.getDay() + 6) % 7 + 7 * step).getTime() : new Date(year, month + step, 1).getTime()
}

export function stripData(input: { events: readonly { at: number; refused: boolean }[]; from: number; to: number; locale: string; picked?: StripPick | null }): StripData {
  if (!Number.isFinite(input.from) || !Number.isFinite(input.to) || input.from >= input.to) throw RangeError("A strip needs an ordered period")
  const unit = unitFor(input.to - input.from), label = (from: number) => localDate(localDay(from), input.locale) + (unit === "hour" ? `, ${two(new Date(from).getHours())}:00` : "")
  const picked = input.picked ? [{ ...input.picked }] : []
  if (picked.some(({ count, refused }) => ![count, refused].every(n => Number.isInteger(n) && n >= 0) || refused > count)) throw RangeError("A picked period needs whole counts")
  const bars: StripBar[] = []
  for (let from = edge(input.from, unit, 0); from < input.to;) {
    const to = edge(from, unit, 1)
    if (to <= from) { from += hourMs; continue }
    bars.push({ id: String(from), at: bars.length, from, to, label: label(from), day: unit === "hour" ? localDate(localDay(from), input.locale) : "", until: label(unit === "hour" ? to : to - 1), count: 0, refused: 0, y: 0, h: 0 })
    from = to
  }
  let any = false
  for (const { at, refused } of input.events) {
    if (at < bars[0]!.from || at >= bars.at(-1)!.to) continue
    let low = 0, high = bars.length - 1
    while (low < high) { const middle = (low + high + 1) >> 1; if (bars[middle]!.from <= at) low = middle; else high = middle - 1 }
    bars[low]!.count++
    if (refused) bars[low]!.refused++
    any = true
  }
  if (!any) return { ready: false, from: input.from, to: input.to, first: "", last: "", picked: [], bars: [] }
  const chart = chartData({ kind: "bar", format: { style: "number" }, series: [{ id: "count", label: "" }], points: bars.map(bar => ({ id: bar.id, label: bar.label, values: [bar.count] })) })
  chart.points.forEach((point, i) => { bars[i]!.y = point.values[0]!.y; bars[i]!.h = point.values[0]!.h })
  return { ready: true, from: input.from, to: input.to, first: bars[0]!.label, last: bars.at(-1)!.until, picked, bars }
}
