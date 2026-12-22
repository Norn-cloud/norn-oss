import { localDate } from "./record-model.ts"

export type DateChange = { step: string; startKey: string; endKey: string; available: boolean; reason: string }
export type CalendarRow = { id: string; title: string; status: string; tone: string }
export type CalendarInput = { row: CalendarRow; start: string; end: string; change: DateChange | null }
export type CalendarItem = CalendarRow & { start: number; end: number; ended: boolean; when: string; change: DateChange[] }
export type CalendarPiece = { key: string; item: CalendarItem; from: number; span: number; line: number; first: boolean; last: boolean }
export type CalendarDay = { at: number; label: string; full: string; inside: boolean; today: boolean; count: number; hidden: number }
export type CalendarWeek = { id: string; lines: number; days: CalendarDay[]; pieces: CalendarPiece[] }
export type CalendarView = { ready: boolean; month: string; title: string; before: string; after: string; names: string[]; today: number; items: CalendarItem[]; weeks: CalendarWeek[] }

const dayMs = 86400000
const linesShown = 3
const dayOnly = /^\d{4}-\d{2}-\d{2}$/
const monthOnly = /^\d{4}-(0[1-9]|1[0-2])$/
const number = (day: string) => Date.parse(day + "T00:00:00Z") / dayMs
const text = (value: number) => new Date(value * dayMs).toISOString().slice(0, 10)
const words = (locale: string, options: Intl.DateTimeFormatOptions) => new Intl.DateTimeFormat(locale + "-u-ca-gregory-nu-latn", { timeZone: "UTC", ...options })

function local(value: string) {
  if (dayOnly.test(value)) {
    if (text(number(value)) !== value) throw TypeError("Unreadable calendar day " + value)
    return value
  }
  const date = new Date(value)
  if (!Number.isFinite(date.getTime())) throw TypeError("Unreadable calendar day " + value)
  return [date.getFullYear(), String(date.getMonth() + 1).padStart(2, "0"), String(date.getDate()).padStart(2, "0")].join("-")
}

export function monthWindow(month: string, weekStart: number) {
  if (!monthOnly.test(month)) throw RangeError("Unreadable calendar month " + month)
  if (!Number.isInteger(weekStart) || weekStart < 0 || weekStart > 6) throw RangeError("A week starts on day 0 to 6")
  const first = number(month + "-01"), next = shiftMonth(month, 1), last = number(next + "-01") - 1
  const back = (new Date(first * dayMs).getUTCDay() - weekStart + 7) % 7, from = first - back
  return { from: text(from), to: text(from + Math.ceil((last - from + 1) / 7) * 7 - 1) }
}

export function shiftMonth(month: string, by: number) {
  const [year, at] = month.split("-").map(Number) as [number, number]
  return new Date(Date.UTC(year, at - 1 + by, 1)).toISOString().slice(0, 7)
}

export function calendarView(input: { rows: readonly CalendarInput[]; month: string; today: string; weekStart: number; locale: string }): CalendarView {
  const { from, to } = monthWindow(input.month, input.weekStart), low = number(from), high = number(to), today = local(input.today)
  const seen = new Set<string>()
  const placed = input.rows.flatMap(({ row, start, end, change }) => {
    if (!row.id || seen.has(row.id)) throw TypeError("Repeated calendar record " + row.id)
    seen.add(row.id)
    const a = local(start), b = end && local(end) >= a ? local(end) : a
    if (number(b) < low || number(a) > high) return []
    const when = a === b ? localDate(a, input.locale) : localDate(a, input.locale) + " – " + localDate(b, input.locale)
    return [{ from: number(a), to: number(b), item: { id: row.id, title: row.title, status: row.status, tone: row.tone, start: number(a) * dayMs, end: number(b) * dayMs, ended: end !== "", when, change: change ? [change] : [] } }]
  }).sort((a, b) => a.from - b.from || b.to - a.to || (a.item.id < b.item.id ? -1 : 1))
  const label = words(input.locale, { day: "numeric" }), full = words(input.locale, { weekday: "long", day: "numeric", month: "long", year: "numeric" }), name = words(input.locale, { weekday: "short" })
  const weeks: CalendarWeek[] = []
  for (let week = low; week <= high; week += 7) {
    const free: number[] = [], pieces: CalendarPiece[] = [], counts = Array<number>(7).fill(0), hidden = Array<number>(7).fill(0)
    for (const { item, from, to } of placed) {
      if (to < week || from > week + 6) continue
      const a = Math.max(from, week) - week, b = Math.min(to, week + 6) - week
      for (let day = a; day <= b; day++) counts[day]!++
      let line = free.findIndex(until => until < a)
      if (line < 0) line = free.push(-1) - 1
      free[line] = b
      if (line >= linesShown) { for (let day = a; day <= b; day++) hidden[day]!++; continue }
      pieces.push({ key: item.id + "@" + text(week), item, from: a, span: b - a + 1, line, first: from >= week, last: to <= week + 6 })
    }
    weeks.push({ id: text(week), lines: Math.min(linesShown, free.length), pieces, days: counts.map((count, i): CalendarDay => {
      const day = text(week + i), date = new Date((week + i) * dayMs)
      return { at: (week + i) * dayMs, label: label.format(date), full: full.format(date), inside: day.startsWith(input.month), today: day === today, count, hidden: hidden[i]! }
    }) })
  }
  return { ready: true, month: input.month, title: words(input.locale, { month: "long", year: "numeric" }).format(new Date(input.month + "-01T00:00:00Z")), before: shiftMonth(input.month, -1), after: shiftMonth(input.month, 1),
    names: Array.from({ length: 7 }, (_, i) => name.format(new Date((low + i) * dayMs))), today: number(today) * dayMs, items: placed.map(({ item }) => item), weeks }
}
