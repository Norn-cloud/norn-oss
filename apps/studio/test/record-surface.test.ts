import { expect, test } from "bun:test"
import { localDate, localInstant } from "../exact/record-model.ts"
import { activityFrom, fieldCategory, fieldGroups, historyRows, lifecycleStates, tableColumns, tableRows, type SurfaceField } from "../exact/record-surface.ts"

const fields: SurfaceField[] = [
  { key: "notes", label: "Notes", kind: "text" },
  { key: "due_on", label: "Due", kind: "date" },
  { key: "total", label: "Total", kind: "currency" },
  { key: "approved_by", label: "Approved by", kind: "text" },
  { key: "customer", label: "Customer", kind: "reference" },
  { key: "title", label: "Title", kind: "text" },
  { key: "invoice_number", label: "Invoice number", kind: "text" },
  { key: "created_at", label: "Created", kind: "instant" },
  { key: "quantity", label: "Quantity", kind: "quantity" },
  { key: "status", label: "Status", kind: "enum", options: [{ id: "open", label: "Open", tone: "amber" }] },
]

test("default grouping puts identity, amounts, dates, people and references before the rest", () => {
  const groups = fieldGroups(fields, { title: "Beacon", total: { amount: "1200.5", currency: "EUR" }, customer: "c-7", status: "open" }, [], [],
    { customer: { type: "crm.Customer" } })
  expect(groups.map(g => [g.code, g.label, g.values.map(v => v.id)])).toEqual([
    ["identity", "Names and references", ["title", "invoice_number"]],
    ["amounts", "Amounts", ["total", "quantity"]],
    ["dates", "Dates and times", ["due_on", "created_at"]],
    ["people", "People", ["approved_by"]],
    ["references", "Linked records", ["customer"]],
    ["other", "Other details", ["notes", "status"]],
  ])
  const total = groups[1]!.values[0]!
  expect(total).toMatchObject({ kind: "money", state: "value", value: "1,200.5 EUR" })
  expect(groups[4]!.values[0]).toMatchObject({ kind: "reference", linkType: "crm.Customer", linkId: "c-7", value: "c-7" })
  expect(groups[5]!.values[1]).toMatchObject({ kind: "enum", value: "Open", tone: "amber" })
  expect(fieldCategory({ key: "customer_id", kind: "reference" })).toBe("references")
  expect(fieldCategory({ key: "owner", kind: "reference" })).toBe("people")
})

test("explicit groups come first and no group holds more than eight fields", () => {
  const many: SurfaceField[] = Array.from({ length: 19 }, (_, i) => ({ key: "extra_" + i, label: "Extra " + i, kind: "text" }))
  const groups = fieldGroups([{ key: "iban", label: "IBAN", kind: "text", group: "Bank account" }, ...many], {})
  expect(groups.map(g => [g.id, g.label, g.code, g.values.length])).toEqual([
    ["bank-account", "Bank account", "", 1],
    ["other", "Other details", "other", 8],
    ["other-2", "", "", 8],
    ["other-3", "", "", 3],
  ])
})

test("masked and withheld fields never carry their value and empty fields are marked", () => {
  const [group] = fieldGroups(
    [{ key: "tax_id", label: "Tax ID", kind: "text", group: "Tax" }, { key: "salary", label: "Salary", kind: "currency", group: "Tax" },
      { key: "region", label: "Region", kind: "text", group: "Tax" }, { key: "tags", label: "Tags", kind: "json", group: "Tax" }],
    { tax_id: "DE123", salary: { amount: "90000", currency: "EUR" }, region: "", tags: [] }, ["tax_id", "salary"], ["salary"])
  expect(group!.values.map(v => [v.id, v.state, v.value])).toEqual([
    ["tax_id", "masked", ""], ["salary", "withheld", ""], ["region", "empty", ""], ["tags", "empty", ""],
  ])
})

test("activity joins receipts to their commit and lists the newest entry first", () => {
  const entries = activityFrom([
    { version: 1, commit: 10, recordedAt: "2026-12-01T09:00:00.000Z", writer: "Mapped from source", source: "erp · inv/1" },
    { version: 3, commit: 30, recordedAt: "2026-12-03T09:00:00.000Z", writer: "Action · billing.approve_invoice", source: "Source details unavailable" },
    { version: 2, commit: 20, recordedAt: "2026-12-02T09:00:00.000Z", writer: "Mapped from source", source: "erp · inv/1" },
  ], [
    { title: "Approved", at: "2026-12-03T09:00:00.000Z", receipt: "sha256:" + "a".repeat(64), commit: 30, by: "Mona", kind: "approval" },
    { title: "Reminder sent", at: "2026-12-04T10:30:00Z", receipt: "sha256:" + "b".repeat(64) },
    { title: "Change refused", at: "2026-12-02T09:00:00Z", receipt: "", kind: "refusal" },
  ])
  expect(entries.map(e => [e.id, e.kind, e.title])).toEqual([
    ["r1", "receipt", "Reminder sent"],
    ["v3", "approval", "Approved"],
    ["v2", "import", ""],
    ["r2", "refusal", "Change refused"],
    ["v1", "created", ""],
  ])
  expect(entries[1]).toMatchObject({ by: "Mona", at: "3 Dec 2026, 09:00 UTC", detail: "", version: 3, receipt: "sha256:" + "a".repeat(64) })
  expect(entries[2]).toMatchObject({ detail: "erp · inv/1", version: 2 })
  expect(activityFrom([{ version: 4, commit: 1, recordedAt: "2026-12-05T00:00:00Z", writer: "Action · reject_claim", source: "" }])[0])
    .toMatchObject({ kind: "refusal", title: "Reject claim" })
  expect(activityFrom([])).toEqual([])
})

test("lifecycle states mark done, current, upcoming and terminal", () => {
  expect(lifecycleStates(["approved", "draft", "submitted", "paid", "void"], "draft", ["paid", "void"], "submitted")).toEqual([
    { id: "draft", label: "Draft", state: "done", terminal: false },
    { id: "approved", label: "Approved", state: "done", terminal: false },
    { id: "submitted", label: "Submitted", state: "current", terminal: false },
    { id: "paid", label: "Paid", state: "terminal", terminal: true },
    { id: "void", label: "Void", state: "terminal", terminal: true },
  ])
  expect(lifecycleStates([{ id: "open", label: "Open" }, "closed"], "open", ["closed"], "closed").map(s => [s.id, s.state, s.terminal]))
    .toEqual([["open", "done", false], ["closed", "current", true]])
  expect(lifecycleStates(["open"], "open", [], "on_hold").map(s => [s.id, s.state])).toEqual([["open", "done"], ["on_hold", "current"]])
})

test("table rows sort stably, numerically and with blanks last", () => {
  const cols: SurfaceField[] = [
    { key: "name", label: "Name", kind: "text" }, { key: "amount", label: "Amount", kind: "decimal" },
    { key: "status", label: "Status", kind: "enum" },
  ]
  const records = [
    { id: "a", values: { name: "Item 10", amount: "9" }, status: "Open", tone: "amber" },
    { id: "b", values: { name: "item 2", amount: "1,200" } },
    { id: "c", values: { name: "Item 1", amount: "" } },
    { id: "d", values: { name: "Ítem 2", amount: "9" } },
  ]
  const ids = (rows: { id: string }[]) => rows.map(r => r.id)
  expect(ids(tableRows(cols, records, "name"))).toEqual(["c", "b", "d", "a"])
  expect(ids(tableRows(cols, records, "amount"))).toEqual(["a", "d", "b", "c"])
  expect(ids(tableRows(cols, records, "amount", true))).toEqual(["b", "a", "d", "c"])
  expect(ids(tableRows(cols, records, "missing"))).toEqual(["a", "b", "c", "d"])
  const [first] = tableRows(cols, records, "")
  expect(first!.cells).toEqual([
    { id: "name", value: "Item 10", align: "start", width: "wide", status: false, ltr: false, rank: 3 },
    { id: "amount", value: "9", align: "end", width: "narrow", status: false, ltr: true, rank: 0 },
    { id: "status", value: "Open", align: "start", width: "normal", status: true, ltr: false, rank: 0 },
  ])
  const byAmount = tableRows(cols, records, "").map(row => [row.id, row.cells[1]!.rank])
  expect(byAmount).toEqual([["a", 0], ["b", 2], ["c", 3], ["d", 1]])
  expect(tableColumns(cols).map(c => c.align)).toEqual(["start", "end", "start"])
})

test("object lineage becomes activity rows and rejects another record's lineage", () => {
  const doc = { objectType: "shop.Order", id: "O-1", truncated: false, versions: [
    { version: 2, commit: 7, logicalTime: Date.parse("2026-12-02T10:00:00Z"), definitionsVersion: 1, changedProperties: ["status", "amount_minor"] },
    { version: 1, commit: 3, logicalTime: Date.parse("2026-12-01T09:00:00Z"), definitionsVersion: 1, changedProperties: ["status"],
      reportedSource: { sourceRecordRef: { system: "erp", record: "o/1" }, sourceVersion: "1", mappingVersion: "1", fields: {} } },
  ] }
  const rows = historyRows(doc, "shop.Order", "O-1")
  expect(rows).toEqual([
    { version: 2, commit: 7, recordedAt: "2026-12-02T10:00:00.000Z", writer: "Updated", source: "", changed: ["status", "amount_minor"] },
    { version: 1, commit: 3, recordedAt: "2026-12-01T09:00:00.000Z", writer: "Mapped from source", source: "erp · o/1", changed: ["status"] },
  ])
  expect(activityFrom(rows).map(entry => [entry.kind, entry.title, entry.detail, entry.changed, entry.version])).toEqual([
    ["edit", "", "", "status, amount", 2], ["created", "", "erp · o/1", "", 1]])
  expect(() => historyRows(doc, "shop.Order", "O-2")).toThrow("Invalid history")
  expect(() => historyRows({ ...doc, versions: [{ version: 0, commit: 1, logicalTime: 1 }] }, "shop.Order", "O-1")).toThrow("Invalid history")
})

test("dates follow the page language and keep their order inside other text", () => {
  expect([localDate("2026-12-03"), localInstant("2026-12-03T09:05:00Z")]).toEqual(["3 Dec 2026", "3 Dec 2026, 09:05 UTC"])
  expect(localDate("2026-12-03", "ar")).toBe("\u20673 ديسمبر 2026\u2069")
  expect(localInstant("2026-12-03T09:05:00Z", "ar")).toBe("\u20673 ديسمبر 2026 · 09:05 UTC\u2069")
  expect([localDate("soon", "ar"), localInstant("soon", "ar")]).toEqual(["soon", "soon"])
})
