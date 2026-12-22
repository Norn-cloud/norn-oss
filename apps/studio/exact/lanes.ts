import { chartTones } from "./chart.ts"
import { localDate } from "./record-model.ts"
import type { IdentityMark } from "./identity.ts"

export type LaneInput = { id: string; label: string; who: readonly IdentityMark[]; icon: string }
export type LaneMarkInput = { id: string; lane: string; at: number; title: string; detail: string; who: readonly IdentityMark[]; icon: string; tone: string; refused: boolean }
export type LaneBarInput = { id: string; lane: string; label: string; tone: string; start: number | null; end: number | null }
export type LaneStop = {
  key: string; lane: number; at: number; id: string; kind: "mark" | "group" | "bar"; x: number; width: number; from: number; to: number; ids: string[]; title: string; detail: string; when: string
  count: number; hours: number; minutes: number; who: readonly IdentityMark[]; icon: string; tone: string; refused: number; unknown: boolean; running: boolean; before: boolean; after: boolean
}
export type Lane = LaneInput & { stops: LaneStop[] }
export type LanesData = { ready: boolean; more: number; now: number; first: string; last: string; lanes: Lane[] }

const laneLimit = 12
const joinWithin = 3
const hourMs = 3600000
const two = (value: number) => String(value).padStart(2, "0")
const round = (value: number) => Number(value.toFixed(3))

function unique(items: readonly { id: string }[], what: string) {
  if (items.some(item => !item.id) || new Set(items.map(item => item.id)).size !== items.length) throw TypeError("Lane ids must be unique among " + what)
}

export function laneData(input: { lanes: readonly LaneInput[]; marks: readonly LaneMarkInput[]; bars: readonly LaneBarInput[]; more: number; from: number; to: number; now: number; locale: string }): LanesData {
  const { from, to, now, locale } = input
  if (![from, to, now].every(Number.isFinite) || from >= to) throw RangeError("Lanes need an ordered period")
  if (input.lanes.length > laneLimit) throw RangeError("Lanes show at most " + laneLimit + " rows")
  if (!Number.isSafeInteger(input.more) || input.more < 0) throw RangeError("The lanes left out need a count")
  unique(input.lanes, "lanes")
  unique(input.marks, "marks")
  unique(input.bars, "bars")
  const rows = new Map(input.lanes.map(({ id, label, who, icon }) => [id, { lane: { id, label, who, icon }, marks: [] as LaneMarkInput[], bars: [] as LaneStop[] }]))
  const row = (id: string) => rows.get(id) ?? (() => { throw TypeError("Unknown lane " + id) })()
  const known = (value: string) => { if (!(chartTones as readonly string[]).includes(value)) throw TypeError("Unknown lane tone " + value); return value }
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
      count: 1, hours: Math.floor(minutes / 60), minutes: minutes % 60, who: [], icon: "", tone: known(bar.tone), refused: 0,
      unknown: start === null, running: bar.end === null, before: start === null || start < from, after: bar.end === null || end > to })
  }
  for (const mark of input.marks) {
    if (!Number.isFinite(mark.at)) throw RangeError("A lane mark needs a time " + mark.id)
    const own = row(mark.lane)
    if (mark.at >= from && mark.at <= to) own.marks.push(mark)
  }
  let any = false
  const lanes = [...rows.values()].map(({ lane, marks, bars }, index): Lane => {
    marks.sort((a, b) => a.at - b.at)
    const groups: LaneMarkInput[][] = []
    for (const mark of marks) {
      const open = groups.at(-1)
      if (open && place(mark.at) - place(open[0]!.at) < joinWithin) open.push(mark)
      else groups.push([mark])
    }
    const stops = groups.map((group): LaneStop => {
      const one = group[0]!, last = group.at(-1)!, single = group.length === 1, same = <K extends "icon" | "tone">(key: K) => group.every(mark => mark[key] === one[key])
      return { key: "mark:" + one.id, lane: 0, at: 0, id: single ? one.id : "", kind: single ? "mark" : "group", x: round((place(one.at) + place(last.at)) / 2), width: 0, from: one.at, to: last.at, ids: group.map(mark => mark.id),
        title: single ? one.title : "", detail: single ? one.detail : "", when: between(one.at, last.at), count: group.length, hours: 0, minutes: 0,
        who: single ? one.who : [], icon: one.icon, tone: same("tone") ? known(one.tone) : "neutral", refused: group.filter(mark => mark.refused).length, unknown: false, running: false, before: false, after: false }
    })
    any ||= stops.length + bars.length > 0
    return { ...lane, stops: [...bars, ...stops].sort((a, b) => a.x - b.x || (a.kind === "bar" ? 0 : 1) - (b.kind === "bar" ? 0 : 1)).map((stop, at) => ({ ...stop, lane: index, at })) }
  })
  if (!any) return { ready: false, more: 0, now: -1, first: "", last: "", lanes: [] }
  const hours = to - from <= 48 * hourMs
  return { ready: true, more: input.more, now: now >= from && now <= to ? place(now) : -1, first: hours ? moment(from) : day(from), last: hours ? moment(to) : day(to), lanes }
}
