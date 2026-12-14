import { test } from "bun:test"
import assert from "node:assert/strict"
import { join } from "node:path"
import { Effect, checkContract } from "./property.ts"
import { control, typeErrors } from "./type-rejections.ts"

const tsconfig = join(import.meta.dir, "../tsconfig.json")
const at = (path: string) => JSON.stringify(join(import.meta.dir, "..", path))

const suites = [
  {
    prelude: [
      `import type { CoreOp, RulePayloadV3 } from ${at("src/v2/core-wire.ts")}`,
      `import type { CoreWireOp } from ${at("src/builder/core-program.ts")}`,
    ].join("\n"),
    cases: [
      control,
      { name: "The builder wire shares invariant tally measures, so comparisons stay spelled out.", source: 'export const badBuilderTally: CoreWireOp = { kind: "tally", list: 0, measure: { kind: "sum-compare", cmp: "eq", rhs: 1 } }' },
      { name: "Count carries no comparison; compare its Int result with an ordinary bin op.", source: 'export const badTallyCount: CoreOp = { kind: "tally", list: 0, measure: { kind: "count", cmp: "greater", rhs: 1 } }' },
      { name: "Tokens splits on fixed ASCII alphanumeric runs; it takes no mode.", source: 'export const badTokensMode: CoreOp = { kind: "tokens", text: 0, maxCount: 8, maxBytes: 16, mode: "words" }' },
      { name: "An invariant cannot depend on a caller-supplied parameter.", source: 'export const invalidParams: RulePayloadV3["params"] = { amount: { kind: "int", lo: 0, hi: 1 } }' },
    ],
  },
  {
    prelude: `import { closeLot } from ${at("templates/agent-v2/rejected.ts")}`,
    cases: [
      control,
      { name: "A plain string is not an ObjectId; ids come from reads and SDK calls.", source: 'void closeLot.submit({ lot: "L1" }, closeLot.proof)' },
    ],
  },
  {
    prelude: `import { Norn, T } from ${at("src/v2/index.ts")}\nconst pay = Norn.domain({ namespace: "pay", version: "1.0.0", scope: ["org", "environment"], access: "pay.ops" })\nexport const ValidWithEndings = Norn.object(pay, { name: "Payout", implements: ["finance.Payment"], properties: { ref: T.text({ maxBytes: 32 }) }, lifecycle: { states: ["pending", "dispatched", "settled", "rejected"], initial: "pending", endings: { settled: "completed", rejected: "cancelled" } } })\nexport const ValidWithoutEndings = Norn.object(pay, { name: "Memo", implements: ["finance.Note"], properties: { ref: T.text({ maxBytes: 32 }) }, lifecycle: { states: ["draft", "closed"], initial: "draft" } })\nexport const ValidExtended = Norn.object(pay, { name: "WirePayout", extends: ValidWithEndings, properties: { iban: T.text({ maxBytes: 34 }) } })`,
    cases: [
      control,
      { name: "Lifecycle endings reject undeclared states.", source: 'export const BadEndingState = Norn.object(pay, { name: "BadState", implements: ["finance.Payment"], properties: { ref: T.text({ maxBytes: 32 }) }, lifecycle: { states: ["pending", "settled"], initial: "pending", endings: { settled: "completed", ghost: "cancelled" } } })' },
      { name: "Lifecycle endings reject unknown outcome names.", source: 'export const BadEndingOutcome = Norn.object(pay, { name: "BadOutcome", implements: ["finance.Payment"], properties: { ref: T.text({ maxBytes: 32 }) }, lifecycle: { states: ["pending", "settled"], initial: "pending", endings: { settled: "done" } } })' },
    ],
  },
]

test("every rejected wire shape and template call is a compile error located in its own line", () => Effect.runPromise(checkContract(
  "tsrs rejects each case after a prelude that compiles alone",
  suites,
  suite => typeErrors(tsconfig, suite.prelude, suite.cases),
  (suite, results) => Effect.sync(() => {
    for (const result of results) {
      assert.deepEqual(result.misplaced, [], result.name)
      assert.equal(result.codes.length > 0, result.name !== control.name, `${result.name}: ${result.codes.join(", ")}`)
    }
    assert.equal(results.length, suite.cases.length)
  }),
)), 60_000)
