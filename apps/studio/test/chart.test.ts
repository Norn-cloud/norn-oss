import { expect, test } from "bun:test"
import { readFileSync } from "node:fs"
import { join } from "node:path"
import { chartData, formatTick, formatValue, niceScale, type ChartInput, labelSteps, plotWidths } from "../exact/chart.ts"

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
  expect(c.summary).toContain("1 Dec – 3 Dec")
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
  expect(chartData({ ...orders, kind: "line", loading: true }).series.every(s => s.under === "" && s.over === "")).toBe(true)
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
  expect(c.points[0]!.values.map(v => [v.edge, v.cap, v.foot])).toEqual([["0", 0, 0], ["0 0 1px 0", 3, 0]])
  expect(chartData({ ...orders, points: [{ id: "a", label: "1 Dec", values: [100, 0] }] }).points[0]!.values[0]!.cap).toBe(3)
  expect(c.group).toBe("44px")
  expect(chartData({ ...orders, kind: "grouped" }).group).toBe("44px")
  expect(chartData({ ...orders, kind: "grouped" }).points[0]!.values.map(v => [v.x, v.w])).toEqual([[0, 50], [50, 50]])
})

type Spot = { x: number; y: number }

function corners(path: string, width: number, height: number): Spot[] {
  expect(path).toMatch(/^polygon\(-?[\d.]+% -?[\d.]+%(, -?[\d.]+% -?[\d.]+%)+\)$/)
  return path.slice(8, -1).split(", ").map(pair => {
    const [x, y] = pair.split(" ").map(parseFloat)
    return { x: x! * width / 100, y: y! * height / 100 }
  })
}

function inside(shape: Spot[], x: number, y: number) {
  let turns = 0
  shape.forEach((a, i) => {
    const b = shape[(i + 1) % shape.length]!
    if ((a.y <= y) === (b.y <= y)) return
    if (a.x + (y - a.y) / (b.y - a.y) * (b.x - a.x) > x) turns += b.y > a.y ? 1 : -1
  })
  return turns !== 0
}

function away(line: Spot[], x: number, y: number) {
  let near = Infinity
  for (let i = 1; i < line.length; i++) {
    const a = line[i - 1]!, b = line[i]!, dx = b.x - a.x, dy = b.y - a.y
    const t = Math.min(1, Math.max(0, ((x - a.x) * dx + (y - a.y) * dy) / (dx * dx + dy * dy)))
    near = Math.min(near, Math.hypot(x - a.x - t * dx, y - a.y - t * dy))
  }
  return near
}

const nibs = [...readFileSync(join(import.meta.dir, "../exact/chart.contract"), "utf8").matchAll(/ChartNib\(.*x=(-?[\d.]+), y=(-?[\d.]+)\)/g)]
  .map(m => ({ x: Number(m[1]), y: Number(m[2]) }))

test("a line keeps an even two-pixel stroke at every slope, without measuring", () => {
  expect(nibs).toHaveLength(5)
  const next = random(41)
  let core = 0, missed = 0
  for (let run = 0; run < 60; run++) {
    const width = 220 + next() * 800, height = 120 + next() * 260, count = 2 + Math.floor(next() * 40)
    const values = Array.from({ length: count }, () => Math.round(next() * 1000) - 200)
    const c = chartData({ kind: "line", format: { style: "number" }, series: [{ id: "v", label: "V" }], points: values.map((v, i) => ({ id: "p" + i, label: "P" + i, values: [v] })) })
    const under = corners(c.series[0]!.under, width, height), over = corners(c.series[0]!.over, width, height)
    const line = values.map((v, i) => ({ x: (i + 0.5) * width / count, y: (c.high - v) / (c.high - c.low) * height }))
    const inked = (x: number, y: number) => nibs.some(n => inside(under, x - n.x, y - n.y) && inside(over, x + n.x, y + n.y))
    for (let k = 0; k < 400; k++) {
      const i = Math.floor(next() * (count - 1)), t = next(), a = line[i]!, b = line[i + 1]!
      const x = a.x + (b.x - a.x) * t + next() * 6 - 3, y = a.y + (b.y - a.y) * t + next() * 6 - 3
      const gap = away(line, x, y)
      if (gap > 1.05) expect(inked(x, y)).toBe(false)
      if (gap < 0.9 && x > line[0]!.x + 1 && x < line[count - 1]!.x - 1) { core++; if (!inked(x, y)) missed++ }
    }
  }
  expect(core).toBeGreaterThan(5000)
  expect(missed / core).toBeLessThan(0.01)
})

test("missing values break the line, a lone point becomes a dot, and area fills to zero", () => {
  const values = [5, 8, null, 4, null, 6, 7]
  const c = chartData({ kind: "area", format: { style: "number" }, series: [{ id: "v", label: "V" }], points: values.map((v, i) => ({ id: "p" + i, label: "P" + i, values: [v] })) })
  expect(c.points.map(p => p.values[0]!.lone)).toEqual([false, false, false, true, false, false, false])
  const under = corners(c.series[0]!.under, 700, 100), area = corners(c.series[0]!.area, 700, 100)
  expect([100, 250, 350, 450, 600].map(x => inside(under, x, 99))).toEqual([true, false, false, false, true])
  expect(Math.max(...area.map(p => p.y))).toBeCloseTo(c.ticks.find(t => t.zero)!.y, 3)
  expect(chartData({ ...orders, kind: "line" }).series.every(s => s.area === "")).toBe(true)
  expect(chartData(orders).series.every(s => s.under === "" && s.steep === "" && s.area === "")).toBe(true)
})

test("a formatter owns every value text, so charts read like the table beside them", () => {
  const money = (n: number) => "$" + String(n).replace(/\B(?=(\d{3})+(?!\d))/g, ",")
  const c = chartData({ ...orders, formatter: money, points: [{ id: "a", label: "1 Dec", values: [12900, 34800] }] })
  expect(c.unit).toBe("")
  expect(c.points[0]!.values.map(v => v.shown)).toEqual(["$12,900", "$34,800"])
  expect(c.points[0]!.total).toBe("$47,700")
  expect(c.ticks.map(t => t.label)).toEqual(c.ticks.map(t => money(t.value)))
  expect(c.summary).toContain("$0 – $")
})

test("hollow series stay distinct without colour: outlined bars and dashed lines", () => {
  const c = chartData({ ...orders, series: [orders.series[0]!, { ...orders.series[1]!, hollow: true }] })
  expect(c.series.map(s => s.hollow)).toEqual([false, true])
  expect(c.points[0]!.values.map(v => [v.hollow, v.edge])).toEqual([[false, "0"], [true, "1.5px"]])
  const swing = Array.from({ length: 12 }, (_, i) => ({ id: "p" + i, label: "P" + i, values: [i < 6 ? 0 : 90, i < 6 ? 0 : 90] }))
  const [solid, dashed] = chartData({ ...orders, kind: "line", points: swing, series: c.series }).series
  expect(solid!.steep).toBe("")
  const flat = corners(dashed!.under, 1200, 300), steep = corners(dashed!.steep, 1200, 300)
  expect([100, 600, 1100].map(x => [inside(flat, x, 400), inside(steep, x, 400)])).toEqual([[true, false], [false, true], [true, false]])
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

test("series without a tone never take a status colour and stay apart", () => {
  const { series } = chartData({ kind: "line", format: { style: "number" }, points: [], series: Array.from({ length: 8 }, (_, i) => ({ id: "s" + i, label: "S" + i })) })
  expect(series.filter(s => ["emerald", "amber", "rose"].includes(s.tone))).toEqual([])
  expect(new Set(series.map(s => s.tone + s.hollow)).size).toBe(8)
})

const spread = { kind: "scatter" as const,
  series: [{ id: "fits", label: "Fits" }, { id: "breaks", label: "Breaks", hollow: true, shape: "square" as const }],
  axes: [{ label: "Cost", format: { style: "currency" as const, currency: "USD", digits: 0 } }, { label: "Weeks", format: { style: "number" as const }, whole: true }] as const,
  points: [{ id: "b", label: "B", series: "breaks", at: [4704, 0] as const }, { id: "a", label: "A", series: "fits", at: [5376, 4] as const, picked: true }] }

test("a trade-off chart keeps every mark inside the plot and names both of its values", () => {
  const c = chartData(spread)
  expect(c.marks.map(m => [m.id, m.shape, m.series, m.hollow, m.picked])).toEqual([["b", "square", 1, true, false], ["a", "dot", 0, false, true]])
  for (const m of c.marks) for (const v of [m.x, m.y]) { expect(v).toBeGreaterThanOrEqual(0); expect(v).toBeLessThanOrEqual(100) }
  expect(c.points[1]!.values.map(v => [v.series, v.shown])).toEqual([["Cost", "5,376 USD"], ["Weeks", "4"]])
  expect(c.marks[1]!.x).toBeGreaterThan(c.marks[0]!.x)
  expect(c.marks[1]!.y).toBeLessThan(c.marks[0]!.y)
  expect(c.ticks.every(t => Number.isInteger(t.value))).toBe(true)
  expect(() => chartData({ ...spread, points: [{ id: "x", label: "X", series: "none", at: [1, 1] }] })).toThrow("needs a series")
  expect(chartData({ ...spread, points: [] }).state).toBe("empty")
})

test("a range chart keeps gaps and refuses a value outside its range", () => {
  const point = (id: string, values: (number | null)[], low: number | null, high: number | null) => ({ id, label: id, values, low, high })
  const input = { kind: "range" as const, format: { style: "number" as const }, series: [{ id: "e", label: "Expected" }, { id: "s", label: "Served" }] }
  const c = chartData({ ...input, points: [point("mon", [20, 24], 18, 26), point("tue", [null, 40], null, null), point("wed", [30, 32], 30, 36)] })
  expect(c.bands.map(b => [b.present, b.shown])).toEqual([[true, "18 – 26"], [false, "—"], [true, "30 – 36"]])
  expect(c.points[1]!.values[0]!.present).toBe(false)
  const step = c.points[0]!.values[1]!
  expect(step.turn + step.drop).toBeCloseTo(step.y, 6)
  expect(() => chartData({ ...input, points: [point("x", [40, 1], 10, 20)] })).toThrow("between its low and high")
  expect(() => chartData({ ...input, points: [point("x", [15, 1], 20, 10)] })).toThrow("between its low and high")
})

test("a step chart adds up exactly and refuses steps that do not", () => {
  const input = { kind: "waterfall" as const, format: { style: "currency" as const, currency: "USD", digits: 0 }, digits: 2, tones: ["emerald", "rose"] as const,
    steps: [{ id: "sales", label: "Sales", value: 500000 }, { id: "pay", label: "Pay", value: -720000 }, { id: "rent", label: "Rent", value: 0 }], end: { id: "end", label: "Result", value: -220000 } }
  const c = chartData(input), own = c.points.map(p => p.values.find(v => v.present)!)
  expect(own.map(v => [v.id, v.shown])).toEqual([["up", "+5,000 USD"], ["down", "−7,200 USD"], ["up", "0 USD"], ["total", "−2,200 USD"]])
  expect(own[1]!.y).toBeCloseTo(own[0]!.y, 6)
  expect(own[1]!.h / own[0]!.h).toBeCloseTo(7200 / 5000, 6)
  for (const v of own) { expect(v.y).toBeGreaterThanOrEqual(0); expect(v.y + v.h).toBeLessThanOrEqual(100.000001) }
  expect(chartData({ ...input, start: { id: "from", label: "Budget", value: 1000000 }, end: { id: "end", label: "Result", value: 780000 } }).points.length).toBe(5)
  expect(() => chartData({ ...input, end: { ...input.end, value: -219999 } })).toThrow("add up")
  expect(() => chartData({ ...input, steps: [{ id: "x", label: "X", value: 0.5 }] })).toThrow("smallest unit")
})

test("a step chart between two large totals says where its scale starts", () => {
  const input = { kind: "waterfall" as const, format: { style: "currency" as const, currency: "USD", digits: 0 }, digits: 2, tones: ["emerald", "rose"] as const, start: { id: "from", label: "Budget", value: 22920100 },
    steps: [{ id: "sales", label: "Sales", value: 713000 }, { id: "pay", label: "Pay", value: -1616500 }], end: { id: "end", label: "Result", value: 22016600 } }
  const c = chartData(input)
  expect(c.cut).not.toBe("")
  expect(c.low).toBeGreaterThan(0)
  for (const p of c.points) for (const v of p.values) if (v.present) { expect(v.y).toBeGreaterThanOrEqual(0); expect(v.y + v.h).toBeLessThanOrEqual(100.000001) }
  expect(c.points[0]!.values[2]!.shown).toBe("229,201 USD")
  expect(chartData({ ...input, start: { ...input.start, value: 0 }, end: { ...input.end, value: -903500 } }).cut).toBe("")
})

test("a forecast can join the last actual month without inventing a value for it", () => {
  const c = chartData({ kind: "line", format: { style: "number" }, totals: false, now: 60, series: [{ id: "a", label: "A" }, { id: "f", label: "F", hollow: true, joins: "a" }],
    points: [["p0", 4, null], ["p1", 6, null], ["p2", null, 7], ["p3", null, 9]].map(([id, a, f]) => ({ id: String(id), label: String(id), values: [a as number | null, f as number | null] })) })
  expect(c.points[1]!.values[1]!.present).toBe(false)
  expect(c.points.every(p => p.total === "")).toBe(true)
  expect(c.now).toBe(60)
  expect(c.series[1]!.under + c.series[1]!.steep).toContain("37.5%")
  expect(() => chartData({ kind: "line", format: { style: "number" }, series: [{ id: "a", label: "A" }], points: [{ id: "p", label: "p", values: [1] }], now: 101 })).toThrow("inside the plot")
})

test("a joined line starts from the other series once and leaves later gaps open", () => {
  const input = { kind: "line" as const, format: { style: "number" as const }, series: [{ id: "a", label: "A" }, { id: "f", label: "F", joins: "a" }],
    points: [["p0", 4, null], ["p1", 6, null], ["p2", 7, 7], ["p3", 1, null], ["p4", 9, 9]].map(([id, a, f]) => ({ id: String(id), label: String(id), values: [a as number | null, f as number | null] })) }
  const joined = chartData(input).series[1]!.under
  expect(joined).toContain("30% ")
  expect(joined).not.toContain("70% ")
  expect(joined).not.toContain("90% ")
  expect(() => chartData({ ...input, series: [input.series[0]!, { id: "f", label: "F", joins: "none" }] })).toThrow("Unknown series to join none")
})

test("a step chart shows amounts to the unit that makes them add up", () => {
  const steps = (...values: number[]) => chartData({ kind: "waterfall", format: { style: "currency", currency: "KWD" }, digits: 3, tones: ["sky", "violet"],
    steps: values.map((value, i) => ({ id: "s" + i, label: "S" + i, value })), end: { id: "end", label: "End", value: values.reduce((a, b) => a + b, 0) } })
  expect(steps(1004, 1004).points.map(p => p.values.find(v => v.present)!.shown)).toEqual(["+1.004 KWD", "+1.004 KWD", "+2.008 KWD"])
  expect(steps(1000, 2000).points.map(p => p.values.find(v => v.present)!.shown)).toEqual(["+1 KWD", "+2 KWD", "+3 KWD"])
  expect(steps(1000, -2000).series.map(s => s.tone)).toEqual(["sky", "violet", "indigo"])
})

test("a whole-number axis holds negatives and labels whole steps", () => {
  const up = (...values: number[]) => chartData({ ...spread, points: values.map((value, i) => ({ id: "p" + i, label: "P" + i, series: "fits", at: [i, value] as const })) })
  for (const values of [[-1, 4], [0, 1003], [0, 9], [-7, -3], [0]]) {
    const c = up(...values)
    for (const m of c.marks) { expect(m.y).toBeGreaterThanOrEqual(0); expect(m.y).toBeLessThanOrEqual(100) }
    expect(c.ticks.every(t => Number.isInteger(t.value))).toBe(true)
  }
  expect(up(0, 1003).ticks.map(t => t.label)).toEqual(["0", "0.5K", "1K", "1.5K"])
})

test("a chart can start on one point and refuses a point it does not have", () => {
  const input = { kind: "line" as const, format: { style: "number" as const }, series: [{ id: "a", label: "A" }], points: [1, 2].map(v => ({ id: "p" + v, label: "P" + v, values: [v] })) }
  expect([chartData(input).at, chartData({ ...input, at: 1 }).at, chartData({ ...input, at: -1 }).at]).toEqual([-1, 1, -1])
  for (const at of [2, 0.5, -2]) expect(() => chartData({ ...input, at })).toThrow("must be in the chart")
})
