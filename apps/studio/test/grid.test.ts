import { expect, test } from "bun:test"
import { formatDay, formatNumeric, gridData, gridKind, gridRanks, nextSort, sortOrder, type GridSource } from "../exact/grid.ts"

function random(seed: number) {
  let s = seed >>> 0
  return () => {
    s = (s * 1664525 + 1013904223) >>> 0
    return s / 4294967296
  }
}

function orders(count: number, seed = 1): GridSource {
  const next = random(seed)
  return {
    columns: [
      { id: "ref", label: "Order", kind: "reference" },
      { id: "customer", label: "Customer", kind: "text" },
      { id: "amount", label: "Amount", kind: "currency", currency: "USD" },
      { id: "weight", label: "Weight", kind: "quantity", unit: "kg", digits: 1 },
      { id: "placed", label: "Placed", kind: "date" },
      { id: "state", label: "Status", kind: "status" },
      { id: "lines", label: "Lines", kind: "number", sortable: false },
    ],
    rows: Array.from({ length: count }, (_, i) => ({
      key: "o" + i,
      values: {
        ref: { value: "PO-" + i, ref: "order/" + i },
        customer: next() < 0.02 ? null : "Customer " + Math.floor(next() * 5000),
        amount: Math.round(next() * 1e7) / 100,
        weight: Math.round(next() * 5000) / 10,
        placed: "2026-" + String(1 + Math.floor(next() * 12)).padStart(2, "0") + "-" + String(1 + Math.floor(next() * 28)).padStart(2, "0"),
        state: next() < 0.5 ? { value: "part_paid", tone: "amber" } : { value: "paid", tone: "emerald" },
        lines: 1 + Math.floor(next() * 20),
      },
    })),
  }
}

test("view column kinds map onto grid kinds", () => {
  expect(gridKind("int", "count")).toBe("number")
  expect(gridKind("decimal", "total", true)).toBe("currency")
  expect(gridKind("quantity", "weight")).toBe("quantity")
  expect(gridKind("instant", "created_at")).toBe("date")
  expect(gridKind("enum", "kind")).toBe("status")
  expect(gridKind("text", "order_status")).toBe("status")
  expect(gridKind("text", "customer")).toBe("text")
  expect(gridKind("record", "supplier")).toBe("reference")
})

test("cells format exactly and keep units", () => {
  const amount = { id: "a", label: "A", kind: "currency", currency: "USD" } as const
  expect(formatNumeric("1234567.5", amount)).toBe("1,234,567.50 USD")
  expect(formatNumeric("-0.125", amount)).toBe("−0.125 USD")
  expect(formatNumeric("12345678901234567890.12", amount)).toBe("12,345,678,901,234,567,890.12 USD")
  expect(formatNumeric(12.5, { id: "w", label: "W", kind: "quantity", unit: "kg" })).toBe("12.50 kg")
  expect(formatNumeric("n/a", amount)).toBe("n/a")
  expect(formatDay("2026-12-03")).toBe("3 Dec 2026")
  expect(formatDay("2026-12-03T14:05:00Z")).toBe("3 Dec 2026, 14:05")
  expect(formatDay(Date.UTC(2026, 0, 9))).toBe("9 Jan 2026, 00:00")
})

test("a page carries columns, formatted cells and an accessible row label", () => {
  const g = gridData(orders(30), { limit: 10 })
  expect(g.state).toBe("ready")
  expect(g.total).toBe(30)
  expect(g.rows).toHaveLength(10)
  expect(g.hasMore).toBe(true)
  expect(g.width).toBe(168 + 200 + 148 + 132 + 124 + 140 + 120)
  const row = g.rows[0]!
  expect(row.key).toBe("o0")
  expect(row.cells.map(c => c.kind)).toEqual(["reference", "text", "currency", "quantity", "date", "status", "number"])
  expect(row.cells[0]).toMatchObject({ text: "PO-0", ref: "order/0" })
  expect(row.cells[2]!.text).toMatch(/^[\d,]+\.\d\d USD$/)
  expect(row.cells[3]!.text).toMatch(/^[\d,]+\.\d kg$/)
  expect(row.cells[5]!.text).toMatch(/^(Part paid|Paid)$/)
  expect(["amber", "emerald"]).toContain(row.cells[5]!.tone)
  expect(row.label.startsWith("Order: PO-0, Customer: ")).toBe(true)
  expect(g.columns.find(c => c.id === "lines")!.sortable).toBe(false)
})

test("missing values read as a dash and sort last both ways", () => {
  const source: GridSource = { columns: [{ id: "n", label: "N", kind: "number" }],
    rows: [{ key: "a", values: { n: 3 } }, { key: "b", values: { n: null } }, { key: "c", values: { n: 1 } }, { key: "d", values: {} }] }
  const asc = gridData(source, { sortBy: "n", sortDir: "asc", limit: 10 })
  expect(asc.rows.map(r => r.key)).toEqual(["c", "a", "b", "d"])
  expect(asc.rows[2]!.cells[0]).toMatchObject({ text: "—", full: "" })
  expect(gridData(source, { sortBy: "n", sortDir: "desc", limit: 10 }).rows.map(r => r.key)).toEqual(["a", "c", "b", "d"])
  expect(asc.columns[0]!.sort).toBe("asc")
})

test("every sort is a stable permutation ordered by its column", () => {
  const source = orders(2000, 9)
  for (const column of ["customer", "amount", "weight", "placed", "state", "ref"]) {
    for (const dir of ["asc", "desc"] as const) {
      const order = sortOrder(source, column, dir)
      expect(new Set(order).size).toBe(source.rows.length)
      const key = (i: number) => {
        const v = source.rows[i]!.values[column]
        const raw = v !== null && typeof v === "object" ? v.value : v ?? null
        return raw === null ? null : typeof raw === "number" ? raw : raw.toLowerCase()
      }
      for (let i = 1; i < order.length; i++) {
        const a = key(order[i - 1]!), b = key(order[i]!)
        if (a === null) { expect(b).toBeNull(); continue }
        if (b === null) continue
        if (a === b) expect(order[i - 1]!).toBeLessThan(order[i]!)
        else expect(dir === "asc" ? a < b : a > b).toBe(true)
      }
    }
  }
})

test("column ranks order rows exactly as the grid sorts them, with equal values sharing a rank", () => {
  const source = orders(500, 21)
  const ranks = gridRanks(source)
  source.columns.forEach((column, at) => {
    if (column.sortable === false) return
    const byRank = source.rows.map((_, i) => i).sort((a, b) => ranks[a]![at]! - ranks[b]![at]! || a - b)
    expect(byRank).toEqual([...sortOrder(source, column.id, "asc")])
  })
  const tied = gridRanks({ columns: [{ id: "n", label: "N", kind: "number" }], rows: [3, 1, 3].map((n, i) => ({ key: "k" + i, values: { n } })) })
  expect(tied).toEqual([[1], [0], [1]])
  expect(gridRanks({ ...source, rows: [] })).toEqual([])
})

test("100k rows sort once and page by slicing the cached order", () => {
  const source = orders(100_000, 3)
  const started = performance.now()
  const first = gridData(source, { sortBy: "amount", sortDir: "desc", limit: 200 })
  const sorted = performance.now() - started
  expect(first.rows).toHaveLength(200)
  expect(first.total).toBe(100_000)
  const again = performance.now()
  const second = gridData(source, { sortBy: "amount", sortDir: "desc", limit: 400 })
  const paged = performance.now() - again
  expect(second.rows.slice(0, 200).map(r => r.key)).toEqual(first.rows.map(r => r.key))
  expect(sortOrder(source, "amount", "desc")).toBe(sortOrder(source, "amount", "desc"))
  const last = gridData(source, { sortBy: "amount", sortDir: "desc", limit: 100_000 })
  expect(last.hasMore).toBe(false)
  expect(last.rows).toHaveLength(100_000)
  expect(sorted).toBeLessThan(3000)
  expect(paged).toBeLessThan(250)
}, 30_000)

test("loading and empty grids keep their columns", () => {
  const source = orders(5)
  const loading = gridData(source, { limit: 10, loading: true })
  expect(loading).toMatchObject({ state: "loading", rows: [], total: 5, hasMore: false })
  expect(loading.columns).toHaveLength(7)
  expect(gridData({ ...source, rows: [] }, { limit: 10 })).toMatchObject({ state: "empty", rows: [], total: 0 })
})

test("bad sources and options are refused", () => {
  const source = orders(3)
  expect(() => gridData({ ...source, columns: [...source.columns, source.columns[0]!] }, { limit: 1 })).toThrow("unique ids")
  expect(() => gridData({ ...source, rows: [...source.rows, source.rows[0]!] }, { limit: 1 })).toThrow("unique keys")
  expect(() => gridData({ columns: [{ id: "x", label: "X", kind: "pivot" as "text" }], rows: [] }, { limit: 1 })).toThrow("kind")
  expect(() => gridData({ columns: [{ id: "x", label: "X", kind: "currency" }], rows: [] }, { limit: 1 })).toThrow("currency")
  expect(() => gridData({ columns: [{ id: "x", label: "X", kind: "quantity" }], rows: [] }, { limit: 1 })).toThrow("unit")
  expect(() => gridData({ columns: [{ id: "x", label: "X", kind: "text", width: 20 }], rows: [] }, { limit: 1 })).toThrow("widths")
  expect(() => gridData({ columns: [], rows: [] }, { limit: 1 })).toThrow("at least one column")
  expect(() => gridData(source, { limit: 0 })).toThrow("limit")
  expect(() => gridData(source, { limit: 1, sortBy: "nope" })).toThrow("Unknown grid sort column")
  expect(() => gridData(source, { limit: 1, sortBy: "lines" })).toThrow("not sortable")
  expect(() => gridData({ columns: [{ id: "s", label: "S", kind: "status" }], rows: [{ key: "a", values: { s: { value: "x", tone: "#f00" } } }] },
    { limit: 1 })).toThrow("tone")
})

test("sorting a column twice flips its direction", () => {
  expect(nextSort({ sortBy: "", sortDir: "asc" }, "amount")).toEqual({ sortBy: "amount", sortDir: "asc" })
  expect(nextSort({ sortBy: "amount", sortDir: "asc" }, "amount")).toEqual({ sortBy: "amount", sortDir: "desc" })
  expect(nextSort({ sortBy: "amount", sortDir: "desc" }, "amount")).toEqual({ sortBy: "amount", sortDir: "asc" })
  expect(nextSort({ sortBy: "amount", sortDir: "desc" }, "placed")).toEqual({ sortBy: "placed", sortDir: "asc" })
})
