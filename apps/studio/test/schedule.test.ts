import { expect, test } from "bun:test"
import { hiddenMark } from "../exact/identity.ts"
import { scheduleView, type ScheduleBlockInput, type ScheduleInput } from "../exact/schedule.ts"

const row = (id: string, limit: number | null = null) => ({ id, label: id, detail: "", mark: hiddenMark, limit })
const block = (id: string, who: string, start: string, end: string, more: Partial<ScheduleBlockInput> = {}): ScheduleBlockInput => ({ id, row: who, start, end, label: id, tone: "blue", problem: "", change: "", move: null, ...more })
const view = (blocks: ScheduleBlockInput[], more: Partial<ScheduleInput> = {}) => scheduleView({ rows: [row("a", 480), row("b")], blocks, needs: [], closed: [], from: "2026-12-20", days: 7, today: "2026-12-22", locale: "en", adds: false, ...more })

test("a night block stands on its start day and its whole length counts there", () => {
  const { rows } = view([block("n", "a", "2026-12-22T22:00", "2026-12-23T06:00"), block("paid", "a", "2026-12-21T09:00", "2026-12-21T17:00", { minutes: 450 })])
  expect(rows[0]!.cells.map(cell => cell.blocks.map(item => item.id))).toEqual([[], ["paid"], ["n"], [], [], [], []])
  expect([rows[0]!.minutes, rows[0]!.limit, rows[1]!.minutes, rows[1]!.limit]).toEqual([930, 480, 0, -1])
  expect(rows[0]!.cells[2]!.blocks[0]!.hours).toBe("22:00 – 06:00")
})

test("two blocks in one cell stack and make the row taller, and the next row starts below it", () => {
  const { rows, height } = view([block("late", "a", "2026-12-22T18:00", "2026-12-22T20:00"), block("early", "a", "2026-12-22T09:00", "2026-12-22T12:00")])
  expect(rows[0]!.cells[2]!.blocks.map(item => [item.id, item.line])).toEqual([["early", 0], ["late", 1]])
  expect([rows[0]!.h, rows[1]!.y, height]).toEqual([104, 104, 164])
})

test("a day says how many it is short only where a need is known", () => {
  const { days, rows, todayCol } = view([], { needs: [{ day: "2026-12-21", have: 4, need: 6 }, { day: "2026-12-22", have: 7, need: 6 }], closed: [{ row: "b", day: "2026-12-23", label: "Not available" }] })
  expect(days.slice(0, 3).map(day => [day.counted, day.short])).toEqual([[false, 0], [true, 2], [true, 0]])
  expect(rows[1]!.cells.map(cell => cell.closed)).toEqual(["", "", "", "Not available", "", "", ""])
  expect(todayCol).toBe(2)
})

test("one day runs along the hours, shares lines and keeps a night's tail out of the day's total", () => {
  const { rows, low, high, ticks } = view([block("tail", "a", "2026-12-21T22:00", "2026-12-22T06:00"), block("day", "a", "2026-12-22T09:00", "2026-12-22T17:00"), block("over", "a", "2026-12-22T12:00", "2026-12-22T14:00")], { from: "2026-12-22", days: 1 })
  expect([new Date(low).toISOString(), new Date(high).toISOString()]).toEqual(["2026-12-22T00:00:00.000Z", "2026-12-22T18:00:00.000Z"])
  expect(rows[0]!.cells[0]!.blocks.map(item => [item.id, item.line, item.x, item.width, item.before])).toEqual([["tail", 0, 0, 33.333, true], ["day", 0, 50, 44.444, false], ["over", 1, 66.667, 11.111, false]])
  expect([rows[0]!.minutes, ticks[0]!.label]).toEqual([600, "00:00"])
})

test("the period steps by its own length and unusable input is refused", () => {
  const { before, after } = view([], { days: 14 })
  expect([before, after]).toEqual(["2026-12-06", "2027-01-03"])
  expect(() => view([block("x", "a", "2026-12-22T17:00", "2026-12-22T09:00")])).toThrow("ends after it starts")
  expect(() => view([block("x", "z", "2026-12-22T09:00", "2026-12-22T17:00")])).toThrow("Unknown schedule row")
  expect(() => view([block("x", "a", "2026-12-22T09:00Z", "2026-12-22T17:00")])).toThrow("local day and time")
  expect(() => view([block("x", "a", "2026-12-22T09:00", "2026-12-22T17:00", { tone: "rose" })])).toThrow("Unknown block tone")
  expect(() => view([], { rows: [row("a"), row("a")] })).toThrow("unique ids")
})

test("needs per shift add up in the day's header and keep their own rows", () => {
  const { days, shifts } = view([], { needs: [{ day: "2026-12-21", shift: "Morning", have: 4, need: 3 }, { day: "2026-12-21", shift: "Night", have: 0, need: 1 }] })
  expect([days[1]!.have, days[1]!.need, days[1]!.short, days[2]!.counted]).toEqual([4, 4, 1, false])
  expect(shifts.map(shift => [shift.label, shift.seats[1]!.short, shift.seats[2]!.counted])).toEqual([["Morning", 0, false], ["Night", 1, false]])
  expect(() => view([], { needs: [{ day: "2026-12-21", shift: "Night", have: 0, need: 1 }, { day: "2026-12-21", shift: "Night", have: 1, need: 1 }] })).toThrow("Repeated need")
})

test("the old place of a block is not counted and can't be moved", () => {
  const { rows } = view([block("old", "a", "2026-12-22T09:00", "2026-12-22T17:00", { change: "was", move: { step: "m", available: true, reason: "" } })])
  expect([rows[0]!.minutes, rows[0]!.cells[2]!.blocks[0]!.move]).toEqual([0, []])
})

test("a row near its limit, a weekend and a refused cell are marked", () => {
  const { rows, days } = view([block("day", "a", "2026-12-22T09:00", "2026-12-22T16:00")], { rows: [{ ...row("a", 480), near: 420 }, { ...row("b", 480), near: 420 }], weekend: [5, 6], stops: [{ row: "b", day: "2026-12-23", reason: "Needs rest" }] })
  expect(rows.map(item => item.near)).toEqual([true, false])
  expect(days.map(day => day.weekend)).toEqual([false, false, false, false, false, true, true])
  expect(rows[1]!.cells[3]!.stop).toBe("Needs rest")
})

test("a schedule says that something can move only when a block shown has an action for it", () => {
  const step = { step: "move", available: true, reason: "" }
  expect(view([block("s", "a", "2026-12-21T09:00", "2026-12-21T17:00")]).moves).toBe(false)
  expect(view([block("s", "a", "2026-12-21T09:00", "2026-12-21T17:00", { move: { ...step, available: false, reason: "role" } })]).moves).toBe(false)
  expect(view([block("s", "a", "2026-12-21T09:00", "2026-12-21T17:00", { move: step })], { counts: "People on shift" })).toMatchObject({ moves: true, counts: "People on shift" })
})
