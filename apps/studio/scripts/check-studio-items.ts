import assert from "node:assert/strict"
import { addedUp, markLines, newerList, shownLines, sinceShown } from "../exact/item-rows.ts"
import type { WorkColumn } from "../exact/work-items.ts"
import { freshLines } from "../exact/generated-model.ts"

let state = 41
const roll = (below: number) => (state = (state * 48271) % 2147483647) % below
const column = (key: string, kind: WorkColumn["kind"], money = false): WorkColumn => ({ key, label: key, kind, required: true, code: "", type: JSON.stringify({ kind }), money, left: "", right: "", options: [] })
const columns = [column("item", "text"), column("lot", "text"), column("count", "int"), column("price", "decimal", true)]
const rows = () => Array.from({ length: roll(7) }, () => ({ values: { item: "ab"[roll(2)], lot: "xyz"[roll(3)], count: roll(4) || null, ...roll(9) ? { price: roll(4) + ".50" } : {} } }))
const plain = (lines: ReturnType<typeof markLines>) => lines.map(line => ({ ...line, mark: "", cells: line.cells.map(cell => ({ ...cell, before: "" })) }))
const byId = (lines: ReturnType<typeof markLines>) => [...lines].sort((a, b) => a.id < b.id ? -1 : 1)

let marks = 0
for (let round = 0; round < 5000; round++) {
  const before = shownLines(columns, rows(), "USD"), after = shownLines(columns, rows(), "USD"), marked = markLines(before, after)
  assert.equal(new Set(after.map(line => line.id)).size, after.length, "every line has its own name")
  assert.deepEqual(plain(marked.filter(line => line.mark !== "removed")), after, "the marked list shows every current line, unaltered and in order")
  const undone = marked.filter(line => line.mark !== "added").map(line => ({ ...line, mark: "" as const, cells: line.cells.map(cell => ({ ...cell, label: cell.before === "—" ? "" : cell.before || cell.label, before: "", hidden: "" as const })) }))
  assert.deepEqual(byId(undone).map(line => line.id), byId(before).map(line => line.id), "taking the marks back gives the earlier lines")
  for (const line of undone) for (const cell of line.cells) {
    const own = before.find(item => item.id === line.id)!.cells.find(item => item.id === cell.id)!, now = after.find(item => item.id === line.id)?.cells.find(item => item.id === cell.id)
    if (!own.hidden && !now?.hidden) assert.equal(cell.label, own.label, "a changed value says what it was")
  }
  assert.ok(markLines(after, after).every(line => !line.mark), "nothing is marked when nothing changed")
  marks += marked.filter(line => line.mark).length
}
for (let page = 0; page < 500; page++) {
  const lists = Array.from({ length: 2 + roll(5) }, () => shownLines(columns, rows(), "USD"))
  for (const lines of [...lists, lists[0]!]) {
    const view = sinceShown(String(page), { state: "ready", label: "", columns: [], lines, total: "", totalLabel: "", changed: false })
    assert.deepEqual(view.lines, markLines(lists[0]!, lines), "however many changes follow, the marks compare with the first list shown")
    assert.equal(view.changed, view.lines.some(line => line.mark), "the notice shows exactly when a line is marked")
  }
  assert.ok(!sinceShown(String(page), { state: "ready", label: "", columns: [], lines: lists[0]!, total: "", totalLabel: "", changed: false }).changed, "going back to the first list takes the marks away")
}
const written = () => Array.from({ length: 1 + roll(5) }, () => ["ab"[roll(2)], "xyz"[roll(3)], 1 + roll(4), roll(4) + ".50"].join("\t")).join("\n")
for (let round = 0; round < 2000; round++) {
  const from = written(), now = written(), ask = { columns, summed: "price", label: "", total: "Total", unit: "USD" }, [view, ...rest] = newerList({ ...ask, from, now })
  assert.equal(rest.length, 0)
  assert.equal(!!view, from !== now, "a newer list appears exactly when the list differs from the one the person started from")
  if (view) assert.equal(view.lines.filter(line => line.mark !== "removed").length, now.split("\n").length, "every line of the newer list is shown")
  assert.equal(newerList({ ...ask, from: "", now }).length, 0, "without an edit there is nothing to compare")
  assert.equal(newerList({ ...ask, from, now: "" })[0]!.state, "failed", "a list that can’t be read is never shown as empty")
}
let short = 0
for (let round = 0; round < 3000; round++) {
  const all = Array.from({ length: roll(6) }, () => ({ values: { item: "ab"[roll(2)], lot: "x", count: 1, price: roll(4) + "." + roll(10) + "0" } }))
  const cents = (list: typeof all) => list.reduce((sum, { values }) => sum + Math.round(Number(values.price) * 100), 0), seen = all.filter(() => roll(6)), stated = (cents(all) / 100).toFixed(2)
  const held = addedUp({ state: "ready", label: "", columns: [], lines: shownLines(columns, seen, "USD"), total: stated, totalLabel: "", changed: false }, "price", { kind: "decimal", scale: 2 }, stated)
  assert.equal(held.partial, cents(seen) !== cents(all), "a list says it may be incomplete exactly when its items don’t add up")
  assert.equal(held.view.total, held.partial ? "" : stated, "a total stands only under a list that adds up to it")
  short += Number(held.partial)
}
assert.ok(short > 200)
let spared = 0
for (let round = 0; round < 5000; round++) {
  const bindings = Array.from({ length: 1 + roll(4) }, (_, at) => ({ name: "r" + at, mode: (["pin", "consume", "produce"] as const)[roll(3)]!, objectType: "abc"[roll(3)]! }))
  const sources = Array.from({ length: roll(4) }, () => ({ type: "cde"[roll(3)]!, binding: "r" + roll(5) })), fresh = freshLines(bindings, sources)
  for (const type of "abcde") {
    const existing = bindings.some(binding => binding.mode !== "produce" && (binding.objectType === type || sources.some(source => source.type === type && source.binding === binding.name)))
    if (existing) assert.ok(!fresh.has(type), "a step on an existing record keeps the warning about its lines")
    if (fresh.has(type)) assert.ok(sources.some(source => source.type === type && bindings.some(binding => binding.name === source.binding && binding.mode === "produce")), "only lines of a record the step adds go without the warning")
  }
  spared += fresh.size
}
assert.ok(spared > 0, "a new record's own lines are not called replaced")
console.log("items: 5000 pairs of lists, " + marks + " marks, every one says what changed")
