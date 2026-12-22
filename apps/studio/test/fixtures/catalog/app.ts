import type { Answer, Draw, Result, Sources } from "./app.contract.d.ts"
import { chartData, chartSurfaces, drawChart, type ChartKind } from "./chart.ts"
import { gridData, type GridSource, type SortDir } from "./grid.ts"

export const grants = ""
const kinds: ChartKind[] = ["bar", "grouped", "stacked", "line", "area"]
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
const sources: Sources = {
  loadCharts: (): Result<"loadCharts"> => ({ items: kinds.map(kind => chartData({ kind, format: { style: "currency", currency: "USD" },
    series: [{ id: "received", label: "Received" }, { id: "due", label: "Outstanding", tone: "remainder" }],
    points: days.map((d, i) => ({ ...d, values: [1000 + i * 120, i % 5 === 0 ? null : 400 + (i % 4) * 90] })) })) }),
  loadRows: ([sortBy, sortDir, limit]): Result<"loadRows"> => gridData(orders, { sortBy, sortDir: sortDir as SortDir, limit }),
}
export const answer: Answer = (source, args, store, storage, native) => sources[source](args, store, storage, native)
export const surfaces = chartSurfaces
export const draw: Draw = (surface, args, ctx, frame) => drawChart(surface, args, ctx, frame)
