
const labels = Object.freeze({ order: "Order", customer: "Customer", day: "Date", status: "Status", amount: "Order value" })
const label = (id) => labels[id] ?? "Balance"
export function orderTable(book, page, term, sorted, falling, limit, more) {
  const want = term.toLowerCase()
  const found = book.rows.filter(o => (page === "Orders" || page === "Outstanding" && o.open || page === "Paid" && !o.open || page === "Flagged" && o.flagged)
    && (o.customer + " " + o.id).toLowerCase().includes(want))
  const place = book.columns.findIndex(c => c.id === sorted)
  const rank = (o) => o.ranks[place] ?? 0
  const ordered = sorted === "" ? found : [...found].sort((a, b) => falling ? rank(b) - rank(a) : rank(a) - rank(b))
  const rows = ordered.slice(0, limit).map(o => {
    const cells = o.cells.map(c => ({ ...c, label: label(c.id), ...(c.kind === "status" ? { text: o.status, full: o.status } : {}) }))
    return { key: o.id, kind: "data", label: cells.map(c => c.label + ": " + c.text).join(", "), note: "", tag: "", cells, level: 0, fold: "", lit: false, movable: false }
  })
  const sortDir = falling ? "desc" : "asc"
  return { state: found.length ? "ready" : "empty", text: "", retry: false, columns: book.columns.map(c => ({ ...c, label: label(c.id), sort: c.id === sorted ? sortDir : "" })), rows, foot: [],
    total: found.length, shown: rows.length, start: 0, extent: rows.length, hasMore: more && found.length > limit, sortBy: sorted, sortDir, width: 848, fit: "row", pin: true, tree: false, movable: false, row: "", column: "" }
}
