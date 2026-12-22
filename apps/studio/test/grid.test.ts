import { expect, test } from "bun:test"
import { billOfMaterials, formatDay, formatNumeric, gridData, gridKind, gridRanks, moveRow, nextSort, sortOrder, type GridSource } from "../exact/grid.ts"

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

const tree: GridSource = {
  columns: [{ id: "name", label: "Name", kind: "text" }, { id: "cost", label: "Cost", kind: "currency", currency: "USD", total: "sum" }],
  rows: [
    { key: "a", values: { name: "Beta" } }, { key: "a1", parent: "a", values: { name: "Two", cost: "0.2" } }, { key: "a2", parent: "a", values: { name: "One", cost: "0.1" } },
    { key: "b", values: { name: "Alpha", cost: "5" } }, { key: "c", values: { name: "Gamma" } }, { key: "c1", parent: "c", values: { name: "Unknown" } },
  ],
}

test("trees keep children under their parent, fold, sort among siblings and total exactly", () => {
  const g = gridData(tree, { limit: 10 })
  expect(g.tree).toBe(true)
  expect(g.rows.map(r => [r.key, r.level, r.fold])).toEqual([["a", 0, "open"], ["a1", 1, ""], ["a2", 1, ""], ["b", 0, ""], ["c", 0, "open"], ["c1", 1, ""]])
  expect(g.rows[0]!.cells[1]!.text).toBe("0.30 USD")
  expect(g.rows[4]!.cells[1]).toMatchObject({ text: "—", full: "" })
  expect(gridData(tree, { limit: 10, folded: ["a"] }).rows.map(r => r.key)).toEqual(["a", "b", "c", "c1"])
  expect(gridData(tree, { limit: 10, sortBy: "name" }).rows.map(r => r.key)).toEqual(["b", "a", "a2", "a1", "c", "c1"])
  const known = { ...tree, rows: tree.rows.slice(0, 4) }
  const total = gridData(known, { limit: 10, total: "Total" })
  expect(total.foot.map(r => r.cells.map(c => c.text))).toEqual([["Total", "5.30 USD"]])
  expect(gridData(tree, { limit: 10, total: "Total" }).foot[0]!.cells[1]!.text).toBe("—")
  expect(() => gridData({ ...tree, rows: [{ key: "x", parent: "y", values: {} }, { key: "y", parent: "x", values: {} }] }, { limit: 1 })).toThrow("loop")
  expect(() => gridData({ ...tree, rows: [{ key: "x", parent: "z", values: {} }] }, { limit: 1 })).toThrow("Unknown parent")
})

test("a bill of materials multiplies quantities down each level and rolls cost up", () => {
  const source = billOfMaterials([
    { key: "desk", item: "Desk", quantity: 2, unit: "pcs" }, { key: "leg", parent: "desk", item: "Leg", quantity: 4, unit: "pcs" },
    { key: "tube", parent: "leg", item: "Tube", quantity: "1.4", unit: "m", cost: "6.35" }, { key: "bolt", parent: "leg", item: "Bolt", quantity: 3, unit: "pcs", cost: "0.085" },
  ], "USD", { item: "Item", each: "Per unit", needed: "Needed", price: "Unit cost", cost: "Cost" })
  const rows = gridData(source, { limit: 10 }).rows
  expect(rows.map(r => [r.level, r.cells[2]!.text, r.cells[4]!.text])).toEqual([[0, "2 pcs", "73.16 USD"], [1, "8 pcs", "73.16 USD"], [2, "11.2 m", "71.12 USD"], [2, "24 pcs", "2.04 USD"]])
})

test("groups are headings that hold rows without counting as rows", () => {
  const source: GridSource = { columns: [{ id: "what", label: "Action", kind: "text" }, { id: "buyer", label: "Buyer", note: "3 people", kind: "action", press: true }],
    rows: [{ key: "g", heading: "Orders", tag: "Set by the app", values: {} }, { key: "v", parent: "g", values: { what: "View", buyer: { value: "Can do", tone: "emerald", note: "Own orders only", mark: "added" } } },
      { key: "x", parent: "g", values: { what: "Cancel", buyer: { value: "No access", disabled: true, reason: "Set by the app" } } }] }
  const g = gridData(source, { limit: 10, fit: "content", row: "v", column: "buyer" })
  expect(g).toMatchObject({ total: 2, shown: 2, extent: 3, tree: false, fit: "content", row: "v", column: "buyer" })
  expect(g.rows[0]).toMatchObject({ kind: "group", label: "Orders", tag: "Set by the app", fold: "open", cells: [] })
  expect(g.rows[1]).toMatchObject({ level: 0 })
  expect(g.rows[1]!.cells[1]).toMatchObject({ text: "Can do", tone: "emerald", note: "Own orders only", mark: "added", disabled: false })
  expect(g.rows[2]!.cells[1]).toMatchObject({ tone: "neutral", disabled: true, reason: "Set by the app" })
})

test("editable rows carry their editors, keep fixed last rows and move", () => {
  const source: GridSource = { columns: [{ id: "over", label: "Over", kind: "number", editor: "number" }, { id: "then", label: "Then", kind: "text", editor: "choice", options: [{ value: "ask", label: "Ask the manager" }] }],
    rows: ["a", "b", "c"].map(key => ({ key, lit: key === "b", values: { over: 1500, then: "ask" } })), foot: [{ key: "else", values: { over: { value: null, text: "", editor: "" }, then: "ask" } }] }
  const g = gridData(source, { limit: 10, movable: true })
  expect(g.rows.map(r => [r.movable, r.lit])).toEqual([[true, false], [true, true], [true, false]])
  expect(g.rows[0]!.cells[0]).toMatchObject({ text: "1,500", value: "1500", editor: "number", label: "Over" })
  expect(g.rows[0]!.cells[1]).toMatchObject({ text: "Ask the manager", value: "ask" })
  expect(g.foot[0]).toMatchObject({ key: "else", movable: false })
  expect(g.columns.every(c => !c.sortable)).toBe(true)
  expect(() => gridData(source, { limit: 10, movable: true, sortBy: "over" })).toThrow("own order")
  const keys = (key: string, before: string) => moveRow(source.rows, key, before).map(r => r.key).join("")
  expect([keys("a", "c"), keys("c", "a"), keys("a", ""), keys("b", "b")]).toEqual(["bac", "cab", "bca", "abc"])
  expect(() => gridData({ ...source, columns: [{ id: "then", label: "Then", kind: "text", editor: "choice" }] }, { limit: 1 })).toThrow("options")
})

test("a window of a long table says where it starts and how long the table is", () => {
  const source = orders(50_000, 5)
  const g = gridData(source, { start: 40_000, limit: 160, sortBy: "amount" })
  expect(g).toMatchObject({ start: 40_000, extent: 50_000, total: 50_000, shown: 160, hasMore: true })
  expect(g.rows[0]!.key).toBe(source.rows[sortOrder(source, "amount", "asc")[40_000]!]!.key)
  expect(gridData(source, { start: 49_999, limit: 160 })).toMatchObject({ start: 49_840, shown: 160, hasMore: false })
  expect(() => gridData(source, { limit: 1000, fit: "content" })).toThrow("stop at 500")
})

test("a grid without rows says why, and only an error offers another try", () => {
  const source = orders(5)
  expect(gridData(source, { limit: 5, part: { kind: "error", text: "Orders could not be read", retry: true } })).toMatchObject({ state: "error", text: "Orders could not be read", retry: true, rows: [], hasMore: false })
  for (const kind of ["empty", "refused", "no-access"] as const)
    expect(gridData(source, { limit: 5, part: { kind, text: "Nothing to show" } })).toMatchObject({ state: kind, text: "Nothing to show", retry: false, rows: [] })
  expect(() => gridData(source, { limit: 5, part: { kind: "refused", text: " " } })).toThrow("says why")
})

test("a row whose children are not loaded yet stays closed until they arrive", () => {
  const source: GridSource = { columns: [{ id: "name", label: "Name", kind: "text" }], rows: [{ key: "a", unloaded: true, values: { name: "A" } }] }
  const before = gridData(source, { limit: 5 })
  expect([before.tree, before.rows[0]!.fold]).toEqual([true, "closed"])
  const after = gridData({ ...source, rows: [...source.rows, { key: "b", parent: "a", values: { name: "B" } }] }, { limit: 5 })
  expect(after.rows.map(r => [r.key, r.fold])).toEqual([["a", "open"], ["b", ""]])
})
