import { test } from "bun:test"
import assert from "node:assert/strict"
import { stockTraces } from "../fixtures/stock-parity/scenarios.ts"
import { parseStockTrace } from "../src/parity/stock-trace.ts"

const base = stockTraces.find(trace => trace.id === "duplicate-and-conflict-fifo")
if (!base) throw new Error("Missing duplicate fixture")
const header = { ...base, steps: [] }
const receipt = { kind: "receipt", warehouse: "a", quantity: "1.5", rate: "2.005" }
const command = { requestId: "receipt", effectiveAt: "2026-01-02T12:00:00Z", operation: receipt }
const serial = { kind: "serial", command, expected: { kind: "accepted" } }

test("every synthetic trace round-trips through the shared wire boundary", () => {
  assert.equal(new Set(stockTraces.map(trace => trace.id)).size, stockTraces.length)
  assert(stockTraces.length >= 18)
  for (const trace of stockTraces) {
    assert.deepEqual(parseStockTrace(JSON.parse(JSON.stringify(trace))), trace)
    assert.throws(() => parseStockTrace({ ...trace, postingHook: "custom" }))
  }
})

test.each(["quantity", "rate"])("stock %s cannot use binary64 or excess precision", field => {
  for (const value of [1.5, "1e2", "1.0000000000000000001"]) {
    const operation = { ...receipt, [field]: value }
    assert.throws(() => parseStockTrace({ ...header, steps: [{ ...serial, command: { ...command, operation } }] }))
  }
})

test("prior receipts keep their ownership under every order of a competing delivery", () => {
  const delivery = { ...command, operation: { kind: "delivery", warehouse: "a", quantity: "1" } }
  const returned = { ...serial, command: { ...command, requestId: "returned", operation: { kind: "return", delivery: "receipt", quantity: "1" } } }
  for (const commands of [[command, delivery], [delivery, command]]) {
    const barrier = { kind: "concurrent", commands, expected: "one-winner" }
    assert(parseStockTrace({ ...header, steps: [barrier, returned] }))
    assert.throws(() => parseStockTrace({ ...header, steps: [serial, barrier, returned] }), /prior delivery/)
  }
})
