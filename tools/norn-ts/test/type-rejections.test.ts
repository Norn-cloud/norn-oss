import { test } from "bun:test"
import assert from "node:assert/strict"
import { join } from "node:path"
import { Effect, checkContract } from "./property.ts"
import { control, typeErrors } from "./type-rejections.ts"

const tsconfig = join(import.meta.dir, "../tsconfig.json")
const at = (path: string) => JSON.stringify(join(import.meta.dir, "..", path))

const suites = [
  {
    prelude: `import type { CoreOp, RulePayloadV3 } from ${at("src/v2/core-wire.ts")}`,
    cases: [
      control,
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
  {
    prelude: [
      `import { Norn, T } from ${at("src/v2/index.ts")}`,
      `const passes = Norn.domain({ namespace: "passes", version: "1.0.0", scope: ["org", "environment"], access: "passes.ops", timezone: "America/New_York" })`,
      `const DayPass = Norn.object(passes, { name: "DayPass", implements: ["commerce.Entitlement"], consumption: "affine", properties: { valid_through: T.date(), maybe_date: T.option(T.date()), note: T.text({ maxBytes: 32 }) }, lifecycle: { states: ["active", "redeemed", "expired"], initial: "active" } })`,
      `const expire = Norn.action(passes, { id: "expire", consumes: { pass: DayPass }, decide: () => ({ write: { pass: { status: "expired" } } }) })`,
      `export const issueValid = Norn.action(passes, { id: "issue", produces: { pass: DayPass }, timers: [{ id: "day_end", at: { kind: "nextLocalDayStart", binding: "pass", property: "valid_through" }, action: expire }, { id: "fallback_delay", after: "PT1H", action: expire }], decide: ({ input }) => ({ write: { pass: { valid_through: input.valid_through, maybe_date: null, note: "ok", status: "active" } } }) })`,
    ].join("\n"),
    cases: [
      control,
      { name: "Action timer rejects declaring both after and at.", source: 'export const badBoth = Norn.action(passes, { id: "bad_both", produces: { pass: DayPass }, timers: [{ id: "dup", after: "PT1H", at: { kind: "nextLocalDayStart", binding: "pass", property: "valid_through" }, action: expire }], decide: ({ input }) => ({ write: { pass: { valid_through: input.valid_through, maybe_date: null, note: "ok", status: "active" } } }) })' },
      { name: "Action timer rejects a raw time string as at.", source: 'export const badRaw = Norn.action(passes, { id: "bad_raw", produces: { pass: DayPass }, timers: [{ id: "raw", at: "2026-06-16T00:00:00Z", action: expire }], decide: ({ input }) => ({ write: { pass: { valid_through: input.valid_through, maybe_date: null, note: "ok", status: "active" } } }) })' },
      { name: "Action timer rejects non-date properties on the bound record.", source: 'export const badProp = Norn.action(passes, { id: "bad_prop", produces: { pass: DayPass }, timers: [{ id: "prop", at: { kind: "nextLocalDayStart", binding: "pass", property: "note" }, action: expire }], decide: ({ input }) => ({ write: { pass: { valid_through: input.valid_through, maybe_date: null, note: "ok", status: "active" } } }) })' },
      { name: "Action timer rejects optional date properties.", source: 'export const badOpt = Norn.action(passes, { id: "bad_opt", produces: { pass: DayPass }, timers: [{ id: "opt", at: { kind: "nextLocalDayStart", binding: "pass", property: "maybe_date" }, action: expire }], decide: ({ input }) => ({ write: { pass: { valid_through: input.valid_through, maybe_date: null, note: "ok", status: "active" } } }) })' },
      { name: "Action timer rejects binding a consumed resource as its deadline source.", source: 'export const badConsumed = Norn.action(passes, { id: "bad_consumed", consumes: { pass: DayPass }, timers: [{ id: "consumed", at: { kind: "nextLocalDayStart", binding: "pass", property: "valid_through" }, action: expire }], decide: () => ({ write: { pass: { status: "redeemed" } } }) })' },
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
