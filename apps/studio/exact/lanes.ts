import { chartTones } from "./chart.ts"
import type { IdentityMark } from "./identity.ts"
import { localDate } from "./record-model.ts"
import { noMark, sameMark } from "./timeline.ts"

export type LaneInput = { id: string; label: string; mark: IdentityMark }
export type LaneMarkInput = { id: string; lane: string; at: number; title: string; detail: string; mark: IdentityMark; refused: boolean; approved?: boolean }
export type LaneBarInput = { id: string; lane: string; label: string; tone: string; start: number | null; end: number | null }
export type LaneStop = {
  key: string; lane: number; at: number; id: string; kind: "mark" | "group" | "bar" | "stages"; x: number; width: number; from: number; to: number; ids: string[]; title: string; detail: string; when: string
  count: number; hours: number; minutes: number; mark: IdentityMark; tone: string; refused: number; approved: number; unknown: boolean; running: boolean; before: boolean; after: boolean
}
export type Lane = LaneInput & { stops: LaneStop[] }
export type LanesData = { ready: boolean; more: number; now: number; first: string; last: string; lanes: Lane[] }

const laneLimit = 12
const markWidth = 32
const barWidth = 8
const usualWidth = 860
const trackShare = 0.7
const hourMs = 3600000
const two = (value: number) => String(value).padStart(2, "0")
const round = (value: number) => Number(value.toFixed(3))

function unique(items: readonly { id: string }[], what: string) {
  if (items.some(item => !item.id) || new Set(items.map(item => item.id)).size !== items.length) throw TypeError("Lane ids must be unique among " + what)
}

function joinBars(bars: LaneStop[], narrow: number, joinWithin: number, between: (a: number, b: number) => string): LaneStop[] {
  const alone = (bar: LaneStop) => bar.width >= narrow || bar.unknown || bar.running
  const groups: { bars: LaneStop[]; end: number }[] = []
  for (const bar of bars.filter(bar => !alone(bar)).sort((a, b) => a.x - b.x || a.from - b.from)) {
    const open = groups.at(-1), end = bar.x + bar.width
    if (open && Math.max(open.end, end) - open.bars[0]!.x < joinWithin) { open.bars.push(bar); open.end = Math.max(open.end, end) }
    else groups.push({ bars: [bar], end })
  }
  return [...bars.filter(alone), ...groups.map(({ bars, end }): LaneStop => {
    const one = bars[0]!
    if (bars.length === 1) return one
    const from = Math.min(...bars.map(bar => bar.from)), to = Math.max(...bars.map(bar => bar.to))
    return { ...one, key: "stages:" + one.id, id: "", kind: "stages", width: round(end - one.x), from, to, ids: bars.map(bar => bar.id), title: "", when: between(from, to), count: bars.length, hours: 0, minutes: 0,
      tone: bars.every(bar => bar.tone === one.tone) ? one.tone : "neutral", before: bars.some(bar => bar.before), after: bars.some(bar => bar.after) }
  })]
}

export function laneData(input: { lanes: readonly LaneInput[]; marks: readonly LaneMarkInput[]; bars: readonly LaneBarInput[]; more: number; from: number; to: number; now: number; locale: string; width?: number }): LanesData {
  const { from, to, now, locale } = input
  if (![from, to, now].every(Number.isFinite) || from >= to) throw RangeError("Lanes need an ordered period")
  if (input.lanes.length > laneLimit) throw RangeError("Lanes show at most " + laneLimit + " rows")
  const width = input.width ?? usualWidth
  if (!Number.isFinite(width) || width <= 0) throw RangeError("Lanes need the width they are drawn in")
  const share = (size: number) => Math.min(25, size / (width * trackShare) * 100), joinWithin = share(markWidth), narrow = share(barWidth)
  if (!Number.isSafeInteger(input.more) || input.more < 0) throw RangeError("The lanes left out need a count")
  unique(input.lanes, "lanes")
  unique(input.marks, "marks")
  unique(input.bars, "bars")
  const rows = new Map(input.lanes.map(({ id, label, mark }) => [id, { lane: { id, label, mark }, marks: [] as LaneMarkInput[], bars: [] as LaneStop[] }]))
  const row = (id: string) => rows.get(id) ?? (() => { throw TypeError("Unknown lane " + id) })()
  const knownTone = (value: string) => { if (!(chartTones as readonly string[]).includes(value)) throw TypeError("Unknown lane tone " + value); return value }
  const day = (at: number) => { const date = new Date(at); return localDate(`${date.getFullYear()}-${two(date.getMonth() + 1)}-${two(date.getDate())}`, locale) }
  const clock = (at: number) => two(new Date(at).getHours()) + ":" + two(new Date(at).getMinutes())
  const moment = (at: number) => `${day(at)}, ${clock(at)}`
  const between = (a: number, b: number) => moment(a) === moment(b) ? moment(a) : `${moment(a)} – ${day(a) === day(b) ? clock(b) : moment(b)}`
  const place = (at: number) => round((Math.min(to, Math.max(from, at)) - from) / (to - from) * 100)
  for (const bar of input.bars) {
    const own = row(bar.lane), start = bar.start, end = bar.end ?? now
    if (![start ?? 0, end].every(Number.isFinite) || start !== null && start > end) throw RangeError("A lane bar needs an ordered time " + bar.id)
    if (end < from || (start ?? from) > to) continue
    const x = place(start ?? from), minutes = start === null ? 0 : Math.round((end - start) / 60000)
    own.bars.push({ key: "bar:" + bar.id, lane: 0, at: 0, id: bar.id, kind: "bar", x, width: round(place(end) - x), from: start ?? from, to: end, ids: [bar.id], title: bar.label, detail: "",
      when: start === null ? bar.end === null ? "" : moment(end) : bar.end === null ? moment(start) : between(start, end),
      count: 1, hours: Math.floor(minutes / 60), minutes: minutes % 60, mark: noMark, tone: knownTone(bar.tone), refused: 0, approved: 0,
      unknown: start === null, running: bar.end === null, before: start === null || start < from, after: bar.end === null || end > to })
  }
  for (const mark of input.marks) {
    if (!Number.isFinite(mark.at)) throw RangeError("A lane mark needs a time " + mark.id)
    if (mark.refused && mark.approved) throw TypeError("A lane mark is refused or approved, not both " + mark.id)
    const own = row(mark.lane)
    if (mark.at >= from && mark.at <= to) own.marks.push(mark)
  }
  let any = false
  const lanes = [...rows.values()].map(({ lane, marks, bars: every }, index): Lane => {
    const bars = joinBars(every, narrow, joinWithin, between), drawn = (stop: LaneStop) => stop.kind === "bar" || stop.kind === "stages" ? 0 : 1
    marks.sort((a, b) => a.at - b.at)
    const groups: LaneMarkInput[][] = []
    for (const mark of marks) {
      const open = groups.at(-1)
      if (open && place(mark.at) - place(open[0]!.at) < joinWithin) open.push(mark)
      else groups.push([mark])
    }
    const stops = groups.map((group): LaneStop => {
      const one = group[0]!, last = group.at(-1)!, single = group.length === 1
      return { key: "mark:" + one.id, lane: 0, at: 0, id: single ? one.id : "", kind: single ? "mark" : "group", x: round((place(one.at) + place(last.at)) / 2), width: 0, from: one.at, to: last.at, ids: group.map(mark => mark.id),
        title: single ? one.title : "", detail: single ? one.detail : "", when: between(one.at, last.at), count: group.length, hours: 0, minutes: 0,
        mark: !single ? noMark : sameMark(one.mark, lane.mark) ? { ...one.mark, initials: "", picture: "" } : one.mark, tone: "neutral", refused: group.filter(mark => mark.refused).length, approved: group.filter(mark => mark.approved).length, unknown: false, running: false, before: false, after: false }
    })
    any ||= stops.length + bars.length > 0
    return { ...lane, stops: [...bars, ...stops].sort((a, b) => a.x - b.x || drawn(a) - drawn(b)).map((stop, at) => ({ ...stop, lane: index, at })) }
  })
  if (!any) return { ready: false, more: 0, now: -1, first: "", last: "", lanes: [] }
  const hours = to - from <= 48 * hourMs
  return { ready: true, more: input.more, now: now >= from && now <= to ? place(now) : -1, first: hours ? moment(from) : day(from), last: hours ? moment(to) : day(to), lanes }
}
