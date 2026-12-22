export const grants = "net.fetch http://127.0.0.1:4872"
import type { Result } from "./app.contract"
type Book = Result<"orderBook">
type GridData = Result<"orderTable">
let held: Book | undefined
async function orderBook(): Promise<Book> { return held = await (await fetch("/orders.json")).json() as Book }
const labels: Record<string, string> = { order: "Order", customer: "Customer", day: "Date", status: "Status", amount: "Order value" }
const label = (id: string) => labels[id] ?? "Balance"
function orderTable(page: string, term: string, sorted: string, falling: boolean, limit: number, more: boolean): GridData {
  const book = held!
  const want = term.toLowerCase()
  const found = book.rows.filter(o => (page === "Orders" || page === "Outstanding" && o.open || page === "Paid" && !o.open || page === "Flagged" && o.flagged)
    && (o.customer + " " + o.id).toLowerCase().includes(want))
  const place = book.columns.findIndex(c => c.id === sorted)
  const rank = (o: Book["rows"][number]) => o.ranks[place] ?? 0
  const ordered = sorted === "" ? found : [...found].sort((a, b) => falling ? rank(b) - rank(a) : rank(a) - rank(b))
  const rows = ordered.slice(0, limit).map(o => {
    const cells = o.cells.map(c => ({ ...c, label: label(c.id), ...(c.kind === "status" ? { text: o.status, full: o.status } : {}) }))
    return { key: o.id, kind: "data", label: cells.map(c => c.label + ": " + c.text).join(", "), note: "", tag: "", cells, level: 0, fold: "", lit: false, movable: false }
  })
  const sortDir = falling ? "desc" : "asc"
  return { state: found.length ? "ready" : "empty", text: "", retry: false, columns: book.columns.map(c => ({ ...c, label: label(c.id), sort: c.id === sorted ? sortDir : "" })), rows, foot: [],
    total: found.length, shown: rows.length, start: 0, extent: rows.length, hasMore: more && found.length > limit, sortBy: sorted, sortDir, width: 848, fit: "row", pin: true, tree: false, movable: false, row: "", column: "" }
}
export function answer(name: string, args: readonly unknown[]): never {
  if (name === "orderBook") return orderBook() as never
  if (name === "orderTable") return orderTable(...args as Parameters<typeof orderTable>) as never
  if (name === "trySample") return fetch("/me.json").then(() => ({ confirmed: true })) as never
  throw Error(name)
}
