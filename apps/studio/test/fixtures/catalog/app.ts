import type { Answer, Result, Sources } from "./app.contract.d.ts"
import { calendarView } from "./calendar.ts"
import { scheduleView } from "./schedule.ts"
import { chartData, type ChartKind, type RangeInput, type ScatterInput, type WaterfallInput } from "./chart.ts"
import { gridData, type GridSource, type SortDir } from "./grid.ts"
import { dateLine, limitBar, partsBar, trendLine, twoMarks } from "./figure.ts"
import { personMark } from "./identity.ts"
import { laneData } from "./lanes.ts"
import { stripData, timelineData } from "./timeline.ts"

export const grants = ""
const kinds: ChartKind[] = ["bar", "grouped", "stacked", "line", "area"]
const usd = { style: "currency", currency: "USD" } as const
const plots: (ScatterInput | RangeInput | WaterfallInput)[] = [
  { kind: "scatter", axes: [{ label: "Cost", format: usd }, { label: "Weeks served", format: { style: "number" }, whole: true }],
    series: [{ id: "fits", label: "Fits", tone: "emerald", shape: "dot" }, { id: "over", label: "Breaks a limit", tone: "rose", shape: "diamond" }],
    points: Array.from({ length: 12 }, (_, i) => ({ id: "p" + i, label: "Plan " + i, series: i > 8 ? "over" : "fits", at: [2400 + i * 180, Math.min(8, i)], picked: i === 5 })) },
  { kind: "range", format: { style: "number" }, series: [{ id: "expected", label: "Expected visits", tone: "indigo" }, { id: "served", label: "Can serve", tone: "violet", shape: "line" }],
    points: Array.from({ length: 7 }, (_, i) => ({ id: "r" + i, label: "Day " + (i + 1), values: [40 + i * 6, 60], low: 30 + i * 5, high: 52 + i * 7 })) },
  { kind: "waterfall", format: usd, digits: 0, tones: ["emerald", "rose"], start: { id: "budget", label: "Budget", value: 84000 }, end: { id: "result", label: "Expected result", value: 74965 },
    steps: [{ id: "closed", label: "Closed months", value: -5398 }, { id: "sales", label: "Sales of machines and spare parts", value: -7637 }, { id: "rent", label: "Rent", value: 4000 }] },
]
const days = Array.from({ length: 24 }, (_, i) => ({ id: "d" + i, label: String(i + 1) + " Dec" }))
const orders: GridSource = {
  columns: [{ id: "ref", label: "Order", kind: "reference" }, { id: "amount", label: "Amount", kind: "currency", currency: "USD" },
    { id: "weight", label: "Weight", kind: "quantity", unit: "kg" }, { id: "placed", label: "Placed", kind: "date" },
    { id: "state", label: "Status", kind: "status" }, { id: "note", label: "Note", kind: "text" }, { id: "lines", label: "Lines", kind: "number" }],
  rows: Array.from({ length: 100_000 }, (_, i) => ({ key: "o" + i, values: {
    ref: { value: "PO-" + i, ref: "order/" + i }, amount: (i * 37) % 9973 + 0.5, weight: i % 400,
    placed: "2026-12-" + String(1 + (i % 28)).padStart(2, "0"), note: i % 7 ? "Deliver to the north gate before noon" : null,
    state: i % 3 ? { value: "part_paid", tone: "amber" } : { value: "paid", tone: "emerald" }, lines: 1 + (i % 9) } })),
}
const show = (value: number) => "$" + value, now = Date.UTC(2026, 11, 22, 12)
const mona = personMark({ id: "user:mona", name: "Mona Adel" })
const events = [{ id: "e1", at: now - 3600000, title: "Mona Adel changed PO-1", detail: "Quantity: 40 → 55", mark: mona, refused: false, fold: "" }]
const sources: Sources = {
  loadFigures: (): Result<"loadFigures"> => ({
    limit: limitBar({ value: 40, limit: 50, show }), parts: partsBar({ total: 50, parts: [{ id: "paid", label: "Paid", value: 20 }], show }),
    trend: trendLine({ points: [1, 3, 2].map((value, i) => ({ id: "p" + i, label: String(i), value })), current: "p2", show }), marks: twoMarks({ expected: 50, actual: 48, show }),
    dates: dateLine({ now: "2026-12-22T12:00:00Z", locale: "en", dates: [{ id: "a", label: "Ordered", at: "2026-12-01" }, { id: "b", label: "Ships", at: "2026-12-28" }] }),
    line: timelineData(events, { now, open: [], locale: "en", foldTitle: list => String(list.length) }), lanes: laneData({ lanes: [{ id: "mona", label: "Mona Adel", mark: mona }], more: 0, from: now - 86400000, to: now, now, locale: "en", bars: [], marks: events.map(event => ({ ...event, lane: "mona" })) }),
    schedule: scheduleView({ rows: [], blocks: [], needs: [], closed: [], from: "2026-12-20", days: 7, today: "2026-12-22", locale: "en", adds: false }),
    calendar: calendarView({ rows: [{ row: { id: "PO-1", title: "PO-1", status: "Draft", tone: "neutral" }, start: "2026-12-10", end: "2026-12-12", change: null }], month: "2026-12", today: "2026-12-22", weekStart: 1, locale: "en" }), strip: stripData({ events, from: now - 86400000, to: now, locale: "en" }) }),
  loadCharts: (): Result<"loadCharts"> => ({ items: [...kinds.map(kind => chartData({ kind, format: { style: "currency", currency: "USD" },
    series: [{ id: "received", label: "Received" }, { id: "due", label: "Outstanding", tone: "remainder" }],
    points: days.map((d, i) => ({ ...d, values: [1000 + i * 120, i % 5 === 0 ? null : 400 + (i % 4) * 90] })) })), ...plots.map(chartData)] }),
  loadRows: ([sortBy, sortDir, limit]): Result<"loadRows"> => gridData(orders, { sortBy, sortDir: sortDir as SortDir, limit }),
}
export const answer: Answer = (source, args, store, storage, native) => sources[source](args, store, storage, native)
