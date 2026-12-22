import { expect, test } from "bun:test"
import { hiddenMark, personMark } from "../exact/identity.ts"
import { noMark, stripData, timelineData, timelineHeights, type TimelineInput } from "../exact/timeline.ts"

const time = (day: number, hour = 9, minute = 0) => new Date(2026, 11, day, hour, minute).getTime()
const event = (id: string, at: number | string, more: Partial<TimelineInput> = {}): TimelineInput =>
  ({ id, at, title: id, detail: "", mark: hiddenMark, refused: false, fold: "", ...more })
const base = { locale: "en", now: time(22, 18), open: [] as string[], foldTitle: (events: readonly TimelineInput[]) => "Changed " + events.length }
const outline = (events: TimelineInput[], more = {}) => timelineData(events, { ...base, ...more }).rows.map(row => row.kind + ":" + (row.title || row.time || row.count))

test("a plain event is no stop and never folds, and equal minutes show seconds in an ungrouped line", () => {
  const events = [event("a", time(22, 9) + 9000), event("b", time(22, 9)), event("c", time(22, 8)), event("d", "2026-12-20", { plain: true, fold: "x" })]
  const { rows, count } = timelineData(events, { ...base, grouped: false })
  expect(rows.map(row => [row.stop, row.plain, row.time])).toEqual([[0, false, "09:00:09"], [1, false, "09:00:00"], [2, false, "08:00"], [-1, true, ""]])
  expect(count).toBe(3)
  expect(outline(["e", "f", "g"].map(id => event(id, "2026-12-20", { plain: true, fold: "x" })))).toEqual(["day:3", "event:e", "event:f", "event:g"])
})

test("events are newest first under their day, with today and yesterday named", () => {
  const { rows } = timelineData([event("b", time(21)), event("a", time(22)), event("c", "2026-12-21")], base)
  expect(rows.map(row => [row.kind, row.near, row.title])).toEqual([["day", "today", ""], ["event", "today", "a"], ["day", "yesterday", ""], ["event", "yesterday", "b"], ["event", "yesterday", "c"]])
  expect(rows.map(row => row.time)).toEqual(["", "09:00", "", "09:00", ""])
})

test("events with one key fold while each is within an hour of the next, whatever happens between them", () => {
  const same = [1, 2, 3, 4].map(i => event("s" + i, time(22, 9, 50 - i), { fold: "till" }))
  expect(outline(same)).toEqual(["day:4", "fold:Changed 4"])
  expect(outline(same, { open: ["fold:s4"] })).toEqual(["day:4", "fold:Changed 4", "event:s1", "event:s2", "event:s3", "event:s4"])
  expect(outline(same.map((item, i) => i === 1 ? { ...item, refused: true } : item))).toEqual(["day:4", "fold:Changed 3", "event:s2"])
  const signed = same.map((item, i) => i === 1 ? { ...item, approved: true } : item)
  expect(outline(signed)).toEqual(["day:4", "fold:Changed 3", "event:s2"])
  expect(timelineData(signed, base).rows.map(row => row.approved)).toEqual([false, false, true])
  expect(() => timelineData([event("both", time(22), { refused: true, approved: true })], base)).toThrow("not both")
  const mixed = [event("a", time(22, 11, 2), { fold: "till", mark: personMark({ id: "user:mona", name: "Mona Adel" }) }), event("x", time(22, 11), { fold: "other" }), event("b", time(22, 10, 2), { fold: "till", mark: personMark({ id: "user:sam", name: "Sam Reed" }) }), event("c", time(22, 9, 1), { fold: "till" })]
  expect(outline(mixed)).toEqual(["day:4", "fold:Changed 2", "event:x", "event:c"])
  const fold = timelineData(mixed, base).rows[1]!
  expect([fold.time, fold.count, fold.mark]).toEqual(["11:02", 2, noMark])
})

test("a quiet gap counts from the oldest event above it, and an hour heading counts what stands under it", () => {
  const gaps = [event("a", time(22, 12), { fold: "k" }), event("x", time(22, 11, 50)), event("b", time(22, 11, 10), { fold: "k" }), event("c", time(22, 9, 5))]
  expect(outline(gaps)).toEqual(["day:4", "fold:Changed 2", "event:x", "quiet:2", "event:c"])
  const busy = Array.from({ length: 12 }, (_, i) => event("e" + i, time(22, 11, 5) - i * 600000, { fold: i < 4 ? "k" : "" }))
  expect(timelineData(busy, base).rows.filter(row => row.kind === "hour").map(row => [row.time, row.count])).toEqual([["11:00", 4], ["10:00", 3], ["09:00", 5]])
})

test("quiet hours and days are stated only when the caller knows the record is whole", () => {
  const events = [event("a", time(22, 15)), event("b", time(22, 9)), event("c", time(18))]
  expect(outline(events)).toEqual(["day:2", "event:a", "quiet:6", "event:b", "quiet:3", "day:1", "event:c"])
  expect(outline(events, { quiet: false })).toEqual(["day:2", "event:a", "event:b", "day:1", "event:c"])
  expect(outline(events, { grouped: false })).toEqual(["event:a", "event:b", "event:c"])
  expect(outline([event("a", time(22, 15)), event("d", "2026-12-22")])).toEqual(["day:2", "event:a", "event:d"])
})

test("a busy day gets hour headings with their counts", () => {
  const { rows } = timelineData(Array.from({ length: 14 }, (_, i) => event("e" + i, time(22, i < 9 ? 11 : 10, 50 - i))), base)
  expect(rows.filter(row => row.kind === "hour").map(row => [row.time, row.count])).toEqual([["11:00", 9], ["10:00", 5]])
})

test("a big set returns only the rows near the scroll position, in place", () => {
  const events = Array.from({ length: 10000 }, (_, i) => event("e" + i, time(22) - i * 420000))
  const whole = timelineData(events, base), part = timelineData(events, { ...base, top: 200000 })
  expect(part.rows.length).toBeLessThan(150)
  expect([part.height, part.count]).toEqual([whole.height, 10000])
  expect(part.rows).toEqual(whole.rows.filter(row => row.y >= part.from && row.y < part.to))
  expect(whole.rows.every((row, i) => row.y === (i ? whole.rows[i - 1]!.y + timelineHeights[whole.rows[i - 1]!.kind] : 0))).toBe(true)
  expect(timelineData(events, { ...base, top: 9e9 }).to).toBe(whole.height)
})

test("repeated ids and unreadable times are refused", () => {
  expect(() => timelineData([event("a", time(1)), event("a", time(2))], base)).toThrow("unique ids")
  expect(() => timelineData([event("a", "2026-13-40")], base)).toThrow("Unreadable event day")
  expect(() => timelineData([event("a", Number.NaN)], base)).toThrow("Unreadable event time")
})

test("a strip counts every event once, marks refusals and picks its own step", () => {
  const strip = stripData({ locale: "en", from: time(1, 0), to: time(15, 0), events: [{ at: time(1, 0), refused: false }, { at: time(1, 23, 59), refused: true }, { at: time(14, 12), refused: false }, { at: time(20), refused: true }] })
  expect(strip.bars.length).toBe(14)
  expect([strip.bars[0]!.count, strip.bars[0]!.refused, strip.bars[13]!.count]).toEqual([2, 1, 1])
  expect(strip.bars.reduce((sum, bar) => sum + bar.count, 0)).toBe(3)
  expect(strip.bars[0]!.h).toBeGreaterThan(strip.bars[13]!.h)
  expect([strip.bars[0]!.until, strip.last]).toEqual([strip.bars[0]!.label, strip.bars[13]!.label])
  const hours = stripData({ locale: "en", from: time(1, 9), to: time(1, 14), events: [{ at: time(1, 12, 18), refused: false }], picked: { count: 7, refused: 1, first: "11:32", last: "12:15" } })
  expect(hours.bars.map(bar => bar.until.slice(-5))).toEqual(["10:00", "11:00", "12:00", "13:00", "14:00"])
  expect(hours.bars[3]!.until.startsWith(hours.bars[2]!.day + ", ")).toBe(true)
  expect(hours.picked).toEqual([{ count: 7, refused: 1, first: "11:32", last: "12:15" }])
  expect(() => stripData({ locale: "en", from: time(1, 9), to: time(1, 14), events: [], picked: { count: 1, refused: 2, first: "", last: "" } })).toThrow("whole counts")
  const steps = [[time(1, 0), time(2, 0)], [time(1, 0), new Date(2027, 2, 31).getTime()], [time(1, 0), new Date(2028, 11, 1).getTime()]].map(([from, to]) => stripData({ locale: "en", from: from!, to: to!, events: [{ at: from!, refused: false }] }).bars.length)
  expect(steps).toEqual([24, 18, 24])
  const arabic = stripData({ locale: "ar", from: time(1, 0), to: time(15, 0), events: [{ at: time(1, 0), refused: false }] })
  expect(arabic.first).toContain("ديسمبر")
  expect(stripData({ locale: "en", from: time(1), to: time(2), events: [] })).toMatchObject({ ready: false, bars: [] })
})
