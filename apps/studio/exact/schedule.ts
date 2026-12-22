import { collectionOptions, fixedOptions, uiLimits } from "./cardinality.ts"
import { dayMs, dayNumber, dayOf, dayText, dayWords } from "./days.ts"
import { identityTones, type IdentityMark } from "./identity.ts"

export type ScheduleMove = { step: string; available: boolean; reason: string }
export type ScheduleRowInput = { id: string; label: string; detail: string; mark: IdentityMark; limit: number | null }
export type ScheduleBlockInput = { id: string; row: string; start: string; end: string; label: string; tone: string; minutes?: number; problem: string; change: "" | "new" | "moved"; move: ScheduleMove | null }
export type ScheduleNeed = { day: string; have: number; need: number }
export type ScheduleClosed = { row: string; day: string; label: string }
export type ScheduleInput = {
  rows: readonly ScheduleRowInput[]; blocks: readonly ScheduleBlockInput[]; needs: readonly ScheduleNeed[]; closed: readonly ScheduleClosed[]
  from: string; days: 1 | 7 | 14; today: string; locale: string; adds: boolean
}
export type ScheduleBlock = {
  id: string; row: number; col: number; line: number; label: string; hours: string; minutes: number; tone: string; problem: string; change: string
  move: ScheduleMove[]; start: number; end: number; x: number; width: number; before: boolean; after: boolean
}
export type ScheduleCell = { col: number; at: number; closed: string; blocks: ScheduleBlock[] }
export type ScheduleRow = { id: string; at: number; label: string; detail: string; mark: IdentityMark; minutes: number; limit: number; y: number; h: number; cells: ScheduleCell[] }
export type ScheduleDay = { col: number; at: number; day: string; name: string; label: string; full: string; today: boolean; counted: boolean; have: number; need: number; short: number }
export type ScheduleChoice = { id: string; label: string; owner: string; short: string; tone: string; icon: string }
export type ScheduleOptions = { items: ScheduleChoice[]; pills: boolean }
export type ScheduleTick = { x: number; label: string }
export type ScheduleData = {
  ready: boolean; from: string; span: number; title: string; before: string; after: string; today: string; todayCol: number; adds: boolean; low: number; high: number
  height: number; days: ScheduleDay[]; ticks: ScheduleTick[]; rows: ScheduleRow[]; spans: ScheduleOptions; dayChoices: ScheduleOptions; rowChoices: ScheduleOptions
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
const clock = (at: number) => new Date(at).toISOString().slice(11, 16)

export function scheduleView(input: ScheduleInput): ScheduleData {
  const first = dayOf(input.from), today = dayOf(input.today), single = input.days === 1
  if (![1, 7, 14].includes(input.days)) throw RangeError("A schedule shows 1, 7 or 14 days")
  const start = first * dayMs, end = start + input.days * dayMs
  const at = new Map(input.rows.map((row, i) => [row.id, i]))
  if (at.size !== input.rows.length || at.has("")) throw TypeError("Schedule rows need unique ids")
  const rowAt = (id: string) => at.get(id) ?? (() => { throw TypeError("Unknown schedule row " + id) })()
  const colOf = (day: string) => dayOf(day) - first
  const closed = new Map<string, string>(), needs = new Map<number, ScheduleNeed>(), seen = new Set<string>()
  for (const item of input.closed) {
    if (!item.label) throw TypeError("A closed day needs a word")
    closed.set(rowAt(item.row) + ":" + colOf(item.day), item.label)
  }
  for (const item of input.needs) {
    if (![item.have, item.need].every(n => Number.isFinite(n) && n >= 0)) throw RangeError("A day needs a count of what it has and needs")
    if (needs.has(colOf(item.day))) throw TypeError("Repeated need for " + item.day)
    needs.set(colOf(item.day), item)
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
    own.push({ id: block.id, row, col, line, label: block.label, hours: clock(a) + " – " + clock(b), minutes, tone: block.tone, problem: block.problem, change: block.change, move: block.move ? [block.move] : [],
      start: a, end: b, x, width: single ? round(place(b) - x) : 100, before: a < low, after: b > high })
    blocks.set(key, own)
    ends.set(key, free)
    if (a >= start) planned[row]! += minutes
  }
  const name = dayWords(input.locale, { weekday: "short" }), number = dayWords(input.locale, { day: "numeric" }), full = dayWords(input.locale, { weekday: "long", day: "numeric", month: "long", year: "numeric" })
  const days = Array.from({ length: input.days }, (_, col): ScheduleDay => {
    const date = new Date(start + col * dayMs), need = needs.get(col)
    return { col, at: start + col * dayMs, day: dayText(first + col), name: name.format(date), label: number.format(date), full: full.format(date), today: first + col === today,
      counted: need !== undefined, have: need?.have ?? 0, need: need?.need ?? 0, short: need ? Math.max(0, need.need - need.have) : 0 }
  })
  let y = 0
  const rows = input.rows.map((row, i): ScheduleRow => {
    if (row.limit !== null && !(Number.isFinite(row.limit) && row.limit >= 0)) throw RangeError("A row limit is a number of minutes")
    const cells = days.map(({ col, at }): ScheduleCell => ({ col, at, closed: closed.get(i + ":" + col) ?? "", blocks: blocks.get(i + ":" + col) ?? [] }))
    const lines = Math.max(0, ...cells.flatMap(cell => cell.blocks.map(block => block.line + 1))), h = Math.max(rowHeight, lines * blockHeight + 8)
    const made = { id: row.id, at: i, label: row.label, detail: row.detail, mark: row.mark, minutes: planned[i]!, limit: row.limit ?? -1, y, h, cells }
    y += h
    return made
  })
  const range = dayWords(input.locale, { day: "numeric", month: "short", year: "numeric" }), step = (high - low) / 3600000 > 16 ? 4 : 2
  const ticks = single ? Array.from({ length: Math.floor((high - low) / 3600000 / step) + 1 }, (_, i) => low + i * step * 3600000).filter(value => value < high).map(value => ({ x: place(value), label: clock(value) })) : []
  return { ready: true, from: input.from, span: input.days, title: single ? full.format(new Date(start)) : range.formatRange(new Date(start), new Date(end - dayMs)), before: dayText(first - input.days), after: dayText(first + input.days),
    today: input.today, todayCol: days.findIndex(day => day.today), adds: input.adds, low, high, height: y, days, ticks, rows,
    spans: fixedOptions(uiLimits(), choice("1", ""), choice("7", ""), choice("14", "")), dayChoices: collectionOptions(days.map(day => choice(String(day.col), day.full)), uiLimits()), rowChoices: collectionOptions(rows.map(row => choice(String(row.at), row.label)), uiLimits()) }
}
