import { test } from "bun:test"
import assert from "node:assert/strict"
import { Result } from "effect"
import { stockTraces } from "../fixtures/stock-parity/scenarios.ts"
import { StockTrace, parseStockTrace } from "../src/parity/stock-trace.ts"
import { Arbitrary, Effect, Schema, checkProperty, constantFrom, literals, matching, oneOf, shuffled } from "./property.ts"

const base = stockTraces.find(trace => trace.id === "duplicate-and-conflict-fifo")!
const header = { ...base, steps: [] }
const receipt = { kind: "receipt", warehouse: "a", quantity: "1.5", rate: "2.005" }
const command = { requestId: "receipt", effectiveAt: "2026-01-02T12:00:00Z", operation: receipt }
const serial = { kind: "serial", command, expected: { kind: "accepted" } }
const rejects = (input: unknown) => assert(Result.isFailure(Result.try(() => parseStockTrace(input))), JSON.stringify(input))

test("stock traces round-trip through the shared wire boundary and refuse extra members", () => Effect.runPromise(checkProperty(
  "a parsed trace equals its JSON copy, fixtures parse, and unknown members are refused",
  oneOf(
    Arbitrary.map(constantFrom(stockTraces), trace => ({ trace, fixture: true })),
    Arbitrary.map(Arbitrary.schema(StockTrace), trace => ({ trace, fixture: false })),
  ),
  ({ trace, fixture }) => Effect.sync(() => {
    assert.equal(new Set(stockTraces.map(known => known.id)).size, stockTraces.length)
    const wire = JSON.parse(JSON.stringify(trace))
    const parsed = Result.try(() => parseStockTrace(wire))
    if (fixture || Result.isSuccess(parsed)) assert.deepEqual(Result.getOrThrow(parsed), trace)
    rejects({ ...wire, postingHook: "custom" })
  }),
  { runs: 200 },
)))

test("stock quantities and rates refuse binary64, exponents and excess precision", () => Effect.runPromise(checkProperty(
  "only bounded decimal strings decode as stock amounts",
  Arbitrary.all({
    field: literals(["quantity", "rate"]),
    value: oneOf<unknown>(
      Arbitrary.schema(Schema.Finite),
      matching(/^[1-9][0-9]{0,3}[eE][+-]?[0-9]{1,3}$/),
      matching(/^[1-9][0-9]{0,3}\.[0-9]{7,24}$/),
      matching(/^[1-9][0-9]{12,20}$/),
    ),
  }),
  ({ field, value }) => Effect.sync(() => rejects({ ...header, steps: [{ ...serial, command: { ...command, operation: { ...receipt, [field]: value } } }] })),
)))

test("prior receipts keep their ownership under every order of a competing delivery", () => Effect.runPromise(checkProperty(
  "a return is valid after a concurrent delivery in any order and never after only a receipt",
  Arbitrary.all({ commands: shuffled([command, { ...command, operation: { kind: "delivery", warehouse: "a", quantity: "1" } }]), quantity: matching(/^[1-9][0-9]{0,3}$/) }),
  ({ commands, quantity }) => Effect.sync(() => {
    const barrier = { kind: "concurrent", commands, expected: "one-winner" }
    const returned = { ...serial, command: { ...command, requestId: "returned", operation: { kind: "return", delivery: "receipt", quantity } } }
    assert(parseStockTrace({ ...header, steps: [barrier, returned] }))
    assert.throws(() => parseStockTrace({ ...header, steps: [serial, barrier, returned] }), /prior delivery/)
  }),
)))
