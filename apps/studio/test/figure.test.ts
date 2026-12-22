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
  expect(parts.parts.map(part => [part.id, part.share, part.tone, part.shown])).toEqual([["paid", 60, "emerald", "$60.00"], ["held", 0, "amber", "$0.00"]])
  expect(partsBar({ total: 100, parts: [{ id: "paid", label: "Paid", value: 125 }], show })).toMatchObject({ rest: "", over: "$25.00", mark: 80 })
  expect(partsBar({ total: 0.3, parts: [{ id: "a", label: "A", value: 0.1 }, { id: "b", label: "B", value: 0.2 }], show })).toMatchObject({ rest: "", over: "" })
})

test("a trend keeps every exact value and marks the current point", () => {
  const trend = trendLine({ points: [{ id: "a", label: "Oct", value: 10 }, { id: "b", label: "Nov", value: 30 }, { id: "c", label: "Dec", value: 20 }], current: "b", show })
  expect(trend).toMatchObject({ ready: true, current: 1, low: "$10.00", high: "$30.00" })
  expect(trend.stops.map(stop => stop.shown)).toEqual(["$10.00", "$30.00", "$20.00"])
  expect(trend.stops[1]!.y).toBeLessThan(trend.stops[2]!.y)
  expect(trend.line.under).toStartWith("polygon(")
  expect(() => trendLine({ points: [{ id: "a", label: "Oct", value: 10 }], current: "z", show })).toThrow("Unknown current point z")
})

test("two marks share a scale that shows a small difference on a large amount", () => {
  const marks = twoMarks({ expected: 5000, actual: 4985, show })
  expect(marks).toMatchObject({ ready: true, state: "less", gap: "$15.00", expected: "$5000.00", actual: "$4985.00" })
  expect(marks.span).toBeGreaterThan(40)
  expect(twoMarks({ expected: 5, actual: 5, show })).toMatchObject({ state: "same", gap: "", span: 0, from: 50, to: 50 })
  expect(twoMarks({ expected: -5, actual: 5, show })).toMatchObject({ state: "more", gap: "$10.00" })
})

test("a date line orders its dates, places today and opens on the next one", () => {
  const dates = dateLine({ now: "2026-12-10T09:00:00Z", nowShown: "10 Dec", dates: [
    { id: "due", label: "Due", at: "2026-12-20", shown: "20 Dec" }, { id: "sent", label: "Sent", at: "2026-12-01", shown: "1 Dec" },
    { id: "check", label: "Check", at: "2026-12-10", shown: "10 Dec" }, { id: "none", label: "Received", at: null, shown: "" }] })
  expect(dates.stops.map(stop => [stop.id, stop.place])).toEqual([["sent", "past"], ["check", "today"], ["due", "ahead"]])
  expect([dates.next, dates.nowAt]).toEqual([1, dates.stops[1]!.x])
  expect(dates.stops.reduce((sum, stop) => sum + stop.width, 0)).toBeCloseTo(100, 1)
  const past = dateLine({ now: "2027-01-01T00:00:00Z", nowShown: "", dates: [{ id: "a", label: "A", at: "2026-12-01", shown: "" }, { id: "b", label: "B", at: "2026-12-02", shown: "" }] })
  expect([past.next, past.nowAt]).toEqual([1, 100])
})

test("a missing, protected or impossible value gives no drawing and leaves no number behind", () => {
  const n = Number(secret)
  for (const [value, limit] of [[null, n], [n, null], [n, 0], [-n, n], [Number.NaN, n]]) blank(limitBar({ value: value!, limit: limit!, show }))
  blank(partsBar({ total: n, parts: [{ id: "a", label: "A", value: 1 }, { id: "b", label: "B", value: null }], show }))
  blank(partsBar({ total: null, parts: [{ id: "a", label: "A", value: n }], show }))
  blank(partsBar({ total: n, parts: [], show }))
  blank(trendLine({ points: [{ id: "a", label: "A", value: n }, { id: "b", label: "B", value: null }, { id: "c", label: "C", value: n }], current: "a", show }))
  blank(trendLine({ points: [{ id: "a", label: "A", value: n }], current: "a", show }))
  blank(twoMarks({ expected: n, actual: null, show }))
  blank(dateLine({ now: "2026-12-10T09:00:00Z", nowShown: secret, dates: [{ id: "a", label: secret, at: "2026-12-01", shown: secret }, { id: "b", label: "B", at: null, shown: "" }] }))
})
