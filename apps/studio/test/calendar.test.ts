import { expect, test } from "bun:test"
import { calendarView, monthWindow, shiftMonth, type CalendarInput } from "../exact/calendar.ts"

const entry = (id: string, start: string, end = ""): CalendarInput => ({ row: { id, title: id, status: "", tone: "neutral" }, start, end, change: null })
const view = (rows: CalendarInput[], more = {}) => calendarView({ rows, month: "2026-12", today: "2026-12-22", weekStart: 0, locale: "en", ...more })

test("a month covers whole weeks from the chosen first day", () => {
  expect(monthWindow("2026-12", 0)).toEqual({ from: "2026-11-29", to: "2027-01-02" })
  expect(monthWindow("2026-12", 6)).toEqual({ from: "2026-11-28", to: "2027-01-01" })
  expect(monthWindow("2026-02", 0)).toEqual({ from: "2026-02-01", to: "2026-02-28" })
  expect([shiftMonth("2026-12", 1), shiftMonth("2026-01", -1)]).toEqual(["2027-01", "2025-12"])
  expect(() => monthWindow("2026-13", 0)).toThrow("Unreadable calendar month")
})

test("a period is cut at each week and says which ends are its own", () => {
  const { weeks, items } = view([entry("leave", "2026-12-10", "2026-12-15"), entry("far", "2027-02-01")])
  expect(items.map(item => item.id)).toEqual(["leave"])
  expect(weeks.flatMap(week => week.pieces.map(piece => [week.id, piece.from, piece.span, piece.first, piece.last]))).toEqual([["2026-12-06", 4, 3, true, false], ["2026-12-13", 0, 3, false, true]])
  expect(weeks[1]!.pieces[0]!.item.when).toBe("10 Dec 2026 – 15 Dec 2026")
})

test("overlapping records take their own lines and a full day counts what it hides", () => {
  const { weeks } = view([1, 2, 3, 4, 5].map(i => entry("r" + i, "2026-12-08")).concat(entry("late", "2026-12-09")))
  const week = weeks[1]!
  expect(week.pieces.map(piece => [piece.item.id, piece.line])).toEqual([["r1", 0], ["r2", 1], ["r3", 2], ["late", 0]])
  expect(week.days.map(day => [day.count, day.hidden])).toEqual([[0, 0], [0, 0], [5, 2], [1, 0], [0, 0], [0, 0], [0, 0]])
})

test("dates read in the reader's language and a broken date is refused", () => {
  const arabic = view([entry("a", "2026-12-08")], { locale: "ar", weekStart: 6 })
  expect(arabic.title + arabic.names.join("") + arabic.weeks[1]!.days[0]!.full).not.toMatch(/[A-Za-z]/)
  expect(() => view([entry("a", "2026-02-30")])).toThrow("Unreadable calendar day")
  expect(() => view([entry("a", "2026-12-08"), entry("a", "2026-12-09")])).toThrow("Repeated calendar record")
})

test("a period that ends before it starts still stands on its first day", () => {
  const [item] = view([entry("a", "2026-12-09", "2026-12-08")]).items
  expect(item).toMatchObject({ when: "9 Dec 2026", start: Date.UTC(2026, 11, 9), end: Date.UTC(2026, 11, 9), ended: true })
})
