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
      `import { Agg, Norn, T } from ${at("src/v2/index.ts")}`,
      `import { book, balanced, pending, post, reliableBooks } from ${at("examples/journal-intent.ts")}`,
      'const constraint = { id: "c", name: "Match totals", goal: reliableBooks, priorityTier: "legal_normative", rationale: "Balance" } as const',
      'const objective = { id: "o", name: "Backlog", goal: reliableBooks, priorityTier: "operational_target", view: pending, unitCode: "rows" } as const',
      'const metrics = { ...pending, select: { high: Agg.max("debit"), flag: Agg.min("posted") } } as const',
      'const mass = T.decimal({ scale: 2, lo: "0.00", hi: "1.00", unit: { system: "ucum", code: "kg" } })',
      'const parcel = Norn.object(book, { name: "Parcel", implements: ["core.Process"], properties: { mass, tare: T.option(mass) } })',
      'const weights = Norn.view(book, { id: "weights", from: parcel, select: { total: Agg.sum("mass"), lowest: Agg.min("tare"), rows: Agg.count() } })',
      'const weight = { ...objective, view: weights, direction: "minimize" } as const',
      'Norn.objective(book, { ...weight, column: "total", unitCode: "kg" })',
      'Norn.objective(book, { ...weight, column: "lowest", unitCode: "kg" })',
      'Norn.objective(book, { ...weight, column: "rows", unitCode: "parcels" })',
      'Norn.objective(book, { ...objective, view: metrics, column: "high", direction: "maximize" })',
      'Norn.constraint(book, { ...constraint, law: balanced })',
      'Norn.constraint(book, { ...constraint, law: { on: parcel, inherited: "core.process.ordered" } })',
      'Norn.objective(book, { ...objective, column: "rows", direction: "satisfy_band", lowerBound: 0, upperBound: 5 })',
    ].join("\n"),
    cases: [
      control,
      { name: "An action cannot occupy a law slot.", source: 'Norn.constraint(book, { ...constraint, law: post })' },
      { name: "An inherited law requires an object handle.", source: 'Norn.constraint(book, { ...constraint, law: { on: "book.Parcel", inherited: "core.process.ordered" } })' },
      { name: "An action cannot inherit a rule.", source: 'Norn.constraint(book, { ...constraint, law: { on: post, inherited: "core.process.ordered" } })' },
      { name: "An inherited law needs a qualified identifier.", source: 'Norn.constraint(book, { ...constraint, law: { on: parcel, inherited: "ordered" } })' },
      { name: "An inherited law cannot override an attached predicate.", source: 'Norn.constraint(book, { ...constraint, law: { ...balanced, inherited: "core.process.ordered" } })' },
      { name: "An objective cannot count a grouping field.", source: 'Norn.objective(book, { ...objective, column: "posted", direction: "minimize" })' },
      { name: "A boolean aggregate cannot be used as a numeric target.", source: 'Norn.objective(book, { ...objective, view: metrics, column: "flag", direction: "minimize" })' },
      { name: "The view count cannot supply the unit of a mass sum.", source: 'Norn.objective(book, { ...weight, column: "total", unitCode: "parcels" })' },
      { name: "An optional minimum retains the exact unit code.", source: 'Norn.objective(book, { ...weight, column: "lowest", unitCode: "g" })' },
      { name: "A declared threshold needs a value.", source: 'Norn.objective(book, { ...objective, column: "rows", direction: "achieve_threshold" })' },
      { name: "Hard constraints cannot use a tradeable priority.", source: 'Norn.constraint(book, { ...constraint, law: balanced, priorityTier: "strategic_mission" })' },
      { name: "External strings cannot stand in for goal bindings.", source: 'Norn.constraint(book, { ...constraint, goal: "book.other", law: balanced })' },
    ],
  },
  {
    prelude: `import { Agg, Norn, T } from ${at("src/v2/index.ts")}
const desk = Norn.domain({ namespace:"desk", version:"1.0.0", scope:["org","environment"], access:"desk.read" })
const properties = { label:T.text({maxBytes:48}), rating:T.int({lo:1,hi:5}) }
const Ticket = Norn.object(desk,{name:"Ticket",properties,titleProperty:"label",summaryColumns:["rating"],fields:{label:{label:"Subject"}}})
export const Score = Norn.view(desk,{id:"score",from:Ticket,select:{average:Agg.avg("rating")},titleProperty:"average"})`,
    cases: [
      control,
      { name: "A title property is stored on the object.", source: 'void Norn.object(desk,{name:"Fake",properties,titleProperty:"missing"})' },
      { name: "Field visibility names an existing property.", source: 'void Norn.object(desk,{name:"Fake",properties,fields:{missing:{hidden:true}}})' },
      { name: "Summaries use only selected view aliases.", source: 'void Norn.view(desk,{id:"fake",from:Ticket,select:{average:Agg.avg("rating")},summaryColumns:["rating"]})' },
      { name: "View field labels use selected aliases.", source: 'void Norn.view(desk,{id:"fake",from:Ticket,select:{average:Agg.avg("rating")},fields:{rating:{label:"Label"}}})' },
      { name: "A text column has no average.", source: 'void Norn.view(desk,{id:"fake",from:Ticket,select:{wrong:Agg.avg("label")}})' },
      { name: "Refusal copy is text.", source: 'void Norn.refusal(desk,{code:"invalid",message:42})' },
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
      { name: "A nested interface needs a capitalized type.", source: 'export const lower = Norn.object(pay, { name: "Report", implements: ["core.analytics.restatement"], properties: { id: T.text({ maxBytes: 32 }) } })' },
      { name: "An interface needs a namespace.", source: 'export const short = Norn.object(pay, { name: "Report", implements: ["RestatementEvidence"], properties: { id: T.text({ maxBytes: 32 }) } })' },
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
      { name: "Nearest quotients require decimal operands.", source: 'E.nearestQuotients(row.total, E.int(1))' },
      { name: "A rounded tie can produce two candidates.", source: 'const q: Operand<Decimal> = E.nearestQuotients(row.total, E.dec("2.00"))' },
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
  {
    prelude: [
      `import { E, Norn, T } from ${at("src/v2/index.ts")}`,
      'const rec = Norn.domain({ namespace: "rec", version: "1.0.0", scope: ["org"], access: "rec.ops" })',
      'const Case = Norn.object(rec, { name: "Case", properties: { id: T.text({ maxBytes: 32 }) }, lifecycle: { states: ["pending", "closed"], initial: "pending" } })',
      'const SameShape = Norn.object(rec, { name: "SameShape", properties: { id: T.text({ maxBytes: 32 }) }, lifecycle: { states: ["pending", "closed"], initial: "pending" } })',
      'const SubCase = Norn.object(rec, { name: "SubCase", extends: Case, properties: { note: T.text({ maxBytes: 32 }) } })',
      'const Empty = Norn.object(rec, { name: "Empty", properties: {} })',
      'const Token = Norn.object(rec, { name: "Token", consumption: "affine", properties: { code: T.text({ maxBytes: 16 }) } })',
      `declare module ${at("src/v2/index.ts")} { interface ObjectBindings { readonly "rec.Case": typeof Case; readonly "rec.Misnamed": typeof Case } }`,
      'const Link = Norn.object(rec, { name: "Link", properties: { id: T.text({ maxBytes: 32 }) }, links: { prior: T.link(Case, "one"), next: T.link(Case, "one"), named: T.link("rec.Case", "one"), external: T.link("rec.External", "one"), empty: T.link(Empty, "one"), misnamed: T.link("rec.Misnamed", "one"), opt: T.link(Case, "optional"), many: T.link(Case, "many"), requiredMany: T.link(Case, "oneOrMore") } })',
      'const badRefusal = Norn.refusal(rec, { code: "bad", status: "invalid" })',
      'export const validRevision = Norn.action(rec, { id: "valid_revision", pins: { prior_case: Case }, consumes: { token: Token }, produces: { revised_case: Case, revision_link: Link, ext: "rec.External" }, input: { id: T.text({ maxBytes: 32 }), link_id: T.text({ maxBytes: 32 }) }, decide: ctx => ({ write: { revised_case: { id: ctx.input.id, status: "pending" }, revision_link: { id: ctx.input.link_id, prior: ctx.prior_case, next: ctx.revised_case, named: ctx.revised_case, opt: ctx.revised_case, external: ctx.ext } } }) })',
    ].join("\n"),
    cases: [
      control,
      { name: "Concatenation preserves the element type.", source: 'export const mixed = E.listConcat(E.param<readonly number[]>("left"), E.param<readonly boolean[]>("right"))' },
      { name: "A pinned lookalike is not interchangeable with the link target.", source: 'export const wrongPin = Norn.action(rec, { id: "wrong_pin", pins: { prior_case: SameShape }, produces: { revision_link: Link }, decide: ctx => ({ write: { revision_link: { prior: ctx.prior_case } } }) })' },
      { name: "Produced bindings cannot have declared properties read before commit.", source: 'export const readProp = Norn.action(rec, { id: "read_prop", produces: { revised_case: Case }, decide: ctx => ({ write: { revised_case: { id: ctx.revised_case.id } } }) })' },
      { name: "Produced bindings cannot have lifecycle status read before commit.", source: 'export const readStatus = Norn.action(rec, { id: "read_status", produces: { revised_case: Case }, refusal: [badRefusal], decide: ctx => ({ refuse: [Norn.refuseIf(ctx.revised_case.status === "closed", badRefusal)] }) })' },
      { name: "Produced bindings cannot have link properties read before commit.", source: 'export const readLink = Norn.action(rec, { id: "read_link", produces: { revision_link: Link }, decide: ctx => ({ write: { revision_link: { prior: ctx.revision_link.prior } } }) })' },
      { name: "Produced link target rejects another produced object with identical structure.", source: 'export const wrongShape = Norn.action(rec, { id: "wrong_shape", produces: { other: SameShape, revision_link: Link }, decide: ctx => ({ write: { revision_link: { next: ctx.other } } }) })' },
      { name: "Produced link target rejects a subtype object.", source: 'export const wrongSub = Norn.action(rec, { id: "wrong_sub", produces: { sub: SubCase, revision_link: Link }, decide: ctx => ({ write: { revision_link: { next: ctx.sub } } }) })' },
      { name: "Produced link target rejects a wrong object for an unregistered qualified name.", source: 'export const wrongUnreg = Norn.action(rec, { id: "wrong_unreg", produces: { revised_case: Case, revision_link: Link }, decide: ctx => ({ write: { revision_link: { external: ctx.revised_case } } }) })' },
      { name: "Produced link target rejects a wrong object for an empty target object.", source: 'export const wrongEmpty = Norn.action(rec, { id: "wrong_empty", produces: { revised_case: Case, revision_link: Link }, decide: ctx => ({ write: { revision_link: { empty: ctx.revised_case } } }) })' },
      { name: "Produced link target rejects a misregistered ObjectBindings alias.", source: 'export const badAlias = Norn.action(rec, { id: "bad_alias", produces: { bad: "rec.Misnamed", revision_link: Link }, decide: ctx => ({ write: { revision_link: { next: ctx.bad } } }) })' },
      { name: "Produced link target rejects writing a misregistered link target.", source: 'export const badTarget = Norn.action(rec, { id: "bad_target", produces: { revised_case: Case, revision_link: Link }, decide: ctx => ({ write: { revision_link: { misnamed: ctx.revised_case } } }) })' },
      { name: "Produced link target rejects required many links.", source: 'export const requiredManyLink = Norn.action(rec, { id: "required_many_link", produces: { revised_case: Case, revision_link: Link }, decide: ctx => ({ write: { revision_link: { requiredMany: ctx.revised_case } } }) })' },
      { name: "Produced link target rejects unrelated optional targets.", source: 'export const wrongOptional = Norn.action(rec, { id: "wrong_optional", produces: { revised_case: Case, revision_link: Link }, decide: ctx => ({ write: { revision_link: { opt: ctx.revision_link } } }) })' },
      { name: "Produced link target rejects many links.", source: 'export const manyLink = Norn.action(rec, { id: "many_link", produces: { revised_case: Case, revision_link: Link }, decide: ctx => ({ write: { revision_link: { many: ctx.revised_case } } }) })' },
      { name: "Produced binding cannot be assigned to a scalar string property.", source: 'export const toProp = Norn.action(rec, { id: "to_prop", produces: { revised_case: Case, revision_link: Link }, decide: ctx => ({ write: { revision_link: { id: ctx.revised_case } } }) })' },
      { name: "Produced binding cannot be used as an expression operand.", source: 'export const inExpr = Norn.action(rec, { id: "in_expr", pins: { prior_case: Case }, produces: { revised_case: Case }, refusal: [badRefusal], decide: ctx => ({ refuse: [Norn.refuseIf(E.eq(ctx.revised_case, ctx.prior_case.id), badRefusal)] }) })' },
      { name: "Produced binding cannot be passed directly as a write payload.", source: 'export const asWrite = Norn.action(rec, { id: "as_write", produces: { revised_case: Case }, decide: ctx => ({ write: { revised_case: ctx.revised_case } }) })' },
      { name: "Undeclared direct input remains rejected on link writes.", source: 'export const directLink = Norn.action(rec, { id: "direct_link", produces: { revision_link: Link }, decide: ctx => ({ write: { revision_link: { next: ctx.input.raw_target } } }) })' },
      { name: "Consumed binding of an incompatible object type remains rejected on link writes.", source: 'export const wrongConsumed = Norn.action(rec, { id: "wrong_consumed", consumes: { token: Token }, produces: { revision_link: Link }, decide: ctx => ({ write: { revision_link: { next: ctx.token } } }) })' },
    ],
  },
  {
    prelude: [
      `import { actionCaller, type Refusal } from ${at("src/client/index.ts")}`,
      'type Refused = { readonly code: "treasury.variance_out_of_band"; readonly payload: { readonly band: "exact" | "major" } } | { readonly code: "treasury.shift_closed" }',
      'const reconcile = actionCaller<{ readonly ids: Readonly<Record<string, never>>; readonly input: Readonly<Record<string, never>> }, unknown, "treasury.reconcile_count", Refused>("treasury.reconcile_count", {}, {}, { "treasury.variance_out_of_band": { band: { kind: "enum", values: ["exact", "major"] } }, "treasury.shift_closed": {} })',
      'declare const raw: Refusal',
      'export const strict = reconcile.refused(raw)',
      'export const projected = reconcile.projectRefusal(raw)',
      'export const strictBand: "exact" | "major" | null = strict && strict.code === "treasury.variance_out_of_band" ? strict.payload.band : null',
      'export const projectedBand: "exact" | "major" | null = projected && projected.code === "treasury.variance_out_of_band" && projected.payload !== null ? projected.payload.band : null',
    ].join("\n"),
    cases: [
      control,
      { name: "Projected refusal payload requires a null check before reading fields.", source: 'export const uncheckedBand: "exact" | "major" | null = projected && projected.code === "treasury.variance_out_of_band" ? projected.payload.band : null' },
      { name: "Projected refusal codes narrow to declared codes.", source: 'export const unknownCode = projected !== null && projected.code === "treasury.unknown"' },
      { name: "No-payload projected refusals keep payload typed as null.", source: 'export const closedPayload: { readonly band: "exact" | "major" } | null = projected && projected.code === "treasury.shift_closed" ? (projected.payload as { readonly band: "exact" | "major" }) : null' },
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
