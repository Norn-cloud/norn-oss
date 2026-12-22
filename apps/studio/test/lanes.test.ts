import { expect, test } from "bun:test"
import { personMark, recordMark, typeIdentity } from "../exact/identity.ts"
import { laneData, type LaneBarInput, type LaneMarkInput } from "../exact/lanes.ts"

const time = (day: number, hour = 0, minute = 0) => new Date(2026, 11, day, hour, minute).getTime()
const till = recordMark(typeIdentity({ type: "treasury.CashAccount", label: "Till" }), { id: "till", name: "Till" })
const mona = personMark({ id: "user:mona", name: "Mona Adel" })
const lane = (id: string) => ({ id, label: id, mark: till })
const mark = (id: string, at: number, more: Partial<LaneMarkInput> = {}): LaneMarkInput => ({ id, lane: "a", at, title: id, detail: "", mark: mona, refused: false, ...more })
const bar = (id: string, start: number | null, end: number | null, more: Partial<LaneBarInput> = {}): LaneBarInput => ({ id, lane: "a", label: id, tone: "neutral", start, end, ...more })
const base = { lanes: [lane("a"), lane("b")], marks: [] as LaneMarkInput[], bars: [] as LaneBarInput[], more: 0, from: time(1), to: time(11), now: time(9), locale: "en" }
const stops = (more: Partial<typeof base>) => laneData({ ...base, ...more }).lanes[0]!.stops

test("bars are cut at the period, stay open while running and never claim a start that is not known", () => {
  const [unknown, early, running] = stops({ bars: [bar("u", null, time(2)), bar("e", time(1) - 86400000, time(6)), bar("r", time(6), null)] })
  expect(unknown).toMatchObject({ x: 0, width: 10, unknown: true, before: true, after: false, hours: 0, minutes: 0, when: "2 Dec 2026, 00:00" })
  expect(early).toMatchObject({ x: 0, width: 50, unknown: false, before: true, hours: 144 })
  expect(running).toMatchObject({ x: 50, width: 30, running: true, after: true, hours: 72, when: "6 Dec 2026, 00:00" })
  expect(stops({ marks: [mark("m", time(3))], bars: [bar("old", time(1) - 9000, time(1) - 1000), bar("late", time(12), time(13))] }).map(stop => stop.id)).toEqual(["m"])
})

test("marks too close to tell apart join into one that opens its own time", () => {
  const joined = stops({ marks: [mark("c", time(5)), mark("a", time(3)), mark("b", time(3, 2), { refused: true })] })
  expect(joined.map(stop => [stop.kind, stop.id, stop.count, stop.mark.initials, stop.refused])).toEqual([["group", "", 2, "", 1], ["mark", "c", 1, "MA", 0]])
  expect(stops({ marks: [mark("a", time(3), { approved: true }), mark("b", time(3, 2), { refused: true }), mark("c", time(5), { approved: true })] }).map(stop => [stop.approved, stop.refused])).toEqual([[1, 1], [1, 0]])
  expect(() => stops({ marks: [mark("a", time(3), { approved: true, refused: true })] })).toThrow("not both")
  expect(joined[0]).toMatchObject({ ids: ["a", "b"], from: time(3), to: time(3, 2), when: "3 Dec 2026, 00:00 – 02:00" })
})

test("a bar may share its id with the mark that started it, and every other id is unique", () => {
  expect(stops({ marks: [mark("x", time(3))], bars: [bar("x", time(3), time(5))] }).map(stop => stop.key)).toEqual(["bar:x", "mark:x"])
  expect(() => stops({ marks: [mark("x", time(3)), mark("x", time(4))] })).toThrow("unique among marks")
  expect(() => stops({ marks: [mark("x", time(3), { lane: "none" })] })).toThrow("Unknown lane none")
  expect(() => stops({ bars: [bar("x", time(5), time(3))] })).toThrow("ordered time")
  expect(() => laneData({ ...base, lanes: Array.from({ length: 13 }, (_, i) => lane("l" + i)) })).toThrow("at most 12")
})

test("lanes without anything in the period draw nothing", () => {
  expect(laneData({ ...base, more: 4, marks: [mark("m", time(20))] })).toEqual({ ready: false, more: 0, now: -1, first: "", last: "", lanes: [] })
  expect(laneData({ ...base, marks: [mark("m", time(3))] })).toMatchObject({ ready: true, now: 80, first: "1 Dec 2026", last: "11 Dec 2026" })
})

test("a mark that repeats its own lane keeps the colour and leaves the name to the lane", () => {
  const own = laneData({ ...base, lanes: [{ id: "a", label: "Mona Adel", mark: mona }], marks: [mark("m", time(3))] }).lanes[0]!
  expect([own.mark.initials, own.stops[0]!.mark.initials, own.stops[0]!.mark.tone]).toEqual(["MA", "", mona.tone])
})

test("stages too narrow to see join into one that opens its own time, and a wide or running one stays", () => {
  const drawn = stops({ bars: [bar("a", time(2), time(2, 1)), bar("b", time(2, 1), time(2, 3), { tone: "indigo" }), bar("c", time(2, 3), time(2, 4)), bar("wide", time(3), time(5)), bar("far", time(6), time(6, 1)), bar("now", time(8, 23), null)] })
  expect(drawn.map(stop => [stop.kind, stop.id, stop.count])).toEqual([["stages", "", 3], ["bar", "wide", 1], ["bar", "far", 1], ["bar", "now", 1]])
  expect(drawn[0]).toMatchObject({ ids: ["a", "b", "c"], from: time(2), to: time(2, 4), tone: "neutral", when: "2 Dec 2026, 00:00 – 04:00" })
})

test("the number drawn depends on the width and not on the number of stages", () => {
  const many = (n: number) => stops({ bars: Array.from({ length: n }, (_, i) => bar("s" + i, time(1) + i * (864000000 / n), time(1) + (i + 0.9) * (864000000 / n))) })
  expect(many(5000).reduce((sum, stop) => sum + stop.count, 0)).toBe(5000)
  expect([many(500).length < 60, many(5000).length < 60]).toEqual([true, true])
  const phone = laneData({ ...base, width: 300, marks: [mark("a", time(3)), mark("b", time(4))] }).lanes[0]!.stops
  expect(phone.map(stop => stop.count)).toEqual([2])
  expect(stops({ marks: [mark("a", time(3)), mark("b", time(4))] }).map(stop => stop.count)).toEqual([1, 1])
  expect(() => laneData({ ...base, width: 0 })).toThrow("the width they are drawn in")
})
