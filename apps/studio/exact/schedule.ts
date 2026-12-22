import { collectionOptions, fixedOptions, uiLimits } from "./cardinality.ts"
import { dayMs, dayNumber, dayOf, dayText, dayWords } from "./days.ts"
import { identityTones, type IdentityMark } from "./identity.ts"

export type ScheduleMove = { step: string; available: boolean; reason: string }
export type ScheduleRowInput = { id: string; label: string; detail: string; mark: IdentityMark; limit: number | null; near?: number }
export type ScheduleBlockInput = { id: string; row: string; start: string; end: string; label: string; tone: string; minutes?: number; problem: string; change: "" | "new" | "moved" | "was"; move: ScheduleMove | null; locked?: boolean }
export type ScheduleNeed = { day: string; have: number; need: number; shift?: string }
export type ScheduleClosed = { row: string; day: string; label: string }
export type ScheduleStop = { row: string; day: string; reason: string }
export type ScheduleInput = {
  rows: readonly ScheduleRowInput[]; blocks: readonly ScheduleBlockInput[]; needs: readonly ScheduleNeed[]; closed: readonly ScheduleClosed[]
  from: string; days: 1 | 7 | 14; today: string; locale: string; adds: boolean
  counts?: string; swaps?: boolean; locks?: boolean; stops?: readonly ScheduleStop[]; weekend?: readonly number[]
}
export type ScheduleBlock = {
  id: string; row: number; col: number; line: number; label: string; hours: string; minutes: number; tone: string; problem: string; change: string; locked: boolean
  move: ScheduleMove[]; start: number; end: number; x: number; width: number; before: boolean; after: boolean
}
export type ScheduleCell = { col: number; at: number; closed: string; stop: string; weekend: boolean; blocks: ScheduleBlock[] }
export type ScheduleRow = { id: string; at: number; label: string; detail: string; mark: IdentityMark; minutes: number; limit: number; near: boolean; y: number; h: number; cells: ScheduleCell[] }
export type ScheduleDay = { col: number; at: number; day: string; name: string; label: string; full: string; plain: string; today: boolean; weekend: boolean; counted: boolean; have: number; need: number; short: number }
export type ScheduleSeat = { col: number; counted: boolean; have: number; need: number; short: number }
export type ScheduleShift = { id: string; label: string; seats: ScheduleSeat[] }
export type ScheduleChoice = { id: string; label: string; owner: string; short: string; tone: string; icon: string }
export type ScheduleOptions = { items: ScheduleChoice[]; pills: boolean }
export type ScheduleTick = { x: number; label: string }
export type ScheduleData = {
  ready: boolean; from: string; span: number; title: string; before: string; after: string; today: string; todayCol: number; adds: boolean; counts: string; moves: boolean; swaps: boolean; locks: boolean; low: number; high: number
  height: number; days: ScheduleDay[]; ticks: ScheduleTick[]; rows: ScheduleRow[]; shifts: ScheduleShift[]; spans: ScheduleOptions; dayChoices: ScheduleOptions; rowChoices: ScheduleOptions
}

const minuteMs = 60000
const blockHeight = 48
const rowHeight = 60
const wall = /^(\d{4}-\d{2}-\d{2})T([01]\d|2[0-3]):([0-5]\d)$/
const round = (value: number) => Number(value.toFixed(3))

export function wallTime(value: string) {
  const found = wall.exec(value)
  if (!found) throw TypeError("A shift needs a local day and time, not " + value)
  return dayOf(found[1]!) * dayMs + (Number(found[2]) * 60 + Number(found[3])) * minuteMs
}

const choice = (id: string, label: string): ScheduleChoice => ({ id, label, owner: "", short: "", tone: "", icon: "" })
const seat = (col: number, need: ScheduleNeed | undefined): ScheduleSeat => ({ col, counted: need !== undefined, have: need?.have ?? 0, need: need?.need ?? 0, short: need ? Math.max(0, need.need - need.have) : 0 })
const clock = (at: number) => new Date(at).toISOString().slice(11, 16)

export function scheduleView(input: ScheduleInput): ScheduleData {
  const first = dayOf(input.from), today = dayOf(input.today), single = input.days === 1
  if (![1, 7, 14].includes(input.days)) throw RangeError("A schedule shows 1, 7 or 14 days")
  const start = first * dayMs, end = start + input.days * dayMs
  const at = new Map(input.rows.map((row, i) => [row.id, i]))
  if (at.size !== input.rows.length || at.has("")) throw TypeError("Schedule rows need unique ids")
  const rowAt = (id: string) => at.get(id) ?? (() => { throw TypeError("Unknown schedule row " + id) })()
  const colOf = (day: string) => dayOf(day) - first
  const closed = new Map<string, string>(), stops = new Map<string, string>(), needs = new Map<string, ScheduleNeed>(), shifts = new Set<string>(), seen = new Set<string>()
  for (const item of input.closed) {
    if (!item.label) throw TypeError("A closed day needs a word")
    closed.set(rowAt(item.row) + ":" + colOf(item.day), item.label)
  }
  for (const item of input.stops ?? []) {
    if (!item.reason) throw TypeError("A refused cell needs a reason")
    stops.set(rowAt(item.row) + ":" + colOf(item.day), item.reason)
  }
  for (const item of input.needs) {
    const shift = item.shift ?? "", key = shift + ":" + colOf(item.day)
    if (![item.have, item.need].every(n => Number.isFinite(n) && n >= 0)) throw RangeError("A day needs a count of what it has and needs")
    if (needs.has(key)) throw TypeError("Repeated need for " + item.day + (shift && " " + shift))
    needs.set(key, item)
    if (shift) shifts.add(shift)
  }
  const placed = input.blocks.flatMap(block => {
    if (!block.id || seen.has(block.id)) throw TypeError("Repeated schedule block " + block.id)
    seen.add(block.id)
    if (block.tone !== "neutral" && !(identityTones as readonly string[]).includes(block.tone)) throw TypeError("Unknown block tone " + block.tone)
    const row = rowAt(block.row), a = wallTime(block.start), b = wallTime(block.end), minutes = block.minutes ?? (b - a) / minuteMs
    if (b <= a) throw RangeError("A block ends after it starts " + block.id)
    if (!Number.isFinite(minutes) || minutes < 0) throw RangeError("A block needs its length in minutes " + block.id)
    if (single ? b <= start || a >= end : a < start || a >= end) return []
    return [{ row, a, b, minutes, block }]
  }).sort((x, y) => x.a - y.a || x.b - y.b || (x.block.id < y.block.id ? -1 : 1))
  const low = single ? Math.floor(Math.min(start + 8 * 3600000, ...placed.map(item => Math.max(start, item.a))) / 3600000) * 3600000 : start
  const high = single ? Math.ceil(Math.max(start + 18 * 3600000, ...placed.map(item => Math.min(end + 12 * 3600000, item.b))) / 3600000) * 3600000 : end
  const place = (value: number) => round((Math.min(high, Math.max(low, value)) - low) / (high - low) * 100)
  const blocks = new Map<string, ScheduleBlock[]>(), ends = new Map<string, number[]>(), planned = input.rows.map(() => 0)
  for (const { row, a, b, minutes, block } of placed) {
    const col = single ? 0 : Math.floor((a - start) / dayMs), key = row + ":" + col
    const own = blocks.get(key) ?? [], free = ends.get(key) ?? []
    let line = single ? free.findIndex(until => until <= a) : own.length
    if (line < 0) line = free.length
    free[line] = b
    const x = single ? place(a) : 0
    own.push({ id: block.id, row, col, line, label: block.label, hours: clock(a) + " – " + clock(b), minutes, tone: block.tone, problem: block.problem, change: block.change, locked: block.locked ?? false, move: block.move && block.change !== "was" ? [block.move] : [],
      start: a, end: b, x, width: single ? round(place(b) - x) : 100, before: a < low, after: b > high })
    blocks.set(key, own)
    ends.set(key, free)
    if (a >= start && block.change !== "was") planned[row]! += minutes
  }
  const name = dayWords(input.locale, { weekday: "short" }), number = dayWords(input.locale, { day: "numeric" }), full = dayWords(input.locale, { weekday: "long", day: "numeric", month: "long", year: "numeric" }), plain = dayWords(input.locale, { weekday: "long", day: "numeric", month: "long" })
  const days = Array.from({ length: input.days }, (_, col): ScheduleDay => {
    const date = new Date(start + col * dayMs), parts = [...shifts].map(shift => seat(col, needs.get(shift + ":" + col))).filter(part => part.counted), whole = needs.get(":" + col)
    const sum = (key: "have" | "need" | "short") => parts.reduce((total, part) => total + part[key], 0)
    const own = whole || !parts.length ? seat(col, whole) : { col, counted: true, have: sum("have"), need: sum("need"), short: sum("short") }
    return { ...own, at: start + col * dayMs, day: dayText(first + col), name: name.format(date), label: number.format(date), full: full.format(date), plain: plain.format(date), today: first + col === today, weekend: (input.weekend ?? []).includes(date.getUTCDay()) }
  })
  let y = 0
  const rows = input.rows.map((row, i): ScheduleRow => {
    if (row.limit !== null && !(Number.isFinite(row.limit) && row.limit >= 0)) throw RangeError("A row limit is a number of minutes")
    const cells = days.map(({ col, at, weekend }): ScheduleCell => ({ col, at, weekend, stop: stops.get(i + ":" + col) ?? "", closed: closed.get(i + ":" + col) ?? "", blocks: blocks.get(i + ":" + col) ?? [] }))
    const lines = Math.max(0, ...cells.flatMap(cell => cell.blocks.map(block => block.line + 1))), h = Math.max(rowHeight, lines * blockHeight + 8)
    const made = { id: row.id, at: i, label: row.label, detail: row.detail, mark: row.mark, minutes: planned[i]!, limit: row.limit ?? -1, near: row.near !== undefined && planned[i]! >= row.near && (row.limit === null || planned[i]! <= row.limit), y, h, cells }
    y += h
    return made
  })
  const range = dayWords(input.locale, { day: "numeric", month: "short", year: "numeric" }), step = (high - low) / 3600000 > 16 ? 4 : 2
  const ticks = single ? Array.from({ length: Math.floor((high - low) / 3600000 / step) + 1 }, (_, i) => low + i * step * 3600000).filter(value => value < high).map(value => ({ x: place(value), label: clock(value) })) : []
  return { ready: true, from: input.from, span: input.days, title: single ? full.format(new Date(start)) : range.formatRange(new Date(start), new Date(end - dayMs)), before: dayText(first - input.days), after: dayText(first + input.days),
    today: input.today, todayCol: days.findIndex(day => day.today), adds: input.adds, counts: input.counts ?? "", moves: placed.some(({ block }) => block.change !== "was" && block.move?.available === true), swaps: input.swaps ?? false, locks: input.locks ?? false, low, high, height: y, days, ticks, rows, shifts: [...shifts].map(shift => ({ id: shift, label: shift, seats: days.map(day => seat(day.col, needs.get(shift + ":" + day.col))) })),
    spans: fixedOptions(uiLimits(), choice("1", ""), choice("7", ""), choice("14", "")), dayChoices: collectionOptions(days.map(day => choice(String(day.col), day.full)), uiLimits()), rowChoices: collectionOptions(rows.map(row => choice(String(row.at), row.label)), uiLimits()) }
}
