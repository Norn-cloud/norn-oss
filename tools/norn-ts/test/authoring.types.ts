import { E, Norn, P, T, type ActionCtx, type Currency, type Decimal, type Expr, type LifecycleEndings, type LifecycleOutcome, type ObjectDef, type ObjectView, type WriteShape } from "../src/v2/index.ts"

type Require<T extends true> = T
const pay = Norn.domain({ namespace: "pay", version: "1.0.0", scope: ["org"], access: "pay.ops" })
const Payout = Norn.object(pay, { name: "Payout", implements: ["finance.Payment"], properties: { ref: T.text({ maxBytes: 32 }) }, lifecycle: { states: ["pending", "settled", "rejected"], initial: "pending", endings: { settled: "completed", rejected: "cancelled" } } })
const WirePayout = Norn.object(pay, { name: "WirePayout", extends: Payout, properties: { iban: T.text({ maxBytes: 34 }) } })
type PayoutStates = NonNullable<(typeof WirePayout)["lifecycle"]>["states"][number]
const Line = Norn.object(pay, {
  name: "Line",
  properties: {
    key: T.text({ maxBytes: 32 }), sequence: T.int({ lo: 1, hi: 5 }), currency: T.enum(["EGP"]), posted: T.bool(),
    amount: T.decimal({ scale: 2, lo: "0.00", hi: "20.00", currencySource: { property: "currency" }, additivity: { kind: "additive" } }),
  },
  links: { document: T.link("pay.Invoice", "one") },
})
const Invoice = Norn.object(pay, {
  name: "Invoice", properties: { total: Line.properties.amount, currency: Line.properties.currency },
  ownedRows: { lines: { of: Line, rowId: "key", order: "sequence", max: 5 } },
})
declare module "../src/v2/index.ts" {
  interface ObjectBindings {
    readonly "pay.Invoice": typeof Invoice
  }
}
const Evidence = Norn.object(pay, {
  name: "Evidence", properties: { source: T.text({ maxBytes: 32 }) },
  links: { invoice: T.link(Invoice, "optional"), payments: T.link(Payout, "many") },
})
const attach = Norn.action(pay, {
  id: "attach", pins: { invoice: Invoice }, produces: { evidence: Evidence },
  decide: ctx => ({ write: { evidence: { source: "journal", invoice: ctx.invoice } } }),
})
const issue = Norn.action(pay, {
  id: "issue", produces: { invoice: Invoice, evidence: Evidence },
  decide: ctx => ({
    write: {
      invoice: { total: E.dec("1.00"), currency: "EGP" },
      evidence: { source: "journal", invoice: ctx.invoice },
    },
  }),
})
type Issued = Parameters<typeof issue.decide>[0]
const Original = Norn.object(pay, {
  name: "Original", properties: { source: T.text({ maxBytes: 32 }) },
  links: { reverses: T.link("pay.Original", "optional") },
})
const Copy = Norn.object(pay, {
  name: "Copy", properties: Original.properties, links: Original.links,
})
const reverse = Norn.action(pay, {
  id: "reverse", pins: { prior: Original, other: Copy }, produces: { correction: Original },
  decide: ctx => ({ write: { correction: { source: ctx.prior.source, reverses: ctx.prior } } }),
})
type Reversal = Parameters<typeof reverse.decide>[0]
const mismatch = Norn.refusal(pay, { code: "mismatch", status: "precondition" })
const fill = Norn.action(pay, {
  id: "fill", pins: { invoice: "pay.Invoice" }, ownedRows: { invoice: { lines: "entries" } }, refusal: [mismatch],
  decide: ctx => ({
    refuse: [Norn.refuseIf(ctx.invoice.currency !== "EGP" || ctx.invoice.total < E.dec("0.01"), mismatch)],
    write: { invoice: { total: E.fold(ctx.input.entries, E.dec("0.00"), (sum, line) => sum + (line.posted ? line.amount : E.dec("0.00"))) } },
  }),
})
type Entry = Parameters<typeof fill.decide>[0]["input"]["entries"] extends Expr<readonly (infer Row)[]> ? Row : never

const threshold = Norn.setting(pay, { key: "threshold", type: T.int({ lo: 0, hi: 100 }), value: 10, effectiveFrom: "2026-01-01" })
const effectiveThreshold = E.readSetting(threshold)
const baseCurrency = Norn.setting(pay, { key: "base_currency", type: T.currency<"USD">(), value: "USD", effectiveFrom: "2026-01-01" })
const effectiveCurrency = E.readSetting(baseCurrency)
const wall = E.resolveLocalTimestamp("2026-10-25T02:30:00", "Europe/Paris", "later")
const elapsed = E.secondsBetween(wall, E.resolveLocalTimestamp("2026-10-25T03:30:00", "Europe/Paris", "reject"))
const pairs = E.param<readonly { page: number; line: number; bucket: string; valid: boolean }[]>("pairs")
const pairKey = E.record(T.record({ page: T.int({ lo: 1, hi: 100 }) }), { page: 2 })
const matched = E.lookup(pairs, pairKey, ["line", "bucket"])
const position = E.at(E.param<readonly string[]>("digests"), 0)
const agreed = E.agreeBy(pairs, ["page", "line"], row => ({ when: row.valid, value: row.bucket }))
const unique = E.distinctCount(pairs, ["page", "line"])
const hasRecord = E.hasKey(pairs, pairKey)
const hasText = E.hasKey(E.param<readonly string[]>("tags"), "first")
const a = E.read<Decimal>("invoice", "total")
const b = E.dec("1.00")
const nearest = E.nearestQuotients(a, b)
const consistent = E.fold(nearest, false, (found, q) => found || q === a)
const over = Norn.declassify(a > b, "pay.amount", "comparison")
const band = Norn.declassify(a >= b ? "high" : "low", "pay.amount", "classification")
const amount = Norn.declassify(E.sub(a, b), "pay.amount", "variance")
const classified = Norn.match([a - b], [{ when: [P.any()], value: "seen" }])
const hits = Norn.match([a < b], [{ when: [true], value: "under" }], { hitPolicy: "collect" })

const Case = Norn.object(pay, {
  name: "Case",
  properties: { id: T.text({ maxBytes: 32 }), revision: T.int({ lo: 1, hi: 10 }) },
  lifecycle: { states: ["open", "closed"], initial: "open" },
})
const Revision = Norn.object(pay, {
  name: "Revision",
  properties: { id: T.text({ maxBytes: 32 }), alternate: T.link(Case, "optional") },
  links: {
    prior: T.link(Case, "one"),
    related: T.link(Case, "optional"),
    next: T.link(Case, "one"),
    namedInvoice: T.link("pay.Invoice", "one"),
    unregistered: T.link("pay.External", "one"),
  },
})
const Ticket = Norn.object(pay, {
  name: "Ticket",
  consumption: "affine",
  properties: { id: T.text({ maxBytes: 32 }) },
})
const TicketLink = Norn.object(pay, {
  name: "TicketLink",
  properties: { id: T.text({ maxBytes: 32 }) },
  links: { consumed: T.link(Ticket, "one"), produced: T.link(Ticket, "one") },
})
const revise = Norn.action(pay, {
  id: "revise",
  pins: { prior_case: Case },
  produces: {
    revised_case: Case,
    revision_link: Revision,
    new_invoice: Invoice,
    named_external: "pay.External",
  },
  input: { id: T.text({ maxBytes: 32 }), link_id: T.text({ maxBytes: 32 }) },
  decide: ctx => ({
    write: {
      revised_case: { id: ctx.input.id, revision: ctx.prior_case.revision + 1, status: "open" },
      revision_link: {
        id: ctx.input.link_id,
        prior: ctx.prior_case,
        next: ctx.revised_case,
        related: ctx.revised_case,
        alternate: ctx.revised_case,
        namedInvoice: ctx.new_invoice,
        unregistered: ctx.named_external,
      },
      new_invoice: { total: E.dec("1.00"), currency: "EGP" },
    },
  }),
})
const replaceTicket = Norn.action(pay, {
  id: "replace_ticket",
  consumes: { old_ticket: Ticket },
  produces: { new_ticket: Ticket, link: TicketLink },
  decide: ({ input, old_ticket, new_ticket }) => ({
    write: {
      new_ticket: { id: input.next_id },
      link: { id: old_ticket.id, consumed: old_ticket, produced: new_ticket },
    },
  }),
})
const linkByName = Norn.action(pay, {
  id: "link_by_name",
  produces: { inv: "pay.Invoice", line: Line },
  decide: ({ input, inv }) => ({
    write: {
      inv: { total: E.dec("2.00"), currency: "EGP" },
      line: { key: input.key, sequence: 1, currency: "EGP", posted: true, amount: E.dec("2.00"), document: inv },
    },
  }),
})
type ReviseCtx = Parameters<typeof revise.decide>[0]
type LegacyCtx = ActionCtx<{ readonly id: typeof Case.properties.id }, { readonly old_ticket: typeof Ticket }, { readonly prior_case: typeof Case }>
type ProducedCase = ReviseCtx["revised_case"]
type NextLinkValue = NonNullable<WriteShape<typeof Revision>["next"]>

const Census = Norn.object(pay, {
  name: "Census",
  properties: { person: T.text({ maxBytes: 32 }), tenant: T.text({ maxBytes: 32 }) },
})
const CountAuthority = Norn.object(pay, {
  name: "CountAuthority",
  properties: { principal: T.text({ maxBytes: 32 }), issuer: T.text({ maxBytes: 32 }), tenant: T.text({ maxBytes: 32 }) },
  lifecycle: { states: ["active", "revoked"], initial: "active" },
})
const CountSubject = Norn.object(pay, {
  name: "CountSubject",
  properties: { subject: T.text({ maxBytes: 32 }), tenant: T.text({ maxBytes: 32 }) },
})
const CountSource = Norn.object(pay, {
  name: "CountSource",
  properties: { source: T.text({ maxBytes: 32 }), subjectRef: T.text({ maxBytes: 32 }) },
})
const CountResult = Norn.object(pay, { name: "CountResult", properties: { total: T.int({ lo: 0, hi: 100 }), note: T.text({ maxBytes: 16 }) } })
const beginCount = Norn.action(pay, {
  id: "beginCount",
  pins: { census: Census, authority: CountAuthority },
  decisionBasis: {
    kind: "beginCount", subject: "census", actorField: "person", authority: "authority",
    principalField: "principal", issuerField: "issuer", activeField: "status", scopeField: "tenant", authorityScopeField: "tenant",
  },
  decide: () => ({}),
})
const recordCount = Norn.action(pay, {
  id: "recordCount",
  consumes: { count: CountSubject },
  pins: { authority: CountAuthority, source: CountSource },
  produces: { result: CountResult },
  decisionBasis: {
    kind: "recordCount", subject: "count", actorField: "subject", authority: "authority",
    principalField: "principal", issuerField: "issuer", activeField: "status", scopeField: "tenant", authorityScopeField: "tenant",
    source: { binding: "source", key: { source: "subject" }, measurementField: "total" },
  },
  decide: () => ({}),
})
type BeginCountBasis = Extract<NonNullable<(typeof beginCount)["decisionBasis"]>, { kind: "beginCount" }>
type RecordCountBasis = Extract<NonNullable<(typeof recordCount)["decisionBasis"]>, { kind: "recordCount" }>
type RecordedSource = Extract<RecordCountBasis, { authority: "authority" }>["source"]

type MatchFields = typeof matched extends Expr<infer R> ? keyof NonNullable<R> : never
type Projected = { page: number; line: number; cost: Decimal }
export type AuthoringContract = [
  Require<"core.analytics.RestatementEvidence" extends ObjectDef["implements"][number] ? true : false>,
  Require<"company.ops.finance.CashEntry" extends ObjectDef["implements"][number] ? true : false>,
  Require<typeof attach extends { readonly actionId: "pay.attach" } ? true : false>,
  Require<"invoice" extends keyof WriteShape<typeof Evidence> ? true : false>,
  Require<Issued["invoice"] extends WriteShape<typeof Evidence>["invoice"] ? true : false>,
  Require<Issued["evidence"] extends WriteShape<typeof Evidence>["invoice"] ? false : true>,
  Require<"total" extends keyof Issued["invoice"] ? false : true>,
  Require<Reversal["prior"] extends WriteShape<typeof Original>["reverses"] ? true : false>,
  Require<Reversal["other"] extends WriteShape<typeof Original>["reverses"] ? false : true>,
  Require<Issued["invoice"] extends WriteShape<typeof Invoice>["currency"] ? false : true>,
  Require<"payments" extends keyof WriteShape<typeof Evidence> ? false : true>,
  Require<typeof effectiveThreshold extends number & Expr<number> ? true : false>,
  Require<typeof effectiveCurrency extends Expr<Currency<"USD">> ? true : false>,
  Require<"EUR" extends typeof baseCurrency.value ? false : true>,
  Require<number extends Parameters<typeof E.readSetting>[0] ? false : true>,
  Require<Expr<number> extends Parameters<typeof E.readSetting>[0] ? false : true>,
  Require<typeof elapsed extends Expr<Decimal> ? true : false>,
  Require<typeof nearest extends Expr<readonly Decimal[]> ? true : false>,
  Require<typeof consistent extends Expr<boolean> ? true : false>,
  Require<"guess" extends Parameters<typeof E.resolveLocalTimestamp>[2] ? false : true>,
  Require<ReturnType<typeof E.daysBetween> extends Expr<number> ? true : false>,
  Require<typeof matched extends Expr<{ line: number; bucket: string } | null> ? true : false>,
  Require<"page" extends MatchFields ? false : true>,
  Require<typeof position extends Expr<string | null> ? true : false>,
  Require<typeof position extends Expr<string> ? false : true>,
  Require<typeof agreed extends Expr<boolean> ? true : false>,
  Require<typeof unique extends Expr<number> ? true : false>,
  Require<typeof hasRecord extends Expr<boolean> ? true : false>,
  Require<typeof hasText extends Expr<boolean> ? true : false>,
  Require<["missing"] extends Parameters<typeof E.distinctCount<Projected>>[1] ? false : true>,
  Require<["cost"] extends Parameters<typeof E.distinctCount<Projected>>[1] ? false : true>,
  Require<[] extends Parameters<typeof E.distinctCount<Projected>>[1] ? false : true>,
  Require<Parameters<typeof E.hasKey<Projected, { line: string }>>[1] extends never ? true : false>,
  Require<Parameters<typeof E.hasKey<Projected, { line: number; extra: number }>>[1] extends never ? true : false>,
  Require<typeof over extends Expr<boolean> ? true : false>,
  Require<typeof band extends Expr<"high" | "low"> ? true : false>,
  Require<typeof amount extends Expr<Decimal> ? true : false>,
  Require<typeof classified extends Expr<"seen"> ? true : false>,
  Require<typeof hits extends Expr<readonly "under"[]> ? true : false>,
  Require<keyof Entry extends "amount" | "currency" | "posted" ? true : false>,
  Require<Entry extends { amount: Decimal; currency: "EGP"; posted: boolean } ? true : false>,
  Require<ReturnType<typeof E.dec> extends Expr<Decimal> & number ? true : false>,
  Require<ReturnType<typeof E.dec> extends Expr<number> ? false : true>,
  Require<typeof Payout extends ObjectDef ? true : false>,
  Require<PayoutStates extends "pending" | "settled" | "rejected" ? ("pending" | "settled" | "rejected" extends PayoutStates ? true : false) : false>,
  Require<keyof LifecycleEndings<"a" | "b"> extends "a" | "b" ? true : false>,
  Require<"done" extends LifecycleOutcome ? false : true>,
  Require<Extract<keyof ProducedCase, string> extends never ? true : false>,
  Require<ProducedCase extends NextLinkValue ? true : false>,
  Require<ProducedCase extends WriteShape<typeof Revision>["related"] ? true : false>,
  Require<ProducedCase extends WriteShape<typeof Revision>["alternate"] ? true : false>,
  Require<ProducedCase extends ObjectView<typeof Case> ? false : true>,
  Require<LegacyCtx["prior_case"] extends ObjectView<typeof Case> ? true : false>,
  Require<typeof replaceTicket extends { readonly actionId: "pay.replace_ticket" } ? true : false>,
  Require<typeof linkByName extends { readonly actionId: "pay.link_by_name" } ? true : false>,
  Require<"census" extends BeginCountBasis["subject"] ? true : false>,
  Require<"person" extends BeginCountBasis["actorField"] ? true : false>,
  Require<"missing" extends BeginCountBasis["actorField"] ? false : true>,
  Require<"issuer" extends BeginCountBasis["issuerField"] ? true : false>,
  Require<"missing" extends RecordCountBasis["issuerField"] ? false : true>,
  Require<"status" extends BeginCountBasis["activeField"] ? true : false>,
  Require<"principal" extends BeginCountBasis["activeField"] ? false : true>,
  Require<BeginCountBasis extends { source: unknown } ? false : true>,
  Require<"count" extends RecordCountBasis["subject"] ? true : false>,
  Require<"source" extends RecordedSource["binding"] ? true : false>,
  Require<"authority" extends RecordedSource["binding"] ? false : true>,
  Require<"total" extends RecordedSource["measurementField"] ? true : false>,
  Require<"note" extends RecordedSource["measurementField"] ? false : true>,
  Require<{ source: "subject" } extends RecordedSource["key"] ? true : false>,
  Require<{ missing: "subject" } extends RecordedSource["key"] ? false : true>,
  Require<{ source: "missing" } extends RecordedSource["key"] ? false : true>,
]
