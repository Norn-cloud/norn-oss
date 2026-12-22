import { expect, test } from "bun:test"
import { bandCenter, chartData, drawChart, formatTick, formatValue, niceScale, type ChartInput, labelSteps, plotWidths } from "../exact/chart.ts"

function random(seed: number) {
  let s = seed >>> 0
  return () => {
    s = (s + 0x6d2b79f5) >>> 0
    let t = s
    t = Math.imul(t ^ (t >>> 15), t | 1)
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61)
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296
  }
}

function sample(next: () => number) {
  const magnitude = 10 ** Math.floor(next() * 14 - 4)
  return (next() * 2 - 1) * magnitude
}

test("nice scales cover the data with evenly spaced round steps", () => {
  const next = random(7)
  for (let i = 0; i < 5000; i++) {
    const a = sample(next), b = next() < 0.1 ? a : sample(next)
    const [min, max] = a <= b ? [a, b] : [b, a]
    const zero = next() < 0.5
    const count = 2 + Math.floor(next() * 8)
    const s = niceScale(min, max, count, zero)
    expect(s.low).toBeLessThanOrEqual(min)
    expect(s.high).toBeGreaterThanOrEqual(max)
    expect(s.high).toBeGreaterThan(s.low)
    const mantissa = Number((s.step / 10 ** Math.floor(Math.log10(s.step))).toPrecision(6))
    expect([1, 2, 2.5, 5, 10]).toContain(mantissa)
    expect(s.values[0]).toBe(s.low)
    expect(s.values[s.values.length - 1]).toBe(s.high)
    expect(s.values.length).toBeGreaterThanOrEqual(2)
    expect(s.values.length).toBeLessThanOrEqual(2 * count + 1)
    for (let j = 1; j < s.values.length; j++)
      expect(Math.abs(s.values[j]! - s.values[j - 1]! - s.step)).toBeLessThanOrEqual(Math.abs(s.step) * 1e-9)
    if (zero) expect(s.values.some(v => Math.abs(v) <= s.step * 1e-9)).toBe(true)
  }
})

test("nice scales handle flat and degenerate ranges", () => {
  expect(niceScale(0, 0).values).toEqual([0, 0.25, 0.5, 0.75, 1])
  expect(niceScale(5, 5).low).toBe(0)
  expect(niceScale(5, 5, 5, false).low).toBeLessThan(5)
  expect(niceScale(-3, -3).high).toBe(0)
  expect(niceScale(0, 172100).values).toEqual([0, 50000, 100000, 150000, 200000])
  expect(() => niceScale(Number.NaN, 1)).toThrow()
  expect(() => niceScale(2, 1)).toThrow()
  expect(() => niceScale(0, 1, 1)).toThrow()
})

test("values carry their unit and use one minus sign", () => {
  expect(formatValue(1234.5, { style: "currency", currency: "USD" })).toBe("1,234.50 USD")
  expect(formatValue(-0.001, { style: "currency", currency: "EGP" })).toBe("0.00 EGP")
  expect(formatValue(-1500, { style: "number" })).toBe("−1,500")
  expect(formatValue(12.25, { style: "quantity", unit: "kg" })).toBe("12.25 kg")
  expect(formatValue(1250.5, { style: "quantity", unit: " t ", digits: 0 })).toBe("1,251 t")
  expect(formatValue(42, { style: "percent" })).toBe("42%")
  expect(() => formatValue(Infinity, { style: "number" })).toThrow()
})

test("tick labels compact by the step and keep a readable precision", () => {
  const f = { style: "currency", currency: "USD" } as const
  expect(niceScale(0, 172100).values.map(v => formatTick(v, 50000, f, 200000))).toEqual(["0", "50K", "100K", "150K", "200K"])
  expect(niceScale(0, 1400000).values.map(v => formatTick(v, 500000, f, 1500000))).toEqual(["0", "0.5M", "1M", "1.5M"])
  expect(formatTick(2500000, 500000, f)).toBe("2.5M")
  expect(formatTick(1500, 500, f)).toBe("1.5K")
  expect(formatTick(750, 250, f, 1000)).toBe("0.75K")
  expect(formatTick(400, 100, f, 900)).toBe("400")
  expect(formatTick(0.0000003, 0.0000001, { style: "number" })).toBe("0.0000003")
  expect(formatTick(0.25, 0.25, { style: "number" })).toBe("0.25")
  expect(formatTick(-2000, 1000, { style: "number" })).toBe("−2K")
  expect(formatTick(40, 20, { style: "percent" })).toBe("40%")
})

const orders: ChartInput = {
  kind: "stacked", format: { style: "currency", currency: "USD" },
  series: [{ id: "received", label: "Received", tone: "indigo" }, { id: "due", label: "Outstanding", tone: "remainder" }],
  points: [
    { id: "a", label: "1 Dec", values: [100, 50] },
    { id: "b", label: "2 Dec", values: [0, 80] },
    { id: "c", label: "3 Dec", values: [null, 20] },
  ],
}

test("stacked charts lay values on their bases and scale to the tallest stack", () => {
  const c = chartData(orders)
  expect(c.state).toBe("ready")
  expect(c.unit).toBe("USD")
  expect(c.points[0]!.values.map(v => [v.base, v.top])).toEqual([[0, false], [100, true]])
  expect(c.points[1]!.values.map(v => [v.base, v.top])).toEqual([[0, false], [0, true]])
  expect(c.points[2]!.values[0]).toMatchObject({ present: false, shown: "—", value: 0 })
  expect(c.points[0]!.total).toBe("150 USD")
  expect(chartData({ ...orders, points: [{ id: "a", label: "1 Dec", values: [0.5, 50] }] }).points[0]!.total).toBe("50.50 USD")
  expect(c.high).toBeGreaterThanOrEqual(150)
  expect(c.low).toBe(0)
  expect(c.ticks.every(t => t.label !== "")).toBe(true)
  expect(c.summary).toContain("3 points from 1 Dec to 3 Dec")
  expect(c.gutter).toBeGreaterThanOrEqual(28)
})

test("long series scale without spreading arguments", () => {
  const points = Array.from({ length: 300_000 }, (_, i) => ({ id: "p" + i, label: String(i), values: [i % 1000 - 200] }))
  const c = chartData({ kind: "line", format: { style: "number" }, series: [{ id: "v", label: "V" }], points })
  expect(c.low).toBeLessThanOrEqual(-200)
  expect(c.high).toBeGreaterThanOrEqual(799)
})

test("negative stacks grow down from zero", () => {
  const c = chartData({ ...orders, points: [{ id: "a", label: "Q1", values: [-40, 30] }, { id: "b", label: "Q2", values: [-10, -5] }] })
  expect(c.low).toBeLessThanOrEqual(-15)
  expect(c.points[1]!.values.map(v => v.base)).toEqual([0, -10])
  expect(c.points[1]!.values.map(v => v.top)).toEqual([false, true])
})

test("loading and empty charts keep their scale and draw nothing", () => {
  const loading = chartData({ ...orders, loading: true })
  expect(loading.state).toBe("loading")
  expect(loading.points).toEqual([])
  expect(loading.ticks.map(t => t.label)).toEqual(["", "", "", "", ""])
  const empty = chartData({ ...orders, points: [] })
  expect(empty.state).toBe("empty")
  const ops: string[] = []
  drawChart("chartSeries", [empty, 0, -1, false], recorder(ops), { width: 300, height: 200 })
  expect(ops).toEqual(["clearRect"])
})

test("chart input is refused when it cannot be drawn honestly", () => {
  expect(() => chartData({ ...orders, kind: "pie" as "bar" })).toThrow("Unknown chart kind")
  expect(() => chartData({ ...orders, format: { style: "currency", currency: "usd" } })).toThrow("currency")
  expect(() => chartData({ ...orders, format: { style: "quantity" } })).toThrow("unit")
  expect(() => chartData({ ...orders, series: [orders.series[0]!, orders.series[0]!] })).toThrow("unique")
  expect(() => chartData({ ...orders, points: [{ id: "a", label: "x", values: [1] }] })).toThrow("one value per series")
  expect(() => chartData({ ...orders, points: [{ id: "a", label: "x", values: [1, Number.NaN] }] })).toThrow("finite")
  expect(() => chartData({ ...orders, series: [{ id: "x", label: "x", tone: "#ff0000" }], points: [] })).toThrow("tone")
  expect(() => chartData({ ...orders, series: Array.from({ length: 9 }, (_, i) => ({ id: "s" + i, label: "s" })), points: [] })).toThrow("8 series")
})

test("each drawn band sits inside the hit cell the row lays out, in both directions", () => {
  const next = random(11)
  for (let i = 0; i < 3000; i++) {
    const count = 1 + Math.floor(next() * 400)
    const width = 40 + next() * 2000
    const index = Math.floor(next() * count)
    const rtl = next() < 0.5
    const cell = width / count, start = (rtl ? count - 1 - index : index) * cell
    const x = bandCenter(index, count, width, rtl)
    expect(x).toBeGreaterThan(start)
    expect(x).toBeLessThan(start + cell)
  }
})

test("bars are laid out in plot percentages that stay inside the plot and stack without gaps", () => {
  const next = random(23)
  for (const kind of ["bar", "grouped", "stacked"] as const) {
    for (let i = 0; i < 300; i++) {
      const seriesCount = 1 + Math.floor(next() * 4)
      const count = 1 + Math.floor(next() * 60)
      const points = Array.from({ length: count }, (_, p) => ({ id: "p" + p, label: "P" + p,
        values: Array.from({ length: seriesCount }, () => next() < 0.1 ? null : Math.round(sample(next) * 100) / 100) }))
      const c = chartData({ kind, format: { style: "number" }, series: Array.from({ length: seriesCount }, (_, s) => ({ id: "s" + s, label: "S" + s })), points })
      if (c.state !== "ready") continue
      expect(c.lined).toBe(false)
      const zero = c.ticks.find(t => t.zero)!
      for (const point of c.points) {
        for (const v of point.values) {
          expect(v.y).toBeGreaterThanOrEqual(0)
          expect(v.y + v.h).toBeLessThanOrEqual(100 + 1e-9)
          expect(v.x + v.w).toBeLessThanOrEqual(100 + 1e-9)
          if (!v.present || kind === "stacked") continue
          expect(v.value >= 0 ? v.y + v.h : v.y).toBeCloseTo(zero.y, 6)
        }
        if (kind !== "stacked") continue
        const up = point.values.filter(v => v.present && v.value > 0)
        for (let k = 1; k < up.length; k++) expect(up[k]!.y + up[k]!.h).toBeCloseTo(up[k - 1]!.y, 6)
      }
    }
  }
})

test("stacked segments above the first keep a hairline gap and only the top one rounds", () => {
  const c = chartData(orders)
  expect(c.points[0]!.values.map(v => [v.edge, v.corners])).toEqual([["0", "0px 0px 0 0"], ["0 0 1px 0", "3px 3px 0 0"]])
  expect(c.group).toBe("44px")
  expect(chartData({ ...orders, kind: "grouped" }).group).toBe("44px")
  expect(chartData({ ...orders, kind: "grouped" }).points[0]!.values.map(v => [v.x, v.w])).toEqual([[0, 50], [50, 50]])
})

function recorder(ops: string[]) {
  const ctx: Record<string, unknown> = { fillStyle: "", strokeStyle: "", lineWidth: 1, lineJoin: "miter", lineCap: "butt", globalAlpha: 1 }
  for (const name of ["clearRect", "beginPath", "moveTo", "lineTo", "closePath", "arc", "setLineDash", "fill", "stroke"])
    ctx[name] = (...args: number[]) => { ops.push(name); if (args.some(a => typeof a === "number" && !Number.isFinite(a))) throw Error("non-finite " + name) }
  return ctx as unknown as Parameters<typeof drawChart>[2]
}

test("only line and area charts draw on canvas, in the canvas's own colour", () => {
  const bars: string[] = []
  drawChart("chartSeries", [chartData(orders), 1, 0, false], recorder(bars), { width: 300, height: 200 })
  expect(bars).toEqual(["clearRect"])
  const line: string[] = []
  const gaps = chartData({ ...orders, kind: "area", points: [...orders.points, { id: "d", label: "4 Dec", values: [5, 5] }] })
  const pen = recorder(line)
  drawChart("chartSeries", [gaps, 0, 3, true], pen, { width: 300, height: 200 })
  expect((pen as unknown as { strokeStyle: string }).strokeStyle).toBe("currentColor")
  expect(line.filter(o => o === "stroke")).toHaveLength(2)
  expect(line.filter(o => o === "arc")).toHaveLength(2)
  const none: string[] = []
  drawChart("chartSeries", [gaps, 0, -1, false], recorder(none), { width: 0, height: 200 })
  expect(none).toEqual(["clearRect"])
})

test("a formatter owns every value text, so charts read like the table beside them", () => {
  const money = (n: number) => "$" + String(n).replace(/\B(?=(\d{3})+(?!\d))/g, ",")
  const c = chartData({ ...orders, formatter: money, points: [{ id: "a", label: "1 Dec", values: [12900, 34800] }] })
  expect(c.unit).toBe("")
  expect(c.points[0]!.values.map(v => v.shown)).toEqual(["$12,900", "$34,800"])
  expect(c.points[0]!.total).toBe("$47,700")
  expect(c.ticks.map(t => t.label)).toEqual(c.ticks.map(t => money(t.value)))
  expect(c.summary).toContain("scale $0 to $")
})

test("hollow series stay distinct without colour: outlined bars, dashed lines", () => {
  const c = chartData({ ...orders, series: [orders.series[0]!, { ...orders.series[1]!, hollow: true }] })
  expect(c.series.map(s => s.hollow)).toEqual([false, true])
  expect(c.points[0]!.values.map(v => [v.hollow, v.edge])).toEqual([[false, "0"], [true, "1.5px"]])
  const dashes: number[][] = []
  const ctx = recorder([]) as unknown as Record<string, unknown>
  ctx.setLineDash = (d: number[]) => dashes.push(d)
  const line = chartData({ ...orders, kind: "line", series: c.series })
  drawChart("chartSeries", [line, 1, -1, false], ctx as unknown as Parameters<typeof drawChart>[2], { width: 300, height: 200 })
  expect(dashes.every(d => d.length === 2)).toBe(true)
})

test("x labels thin by a fixed step per layout tier, never by measuring", () => {
  expect(labelSteps(6, 40)).toEqual({ everyWide: 1, everyMid: 1, everyNarrow: 1 })
  const twelve = labelSteps(12, 48)
  expect([twelve.everyWide, twelve.everyMid, twelve.everyNarrow]).toEqual([1, 2, 3])
  for (let count = 1; count <= 400; count += 7) for (const label of [24, 40, 88]) {
    const s = labelSteps(count, label)
    expect(s.everyWide).toBeLessThanOrEqual(s.everyMid)
    expect(s.everyMid).toBeLessThanOrEqual(s.everyNarrow)
    expect(Math.ceil(count / s.everyNarrow) * label).toBeLessThanOrEqual(plotWidths.narrow + label)
  }
  const c = chartData(orders)
  expect([c.everyWide, c.everyMid, c.everyNarrow]).toEqual([1, 1, 1])
})

