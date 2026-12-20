import { expect, test } from "bun:test"
import { viewSource } from "../exact/view-sources.ts"

const from = "report_reconciliation.ReconciliationCase"
const column = (value: unknown) => ({ name: "result", ty: { kind: "int" }, value })

test("maps admitted same-row fields and supported aggregates to their typed definitions", () => {
  expect(viewSource(column({ kind: "field", path: { property: "case_ref" } }), from))
    .toEqual({ kind: "field", field: "case_ref" })
  for (const kind of ["sum", "min", "max"] as const)
    expect(viewSource(column({ kind: "aggregate", fun: kind, path: { property: "amount_minor" } }), from))
      .toEqual({ kind, field: "amount_minor" })
  for (const kind of ["decimal", "quantity"] as const) {
    const average = column({ kind: "aggregate", fun: "avg", path: { property: "rating" } })
    expect(viewSource({ ...average, ty: { kind: "option", inner: { kind } } }, from))
      .toEqual({ kind: "avg", field: "rating" })
  }
  expect(viewSource(column({ kind: "aggregate", fun: "count" }), from))
    .toEqual({ kind: "count", field: "" })
})

test("keeps computed, malformed, unsupported and ambiguous definitions unknown", () => {
  for (const [raw, objectType] of [
    [column({ kind: "expression", path: { property: "amount_minor" } }), from],
    [column({ kind: "field", path: { property: "amount_minor", alias: "case" } }), from],
    [column({ kind: "field", path: { property: "amount_minor" } }), "ReconciliationCase"],
    [column({ kind: "field", path: { property: "amount_minor" } }), from + ".Extra"],
    [column({ kind: "aggregate", fun: "avg", path: { property: "amount_minor" } }), from],
    [column({ kind: "aggregate", fun: "count", path: { property: "amount_minor" } }), from],
    [column({ kind: "aggregate", fun: "sum" }), from],
    [column({ kind: "field", path: { property: "not a property" } }), from],
    [{ name: "result", ty: {}, value: { kind: "field", path: { property: "case_ref" } } }, from],
    [null, from],
  ] as const)
    expect(viewSource(raw, objectType)).toEqual({ kind: "unknown", field: "" })
})
