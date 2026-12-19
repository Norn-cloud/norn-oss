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
      `import { Agg, Norn } from ${at("src/v2/index.ts")}`,
      `import { book, balanced, pending, post, reliableBooks } from ${at("examples/journal-intent.ts")}`,
      'const constraint = { id: "c", name: "Match totals", goal: reliableBooks, priorityTier: "legal_normative", rationale: "Balance" } as const',
      'const objective = { id: "o", name: "Backlog", goal: reliableBooks, priorityTier: "operational_target", view: pending, unitCode: "rows" } as const',
      'const metrics = { ...pending, select: { high: Agg.max("debit"), flag: Agg.min("posted") } } as const',
      'Norn.objective(book, { ...objective, view: metrics, column: "high", direction: "maximize" })',
      'Norn.constraint(book, { ...constraint, law: balanced })',
      'Norn.objective(book, { ...objective, column: "rows", direction: "satisfy_band", lowerBound: 0, upperBound: 5 })',
    ].join("\n"),
    cases: [
      control,
      { name: "An action cannot occupy a law slot.", source: 'Norn.constraint(book, { ...constraint, law: post })' },
      { name: "An objective cannot count a grouping field.", source: 'Norn.objective(book, { ...objective, column: "posted", direction: "minimize" })' },
      { name: "A boolean aggregate cannot be used as a numeric target.", source: 'Norn.objective(book, { ...objective, view: metrics, column: "flag", direction: "minimize" })' },
      { name: "A declared threshold needs a value.", source: 'Norn.objective(book, { ...objective, column: "rows", direction: "achieve_threshold" })' },
      { name: "Hard constraints cannot use a tradeable priority.", source: 'Norn.constraint(book, { ...constraint, law: balanced, priorityTier: "strategic_mission" })' },
      { name: "External strings cannot stand in for goal bindings.", source: 'Norn.constraint(book, { ...constraint, goal: "book.other", law: balanced })' },
    ],
  },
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
      `import { E, Norn, T, type Currency, type Decimal, type Operand, type ObjectView, type WriteShape } from ${at("src/v2/index.ts")}`,
      'const rows = Norn.domain({ namespace: "rows", version: "1.0.0", scope: ["org"], access: "rows.ops" })',
      'const Invoice = Norn.object(rows, { name: "Invoice", properties: { total: T.decimal({scale:2,lo:"0",hi:"10.00"}), currency: T.enum(["EGP"]) } })',
      `declare module ${at("src/v2/index.ts")} { interface ObjectBindings { readonly "rows.Invoice": typeof Invoice; readonly "rows.Misnamed": typeof Invoice } }`,
      'const child = Norn.object(rows, { name: "Published", extends: "rows.Invoice", properties: { revision: T.int({lo:1,hi:2}) } })',
      'declare const row: ObjectView<"rows.Invoice">',
      'declare const published: ObjectView<typeof child>',
      'const inherited = published.currency === "EGP" && published.revision === 1',
      'const ok = row.total < E.dec("1.00") && row.currency === "EGP"',
      'const allowed: WriteShape<"rows.Invoice"> = { currency: "EGP" }',
      'const dollars: Operand<Currency<"USD">> = "USD"',
      'const change = Norn.action(rows, { id: "change", pins: { bill: "rows.Invoice" }, decide: () => ({ write: { bill: { currency: "EGP" } } }) })',
      'const near = E.le(E.abs(row.total - E.dec("1.00")), E.dec("0.01"))',
    ].join("\n"),
    cases: [
      control,
      { name: "Qualified reads check field names.", source: "void row.totla" },
      { name: "Qualified inheritance checks field names.", source: "void published.totla" },
      { name: "An object binding must name the declared type.", source: 'declare const invalid: ObjectView<"rows.Misnamed">; void invalid.total' },
      { name: "Qualified writes check field names.", source: 'const update: WriteShape<"rows.Invoice"> = { totla: 1 }' },
      { name: "Qualified writes preserve enum literals.", source: 'const update: WriteShape<"rows.Invoice"> = { currency: "USD" }' },
      { name: "Decision literals preserve enum choices.", source: 'Norn.action(rows, { id: "set", pins: { bill: Invoice }, decide: () => ({ write: { bill: { currency: "USD" } } }) })' },
      { name: "Decision writes reject extra fields.", source: 'Norn.action(rows, { id: "set", pins: { bill: "rows.Invoice" }, decide: () => ({ write: { bill: { currency: "EGP", totla: 1 } } }) })' },
      { name: "Decision writes reject extra bindings.", source: 'Norn.action(rows, { id: "set", pins: { bill: Invoice }, decide: () => ({ write: { bill: { currency: "EGP" }, typo: {} } }) })' },
      { name: "Qualified timers reject non-date fields.", source: 'Norn.action(rows, { id: "set", pins: { bill: "rows.Invoice" }, timers: [{ id: "later", at: { kind: "nextLocalDayStart", binding: "bill", property: "currency" }, action: change }], decide: () => ({}) })' },
      { name: "Enum writes cannot use unrestricted text.", source: 'const update: WriteShape<"rows.Invoice"> = { currency: E.text("EGP") }' },
      { name: "Currency literals respect the declared code.", source: 'const invalid: Operand<Currency<"USD">> = "EUR"' },
      { name: "Decimal expressions cannot pass as integer literals.", source: 'const count: Operand<number> = E.dec("1.00")' },
      { name: "Integer expressions cannot pass as decimal literals.", source: "const amount: Operand<Decimal> = E.int(1)" },
      { name: "Nullable expressions require handling absence.", source: 'void (E.read<Decimal | null>("row","amount") + E.dec("1.00"))' },
      { name: "Date comparisons reject numeric operands.", source: 'void E.le(E.date("2026-01-01"), E.dec("1.00"))' },
      { name: "Numeric comparisons reject dates.", source: 'void E.lt(E.int(1), E.date("2026-01-01"))' },
      { name: "Trim requires text.", source: 'void E.trim(E.bool(true))' },
      { name: "Numeric helpers reject text.", source: 'void E.add(E.text("no"), E.dec("1.00"))' },
      { name: "Release needs a purpose.", source: 'Norn.declassify(row.total > E.dec("1.00"), "rows.amount")' },
      { name: "Release rejects a constant.", source: 'Norn.declassify(true, "rows.amount", "comparison")' },
      { name: "A comparison stays boolean after release.", source: 'const tag: Operand<string> = Norn.declassify(row.total > E.dec("1.00"), "rows.amount", "comparison")' },
      { name: "Both conditional branches must fit the enum.", source: 'const tag: Operand<"high"> = Norn.declassify(row.total > E.dec("1.00") ? "high" : "low", "rows.amount", "comparison")' },
      { name: "Releasing an amount keeps the decimal brand.", source: 'const count: Operand<number> = Norn.declassify(row.total, "rows.amount", "comparison")' },
      { name: "Match inputs must be expressions or scalar values.", source: 'Norn.match([{}], [{ when: [true], value: "x" }])' },
      { name: "A collecting match returns a list.", source: 'const hit: Operand<string> = Norn.match([row.total > E.dec("1.00")], [{ when: [true], value: "x" }], {hitPolicy:"collect"})' },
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
