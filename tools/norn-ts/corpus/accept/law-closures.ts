// Law closures compiled from typed source.
// Covers captured constants and helper expressions.

import { Schema } from "effect"
import { Norn } from "@norn/authoring"

const Line = Schema.Struct({ amount: Schema.Int, sku: Schema.String })
const Entry = Schema.Struct({ status: Schema.Literals(["draft", "posted"]), issue_date: Schema.String, due_date: Schema.String, debit: Schema.Int, credit: Schema.Int, debit_sku: Schema.String, credit_sku: Schema.String, lines: Schema.Array(Line) })
const PostingGuard: Norn.CoreProgram = {
  params: [],
  body: {
    lets: [
      { id: 0, ty: { kind: "enum", values: ["draft", "posted"] }, op: { kind: "read", path: { alias: "self", property: "status" } } },
      { id: 1, ty: { kind: "enum", values: [] }, op: { kind: "const", value: { kind: "enum", value: "draft" } } },
      { id: 2, ty: { kind: "bool" }, op: { kind: "bin", fun: "eq", lhs: 0, rhs: 1 } },
    ],
    result: 2,
  },
}

export const JournalLine = Norn.type({
  name: "books.JournalLine",
  title: "Journal line",
  version: "0.1.0",
  properties: Schema.Struct({ line_id: Schema.String, amount: Schema.Int, sku: Schema.String }),
  identity: [{ name: "primary", properties: ["line_id"] }],
})

export const JournalEntry = Norn.type({
  name: "books.JournalEntry",
  title: "Journal entry",
  version: "0.1.0",
  properties: Schema.Struct({ entry_id: Schema.String, status: Schema.Literals(["draft", "posted"]), issue_date: Norn.date(), due_date: Norn.date(), debit: Schema.Int, credit: Schema.Int, debit_sku: Schema.String, credit_sku: Schema.String }),
  identity: [{ name: "primary", properties: ["entry_id"] }],
  links: [{ id: "lines", target: JournalLine, cardinality: { to: "many", from: "one" } }],
  lifecycles: [{
    property: "status", initial: ["draft"], terminal: ["posted"],
    transitions: [{ id: "post", from: ["draft"], to: "posted", guards: [PostingGuard] }],
  }],
})

export const balanced = Norn.law({
  id: "books.JournalEntry.balanced.law",
  title: "A posted entry nets to zero.",
  version: "0.1.0",
  law: {
    id: "books.JournalEntry.balanced",
    lawVersion: "0.1",
    owner: "books",
    severity: "error",
    rationale: "A posted entry nets to zero.",
    provenance: { source: "authoring_sdk" },
    scope: { root: { kind: "app", id: "books" }, objectTypes: ["books.JournalEntry"] },
    subject: "books.JournalEntry",
    condition: Norn.expression(Entry, (self) => self.status === "posted"),
    modality: { kind: "always" },
    response: {
      kind: "predicate",
      expression: Norn.expression(Entry, (self) =>
        Norn.sum([{ amount: self.debit, sku: self.debit_sku }, { amount: self.credit, sku: self.credit_sku }].map((l) => l.amount)) === 0
        && [{ amount: self.debit, sku: self.debit_sku }, { amount: self.credit, sku: self.credit_sku }].every((l) => l.amount !== 0)
        && ![{ amount: self.debit, sku: self.debit_sku }, { amount: self.credit, sku: self.credit_sku }].some((l) => l.sku.startsWith("VOID-") && [1, 2].some((p) => l.amount === p))
        && Norn.addDays(self.issue_date, 30) >= Norn.parseDate(self.due_date)),
    },
  },
  dependencies: [{ artifactId: "books.JournalEntry.entity", kind: "entity", version: "0.1.0", required: true }],
})
