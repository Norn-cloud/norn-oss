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
      { id: 0, ty: { kind: "int", lo: "-9223372036854775808", hi: "9223372036854775807" }, op: { kind: "read", path: { alias: "self", property: "debit" } } },
      { id: 1, ty: { kind: "int", lo: 0, hi: 0 }, op: { kind: "const", value: { kind: "int", value: 0 } } },
      { id: 2, ty: { kind: "bool" }, op: { kind: "bin", fun: "ne", lhs: 0, rhs: 1 } },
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
        Norn.sum([{ amount: self.debit }, { amount: self.credit }].map((l) => l.amount)) === 0
        && [{ amount: self.debit }, { amount: self.credit }].every((l) => l.amount !== 0)
        && ![{ amount: self.debit, voided: self.debit_sku.startsWith("VOID-") }, { amount: self.credit, voided: self.credit_sku.startsWith("VOID-") }].some((l) => l.voided && [1, 2].some((p) => l.amount === p))
        && Norn.parseDate(self.issue_date) <= Norn.parseDate("9999-12-01") && Norn.addDays(self.issue_date, 30) >= Norn.parseDate(self.due_date)),
    },
  },
  dependencies: [{ artifactId: "books.JournalEntry.entity", kind: "entity", version: "0.1.0", required: true }],
})


// Linked rows require a law over the posted entry. The transition guard
// above sees only the entry's own fields.
export const postingWindow = Norn.law({
  id: "books.JournalEntry.posting_window.law",
  title: "Posted entries require two nonzero lines and a bounded settlement window.",
  version: "0.1.0",
  law: {
    id: "books.JournalEntry.posting_window",
    lawVersion: "0.1",
    owner: "books",
    severity: "error",
    rationale: "Require two nonzero lines and a settlement window of at most 90 days.",
    provenance: { source: "authoring_sdk" },
    scope: { root: { kind: "app", id: "books" }, objectTypes: ["books.JournalEntry"] },
    subject: "books.JournalEntry",
    condition: Norn.expression(Entry, (self) => self.status === "posted"),
    modality: { kind: "always" },
    response: {
      kind: "predicate",
      expression: Norn.expression(Entry, (self) => self.lines.filter((l) => l.amount !== 0).length >= 2 && Norn.daysBetween(self.issue_date, self.due_date) <= 90),
    },
  },
  dependencies: [{ artifactId: "books.JournalEntry.entity", kind: "entity", version: "0.1.0", required: true }],
})
