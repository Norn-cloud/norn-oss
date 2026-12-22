import { expect, test } from "bun:test"
import { dateLine, limitBar, partsBar, trendLine, twoMarks } from "../exact/figure.ts"

const show = (value: number) => "$" + value.toFixed(2)
const secret = "7331"
const blank = (data: unknown) => { expect(data).toMatchObject({ ready: false }); expect(JSON.stringify(data)).not.toContain(secret) }

test("a limit bar states the room left, a full limit and what is over", () => {
  expect(limitBar({ value: 25, limit: 100, show })).toEqual({ ready: true, state: "under", value: "$25.00", limit: "$100.00", gap: "$75.00", fill: 25, mark: 100 })
  expect(limitBar({ value: 100, limit: 100, show })).toMatchObject({ state: "at", gap: "", fill: 100, mark: 100 })
  expect(limitBar({ value: 125, limit: 100, show })).toMatchObject({ state: "over", gap: "$25.00", fill: 100, mark: 80 })
})

test("parts add up to the whole, name the rest and mark the whole when they pass it", () => {
  const parts = partsBar({ total: 100, parts: [{ id: "paid", label: "Paid", value: 60 }, { id: "held", label: "Held", value: 0, tone: "amber" }], show })
  expect(parts).toMatchObject({ ready: true, total: "$100.00", rest: "$40.00", over: "", mark: 100 })
  expect(parts.parts.map(part => [part.id, part.share, part.tone, part.shown])).toEqual([["paid", 60, "indigo", "$60.00"], ["held", 0, "amber", "$0.00"]])
  expect(partsBar({ total: 100, parts: [{ id: "paid", label: "Paid", value: 125 }], show })).toMatchObject({ rest: "", over: "$25.00", mark: 80 })
  expect(partsBar({ total: 0.3, parts: [{ id: "a", label: "A", value: 0.1 }, { id: "b", label: "B", value: 0.2 }], show })).toMatchObject({ rest: "", over: "" })
})

test("a trend keeps every exact value and marks the current point", () => {
  const trend = trendLine({ points: [{ id: "a", label: "Oct", value: 10 }, { id: "b", label: "Nov", value: 30 }, { id: "c", label: "Dec", value: 20 }], current: "b", show })
  expect(trend).toMatchObject({ ready: true, current: 1, turn: "up", change: "$20.00", since: "Oct", low: "$10.00", high: "$30.00" })
  expect(trendLine({ points: [{ id: "a", label: "Oct", value: 10 }, { id: "b", label: "Nov", value: 10 }], current: "b", show })).toMatchObject({ turn: "same", change: "", since: "Oct" })
  expect(trendLine({ points: [{ id: "a", label: "Oct", value: 10 }, { id: "b", label: "Nov", value: 5 }], current: "a", show })).toMatchObject({ turn: "", change: "", since: "" })
  expect(trend.stops.map(stop => stop.shown)).toEqual(["$10.00", "$30.00", "$20.00"])
  expect(trend.stops[1]!.y).toBeLessThan(trend.stops[2]!.y)
  expect(trend.line.under).toStartWith("polygon(")
  expect(() => trendLine({ points: [{ id: "a", label: "Oct", value: 10 }], current: "z", show })).toThrow("Unknown current point z")
})

test("two marks keep expected in the middle of ten percent either side, so a small gap looks small", () => {
  const marks = twoMarks({ expected: 5000, actual: 4985, show })
  expect(marks).toMatchObject({ ready: true, state: "less", gap: "$15.00", expected: "$5000.00", actual: "$4985.00", low: "$4500.00", high: "$5500.00", from: 50, to: 48.5, span: 1.5, allowed: "", broken: false, room: 0 })
  expect(twoMarks({ expected: 5, actual: 5, show })).toMatchObject({ state: "same", gap: "", span: 0, from: 50, to: 50 })
  expect(twoMarks({ expected: 5000, actual: 5500, show })).toMatchObject({ high: "$5500.00", to: 100 })
  expect(twoMarks({ expected: 5000, actual: 3800, show })).toMatchObject({ low: "$3500.00", high: "$6500.00", to: 10, broken: false })
  expect(twoMarks({ expected: -50, actual: -52, show })).toMatchObject({ low: "$-55.00", high: "$-45.00", to: 30 })
  expect(twoMarks({ expected: 0, actual: 0, show })).toMatchObject({ from: 50, to: 50 })
  expect(twoMarks({ expected: 0, actual: 8, show })).toMatchObject({ low: "$-8.00", high: "$8.00", to: 100 })
})

test("a declared difference sets the scale and only a gap past it breaks the limit", () => {
  const at = (actual: number, allowed: number | null = 20) => twoMarks({ expected: 5000, actual, allowed, show })
  expect(at(4985)).toMatchObject({ low: "$4960.00", high: "$5040.00", allowed: "$20.00", room: 50, to: 31.25, broken: false })
  expect(at(4980).broken).toBe(false)
  expect(at(4979)).toMatchObject({ broken: true, low: "$4960.00" })
  expect(at(5100)).toMatchObject({ broken: true, low: "$4880.00", high: "$5120.00", room: 16.667 })
  expect(at(4999, 0)).toMatchObject({ broken: true, allowed: "$0.00", room: 0, low: "$4500.00" })
  expect(at(4985, null)).toEqual(twoMarks({ expected: 5000, actual: 4985, show }))
  expect(() => at(4985, -1)).toThrow("An allowed difference is zero or more")
})

test("a date line orders its dates, places today and opens on the next one", () => {
  const dates = dateLine({ now: "2026-12-10T09:00:00Z", locale: "en", dates: [
    { id: "due", label: "Due", at: "2026-12-20" }, { id: "sent", label: "Sent", at: "2026-12-01" },
    { id: "check", label: "Check", at: "2026-12-10" }, { id: "none", label: "Received", at: null }] })
  expect(dates.stops.map(stop => [stop.id, stop.place])).toEqual([["sent", "past"], ["check", "today"], ["due", "ahead"]])
  expect([dates.next, dates.nowAt]).toEqual([1, dates.stops[1]!.x])
  expect(dates.stops.reduce((sum, stop) => sum + stop.width, 0)).toBeCloseTo(100, 1)
  expect([dates.now, dates.stops[0]!.shown]).toEqual(["10 Dec 2026", "1 Dec 2026"])
  const told = dateLine({ now: "2026-12-10T09:00:00Z", locale: "en", focus: "due", dates: [{ id: "sent", label: "Sent", at: "2026-12-01" }, { id: "check", label: "Check", at: "2026-12-10" }, { id: "due", label: "Due", at: "2026-12-20" }] })
  expect([told.next, told.days]).toEqual([2, 10])
  const past = dateLine({ now: "2027-01-01T00:00:00Z", locale: "en", dates: [{ id: "a", label: "A", at: "2026-12-01" }, { id: "b", label: "B", at: "2026-12-02" }] })
  expect([past.next, past.nowAt, past.days]).toEqual([1, 100, -30])
  expect(dates.days).toBe(0)
})

test("a date line writes its dates in the reader's language", () => {
  const dates = dateLine({ now: "2026-12-10T09:00:00Z", locale: "ar", dates: [{ id: "a", label: "A", at: "2026-11-28" }, { id: "b", label: "B", at: "2026-12-28" }] })
  expect(dates.now + dates.stops.map(stop => stop.shown).join("")).not.toMatch(/[A-Za-z]/)
  expect(dates.stops[1]!.shown).toContain("ديسمبر")
})

test("a date line writes its dates in the reader's language", () => {
  const dates = dateLine({ now: "2026-12-10T09:00:00Z", locale: "ar", dates: [{ id: "a", label: "A", at: "2026-11-28" }, { id: "b", label: "B", at: "2026-12-28" }] })
  expect(dates.now + dates.stops.map(stop => stop.shown).join("")).not.toMatch(/[A-Za-z]/)
  expect(dates.stops[1]!.shown).toContain("ديسمبر")
})

test("a missing, protected or impossible value gives no drawing and leaves no number behind", () => {
  const n = Number(secret)
  for (const [value, limit] of [[null, n], [n, null], [n, 0], [-n, n], [Number.NaN, n]]) blank(limitBar({ value: value!, limit: limit!, show }))
  blank(partsBar({ total: n, parts: [{ id: "a", label: "A", value: 1 }, { id: "b", label: "B", value: null }], show }))
  blank(partsBar({ total: null, parts: [{ id: "a", label: "A", value: n }], show }))
  blank(partsBar({ total: n, parts: [], show }))
  blank(trendLine({ points: [{ id: "a", label: "A", value: n }, { id: "b", label: "B", value: null }, { id: "c", label: "C", value: n }], current: "a", show }))
  blank(trendLine({ points: [{ id: "a", label: "A", value: n }], current: "a", show }))
  blank(twoMarks({ expected: n, actual: null, allowed: n, show }))
  blank(dateLine({ now: "2026-12-10T09:00:00Z", locale: "en", dates: [{ id: "a", label: secret, at: "2026-12-01" }, { id: "b", label: "B", at: null }] }))
})
