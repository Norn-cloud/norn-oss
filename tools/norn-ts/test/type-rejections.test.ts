import { test } from "bun:test"
import assert from "node:assert/strict"
import { join } from "node:path"
import { Effect, checkContract, checkProperty } from "./property.ts"
import { Norn, T } from "../src/v2/index.ts"
import { control, typeErrors } from "./type-rejections.ts"

const tsconfig = join(import.meta.dir, "../tsconfig.json")
const at = (path: string) => JSON.stringify(join(import.meta.dir, "..", path))

const suites = [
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
      { name: "nonBlank only accepts true; omit it to allow blank text.", source: 'void T.text({maxBytes:48,nonBlank:false})' },
    ],
  },
  {
    prelude: `import { Agg, Norn, T } from ${at("src/v2/index.ts")}
const ops = Norn.domain({ namespace:"ops", version:"1.0.0", scope:["org","environment"], access:"ops.read" })
const Trip = Norn.object(ops,{name:"Trip",properties:{ref:T.text({maxBytes:16}),stops:T.int({lo:0,hi:90}),travel:T.decimal({scale:0,lo:"0",hi:"900",unit:{system:"ucum",code:"min"}})}})
const someStops = Norn.law(ops,{id:"some_stops",on:Trip,invariant:(row)=>row.stops>0})
const Late = Norn.refusal(ops,{code:"late",message:"Too late"})
const totals = Norn.view(ops,{id:"totals",from:Trip,select:{trips:Agg.count(),minutes:Agg.sum("travel"),longest:Agg.max("travel")}})
const grouped = Norn.view(ops,{id:"grouped",from:Trip,groupBy:["ref"],select:{ref:(row)=>row.ref,minutes:Agg.sum("travel")}})
const scale = {per:"60",direction:"min",weight:3,minWeight:0,maxWeight:9} as const
export const Balance = Norn.goal(ops,{id:"balance",constraints:[someStops],objectives:{travel:{...scale,view:totals,column:"minutes",unit:"min"},served:{...scale,view:totals,column:"trips",unit:"trip",direction:"max"}}})`,
    cases: [
      control,
      { name: "An objective names a selected column.", source: 'void Norn.goal(ops,{id:"fake",objectives:{travel:{...scale,view:totals,column:"missing",unit:"min"}}})' },
      { name: "An objective uses the unit its column declares.", source: 'void Norn.goal(ops,{id:"fake",objectives:{travel:{...scale,view:totals,column:"minutes",unit:"h"}}})' },
      { name: "An objective measures a count or a sum.", source: 'void Norn.goal(ops,{id:"fake",objectives:{travel:{...scale,view:totals,column:"longest",unit:"min"}}})' },
      { name: "An objective reads an ungrouped view.", source: 'void Norn.goal(ops,{id:"fake",objectives:{travel:{...scale,view:grouped,column:"minutes",unit:"min"}}})' },
      { name: "A constraint is a law.", source: 'void Norn.goal(ops,{id:"fake",constraints:[Late],objectives:{travel:{...scale,view:totals,column:"minutes",unit:"min"}}})' },
    ],
  },
  {
    prelude: `import { Norn, T } from ${at("src/v2/index.ts")}
const desk = Norn.domain({ namespace:"desk", version:"1.0.0", scope:["org","environment"], access:"desk.read" })
const properties = { person:T.text({maxBytes:48}), role:T.text({maxBytes:16}), rank:T.int({lo:1,hi:5}), since:T.date() }
const Plain = Norn.object(desk,{name:"Plain",properties})
const Staged = Norn.object(desk,{name:"Staged",properties,lifecycle:{states:["active","ended"],initial:"active"}})
const rest = {id:"members",subject:"person",active:["active"],timezone:"UTC",keepers:{property:"role",anyOf:["owner"]}} as const
export const Staff = Norn.membership(desk,{...rest,on:Staged,status:"status"})
export const Listed = Norn.membership(desk,{...rest,on:Plain,status:"role"})`,
    cases: [
      control,
      { name: "A type without a lifecycle has no status of its own.", source: 'void Norn.membership(desk,{...rest,on:Plain,status:"status"})' },
      { name: "A membership status is text.", source: 'void Norn.membership(desk,{...rest,on:Staged,status:"rank"})' },
      { name: "The lifecycle status names no person.", source: 'void Norn.membership(desk,{...rest,on:Staged,subject:"status",status:"status"})' },
      { name: "The lifecycle status is no first day.", source: 'void Norn.membership(desk,{...rest,on:Staged,status:"status",from:"status"})' },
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
      `import { Norn, T, type WriteShape } from ${at("src/v2/index.ts")}`,
      'const desk = Norn.domain({ namespace: "desk", version: "1.0.0", scope: ["org"], access: "desk.ops" })',
      'const Ticket = Norn.object(desk, { name: "Ticket", properties: { code: T.text({ maxBytes: 32 }), note: T.prose({ maxBytes: 4096 }), reply: T.option(T.prose({ maxBytes: 4096 })), secret: T.protected("desk.private", T.prose({ maxBytes: 4096 })), starts: T.date(), ends: T.date() }, titleProperty: "code", summaryColumns: ["note"], fields: { note: { label: "Note" } }, unique: [["code"]] })',
      'const Child = Norn.object(desk, { name: "Child", extends: Ticket, properties: { extra: T.prose({ maxBytes: 64 }) } })',
      'export const free = Norn.noOverlap(desk, { id: "free", on: Ticket, partitionBy: ["code"], start: "starts", end: "ends" })',
      'const Room = Norn.object(desk, { name: "Room", properties: { code: T.text({ maxBytes: 32 }) } })',
      'const Booking = Norn.object(desk, { name: "Booking", properties: { room: T.link(Room, "one"), note: T.prose({ maxBytes: 64 }), starts: T.date(), ends: T.date() } })',
      'export const perRoom = Norn.noOverlap(desk, { id: "per_room", on: Booking, partitionBy: ["room"], start: "starts", end: "ends" })',
      'export const write: WriteShape<typeof Ticket> = { note: "one", reply: null, secret: "two" }',
      'export const ops = Norn.access(desk, { id: "ops", grants: { lead: [Norn.edits(Ticket), Norn.edits(Child, "note")] }, abac: { rules: [{ roles: ["owner"], actions: [Norn.edits(Ticket, "secret"), "desk.close"], resource: { code: "open" } }] } })',
    ].join("\n"),
    cases: [
      control,
      { name: "Shared text needs a byte limit.", source: "void T.prose({})" },
      { name: "Shared text cannot be a key.", source: 'void Norn.object(desk, { name: "Bad", properties: { note: T.prose({ maxBytes: 64 }) }, unique: [["note"]] })' },
      { name: "Protected shared text cannot be a key.", source: 'void Norn.object(desk, { name: "Bad", properties: { note: T.protected("desk.private", T.prose({ maxBytes: 64 })) }, unique: [["note"]] })' },
      { name: "Inherited shared text cannot be a key.", source: 'void Norn.object(desk, { name: "Bad", extends: Ticket, properties: {}, unique: [["reply"]] })' },
      { name: "Shared text cannot be the display name.", source: 'void Norn.object(desk, { name: "Bad", properties: { note: T.prose({ maxBytes: 64 }) }, titleProperty: "note" })' },
      { name: "Shared text cannot partition a booking.", source: 'void Norn.noOverlap(desk, { id: "bad", on: Ticket, partitionBy: ["note"], start: "starts", end: "ends" })' },
      { name: "Optional shared text cannot partition a booking.", source: 'void Norn.noOverlap(desk, { id: "bad", on: Ticket, partitionBy: ["reply"], start: "starts", end: "ends" })' },
      { name: "Protected shared text cannot partition a booking.", source: 'void Norn.noOverlap(desk, { id: "bad", on: Ticket, partitionBy: ["secret"], start: "starts", end: "ends" })' },
      { name: "Shared text beside a link cannot partition a booking.", source: 'void Norn.noOverlap(desk, { id: "bad", on: Booking, partitionBy: ["room", "note"], start: "starts", end: "ends" })' },
      { name: "Shared text cannot bound a booking.", source: 'void Norn.noOverlap(desk, { id: "bad", on: Ticket, start: "note", end: "ends" })' },
      { name: "Edit grants name shared text only.", source: 'void Norn.edits(Ticket, "code")' },
      { name: "A link has no edit grant.", source: 'void Norn.edits(Booking, "room")' },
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
  {
    prelude: [
      `import { E, Norn, T, type Decimal, type ObjectView, type Operand } from ${at("src/v2/index.ts")}`,
      'const books = Norn.domain({ namespace: "books", version: "1.0.0", scope: ["org", "environment"], access: "books.ops" })',
      'const amount = T.option(T.decimal({ scale: 2, lo: "0.00", hi: "100.00" }))',
      'const Payment = Norn.object(books, { name: "Payment", properties: { bank: amount, erp: amount, label: T.option(T.text({ maxBytes: 32 })), paid: T.decimal({ scale: 2, lo: "0.00", hi: "100.00" }) } })',
      'declare const row: ObjectView<typeof Payment>',
      'const open = Norn.resolve({ bank: row.bank, erp: row.erp })',
      'const settled = open.when(["bank", "erp"], v => E.abs(v.bank - v.erp) > E.dec("1.00"), Norn.review("differs")).when("erp", () => row.paid > E.dec("0.00"), "erp").prefer("bank").fallback("erp").onMissing("review").onConflict("preferHighest", "the bank is final")',
      'export const value: Operand<Decimal | null> = settled.value',
      'export const source: Operand<"bank" | "erp" | null> = settled.source',
    ].join("\n"),
    cases: [
      control,
      { name: "A resolution has no value before its conflict policy.", source: 'void open.prefer("bank").fallback("erp").value' },
      { name: "A resolution cannot skip its fallback order.", source: 'void open.onConflict("review")' },
      { name: "Every declared source is ranked.", source: 'void open.prefer("bank").onConflict("review")' },
      { name: "A source is ranked once.", source: 'void open.prefer("bank").fallback("bank")' },
      { name: "A ranked source is declared.", source: 'void open.prefer("crm")' },
      { name: "A present source is declared.", source: 'void open.when("crm", () => true, "bank")' },
      { name: "A case names at least one present source.", source: 'void open.when([], () => true, Norn.review("differs"))' },
      { name: "A predicate reads only the sources it requires.", source: 'void open.when("bank", v => v.erp > E.dec("1.00"), "bank")' },
      { name: "A winner must be present.", source: 'void open.when("bank", () => true, "erp")' },
      { name: "A case states its winner or a review.", source: 'void open.when("bank", () => true)' },
      { name: "Preferring the highest source needs a reason.", source: 'void open.prefer("bank").fallback("erp").onConflict("preferHighest")' },
      { name: "A conflict reason is not empty.", source: 'void open.prefer("bank").fallback("erp").onConflict("preferHighest", "")' },
      { name: "A review reason is not empty.", source: 'void Norn.review("")' },
      { name: "A review reason is not a built-in one.", source: 'void Norn.review("currency_mismatch")' },
      { name: "A chain is not a promise.", source: 'void open.prefer("bank").then' },
      { name: "Candidates share one type.", source: 'void Norn.resolve({ bank: row.bank, label: row.label })' },
      { name: "A resolved value may be absent.", source: 'export const paid: Operand<Decimal> = settled.value' },
    ],
  },
  {
    prelude: [
      `import { Norn, T } from ${at("src/v2/index.ts")}`,
      'const vault = Norn.domain({ namespace: "vault", version: "1.0.0", scope: ["org", "environment"], access: "vault.ops" })',
      'const Holder = Norn.object(vault, { name: "Holder", properties: { code: T.text({ maxBytes: 16 }) } })',
      'const Bucket = Norn.object(vault, { name: "Bucket", createOnly: ["code", "secret"], summaryColumns: ["code", "count", "total", "hidden_count"], lifecycle: { states: ["open", "closed"], initial: "open" }, properties: { code: T.text({ maxBytes: 16 }), secret: T.protected("vault.pii", T.text({ maxBytes: 16 })), ref: T.link(Holder, "one"), count: T.derivedCount({ from: "vault.Posting", via: "bucket" }), hidden_count: T.protected("vault.pii", T.derivedCount({ from: "vault.Posting", via: "bucket" })), total: T.derivedSum({ from: "vault.Posting", via: "bucket", field: "qty", type: T.int({ lo: 0, hi: 1000 }) }) } })',
      'export const SubBucket = Norn.object(vault, { name: "SubBucket", extends: Bucket, createOnly: ["tag"], properties: { tag: T.text({ maxBytes: 16 }) } })',
      'const ImmutableBase = Norn.object(vault, { name: "ImmutableBase", immutable: true, properties: { code: T.text({ maxBytes: 16 }) } })',
      'const ImmutableChild = Norn.object(vault, { name: "ImmutableChild", extends: ImmutableBase, properties: { tag: T.text({ maxBytes: 16 }) } })',
      'export const ImmutableExplicit = Norn.object(vault, { name: "ImmutableExplicit", extends: ImmutableBase, immutable: true, properties: {} })',
      'export const MutableExplicitFalse = Norn.object(vault, { name: "MutableExplicitFalse", extends: Holder, immutable: false, properties: {} })',
      'export const MutableTightened = Norn.object(vault, { name: "MutableTightened", extends: Holder, immutable: true, properties: {} })',
    ].join("\n"),
    cases: [
      control,
      { name: "createOnly rejects derivedCount properties.", source: 'void Norn.object(vault, { name: "Bad1", createOnly: ["count"], properties: { count: T.derivedCount({ from: "vault.Posting", via: "bucket" }) } })' },
      { name: "createOnly rejects derivedSum properties.", source: 'void Norn.object(vault, { name: "Bad2", createOnly: ["total"], properties: { total: T.derivedSum({ from: "vault.Posting", via: "bucket", field: "qty", type: T.int({ lo: 0, hi: 1000 }) }) } })' },
      { name: "createOnly rejects marked derived properties.", source: 'void Norn.object(vault, { name: "Bad3", createOnly: ["hidden_count"], properties: { hidden_count: T.protected("vault.pii", T.derivedCount({ from: "vault.Posting", via: "bucket" })) } })' },
      { name: "createOnly rejects link properties.", source: 'void Norn.object(vault, { name: "Bad4", createOnly: ["ref"], properties: { ref: T.link(Holder, "one") } })' },
      { name: "createOnly rejects lifecycle status.", source: 'void Norn.object(vault, { name: "Bad5", createOnly: ["status"], lifecycle: { states: ["open", "closed"], initial: "open" }, properties: { code: T.text({ maxBytes: 16 }) } })' },
      { name: "createOnly rejects an empty array.", source: 'void Norn.object(vault, { name: "Bad6", createOnly: [], properties: { code: T.text({ maxBytes: 16 }) } })' },
      { name: "Subtypes of an immutable object cannot set immutable to false.", source: 'void Norn.object(vault, { name: "Bad7", extends: ImmutableBase, immutable: false, properties: {} })' },
      { name: "Transitive subtypes of an immutable object cannot set immutable to false.", source: 'void Norn.object(vault, { name: "Bad8", extends: ImmutableChild, immutable: false, properties: {} })' },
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

test("Norn.object inherits immutable monotonically and omits empty createOnly across extends", () => {
  const domain = Norn.domain({ namespace: "inh", version: "1.0.0", scope: ["org", "environment"], access: "inh.ops" })
  const immChoices: ReadonlyArray<boolean | undefined> = [undefined, false, true]
  type Field = "a" | "b" | "c"
  const coChoices: ReadonlyArray<readonly [Field, ...Field[]] | readonly [] | undefined> = [undefined, [], ["a"], ["a", "b"], ["b", "c"], ["a", "a"]]
  const cases: Array<{
    readonly baseImm: boolean | undefined
    readonly ownImm: boolean | undefined
    readonly baseCo: readonly [Field, ...Field[]] | readonly [] | undefined
    readonly ownCo: readonly [Field, ...Field[]] | readonly [] | undefined
  }> = []
  for (const baseImm of immChoices) {
    for (const ownImm of immChoices) {
      for (const baseCo of coChoices) {
        for (const ownCo of coChoices) {
          cases.push({ baseImm, ownImm, baseCo, ownCo })
        }
      }
    }
  }
  return Effect.runPromise(checkProperty(
    "runtime ObjectDef preserves monotonic immutable inheritance and omits empty createOnly",
    cases,
    ({ baseImm, ownImm, baseCo, ownCo }) => Effect.sync(() => {
      const isNonEmpty = (value: readonly [Field, ...Field[]] | readonly [] | undefined): value is readonly [Field, ...Field[]] =>
        value !== undefined && value.length > 0
      const baseCreated = Norn.object(domain, {
        name: "Parent",
        ...(baseImm === undefined ? {} : { immutable: baseImm }),
        ...(isNonEmpty(baseCo) ? { createOnly: baseCo } : {}),
        properties: {
          a: T.text({ maxBytes: 16 }),
          b: T.text({ maxBytes: 16 }),
          c: T.text({ maxBytes: 16 }),
        },
      })
      const parent = baseCo !== undefined && baseCo.length === 0
        ? { ...baseCreated, createOnly: [] as ReadonlyArray<string> }
        : baseCreated
      const child = ownCo !== undefined && ownCo.length === 0
        ? Norn.object(domain, Object.assign({
            name: "Child",
            extends: parent,
            ...(ownImm === undefined ? {} : { immutable: ownImm }),
            properties: {},
          }, { createOnly: [] as unknown as readonly [Field, ...Field[]] }))
        : Norn.object(domain, {
            name: "Child",
            extends: parent,
            ...(ownImm === undefined ? {} : { immutable: ownImm }),
            ...(isNonEmpty(ownCo) ? { createOnly: ownCo } : {}),
            properties: {},
          })
      const expectedImm = baseImm === true ? true : (ownImm ?? baseImm)
      assert.equal(Object.hasOwn(child, "immutable"), expectedImm !== undefined)
      assert.equal(child.immutable, expectedImm)
      const mergedCo = [...new Set([...(baseCo ?? []), ...(ownCo ?? [])])]
      const expectedCo = mergedCo.length === 0 ? undefined : mergedCo
      assert.equal(Object.hasOwn(child, "createOnly"), expectedCo !== undefined)
      assert.deepEqual(child.createOnly, expectedCo)
    }),
  ))
})
