import { E, Norn, P, T, type ActionCtx, type Decimal, type Expr, type LifecycleEndings, type LifecycleOutcome, type ObjectDef, type ObjectView, type WriteShape } from "../src/v2/index.ts"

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
const mismatch = Norn.refusal(pay, { code: "mismatch", status: "precondition" })
const fill = Norn.action(pay, {
  id: "fill", pins: { invoice: "pay.Invoice" }, ownedRows: { invoice: { lines: "entries" } }, refusal: [mismatch],
  decide: ctx => ({
    refuse: [Norn.refuseIf(ctx.invoice.currency !== "EGP" || ctx.invoice.total < E.dec("0.01"), mismatch)],
    write: { invoice: { total: E.fold(ctx.input.entries, E.dec("0.00"), (sum, line) => sum + (line.posted ? line.amount : E.dec("0.00"))) } },
  }),
})
type Entry = Parameters<typeof fill.decide>[0]["input"]["entries"] extends Expr<readonly (infer Row)[]> ? Row : never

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

const Visit = Norn.object(pay, {
  name: "Visit",
  consumption: "affine",
  properties: { company: T.text({ maxBytes: 32 }), branch: T.text({ maxBytes: 32 }), counted_by: T.text({ maxBytes: 64 }) },
  lifecycle: { states: ["open", "counting", "closed"], initial: "open" },
})
const Drawer = Norn.object(pay, {
  name: "Drawer",
  properties: { code: T.text({ maxBytes: 32 }), company: T.text({ maxBytes: 32 }), expected: T.decimal({ scale: 2, lo: "0.00", hi: "100.00" }) },
})
const CountObservation = Norn.object(pay, {
  name: "CountObservation",
  properties: { amount: T.decimal({ scale: 2, lo: "0.00", hi: "100.00" }), note: T.text({ maxBytes: 32 }) },
})
const Authorization = Norn.object(pay, {
  name: "Authorization",
  properties: {
    principal: T.text({ maxBytes: 64 }),
    issuer: T.text({ maxBytes: 64 }),
    company: T.text({ maxBytes: 32 }),
    branch: T.text({ maxBytes: 32 }),
    optional: T.option(T.text({ maxBytes: 32 })),
    grant_scope: T.enum(["company", "branch"]),
    role: T.enum(["counter", "auditor", "supervisor"]),
    valid_from: T.option(T.date()),
    valid_to: T.option(T.date()),
    plain_date: T.date(),
    qty: T.int({ lo: 0, hi: 10 }),
  },
  lifecycle: { states: ["active", "suspended", "revoked"], initial: "active" },
  countEligibility: {
    subjectType: "pay.Visit",
    beginAction: "pay.begin_eligible_count",
    recordAction: "pay.record_eligible_count",
    actorField: "counted_by",
    subjectCompanyField: "company",
    subjectBranchField: "branch",
    principalField: "principal",
    issuerField: "issuer",
    activeField: "status",
    companyField: "company",
    branchField: "branch",
    grantScopeField: "grant_scope",
    roleField: "role",
    validFromField: "valid_from",
    validToField: "valid_to",
    branchRoles: ["counter"],
  },
})
const AuthorizationEmptyRoles = Norn.object(pay, {
  name: "AuthorizationEmptyRoles",
  properties: {
    principal: T.text({ maxBytes: 64 }),
    issuer: T.text({ maxBytes: 64 }),
    active_state: T.enum(["active", "revoked"]),
    company: T.text({ maxBytes: 32 }),
    branch: T.text({ maxBytes: 32 }),
    grant_scope: T.enum(["company", "branch"]),
    role: T.enum(["counter", "auditor"]),
    valid_from: T.option(T.date()),
    valid_to: T.option(T.date()),
  },
  countEligibility: {
    subjectType: "pay.Visit",
    beginAction: "pay.begin_eligible_count",
    recordAction: "pay.record_eligible_count",
    actorField: "counted_by",
    subjectCompanyField: "company",
    subjectBranchField: "branch",
    principalField: "principal",
    issuerField: "issuer",
    activeField: "active_state",
    companyField: "company",
    branchField: "branch",
    grantScopeField: "grant_scope",
    roleField: "role",
    validFromField: "valid_from",
    validToField: "valid_to",
    branchRoles: [],
  },
})
const beginEligibleCount = Norn.action(pay, {
  id: "begin_eligible_count",
  pins: { visit: Visit },
  decisionBasis: { kind: "beginCount", subject: "visit", authority: "mandate", eligibility: Authorization },
  decide: ctx => ({ write: { visit: { status: "counting", counted_by: ctx.actor.id } } }),
})
const beginEligibleCountByName = Norn.action(pay, {
  id: "begin_eligible_count_by_name",
  pins: { visit: Visit },
  decisionBasis: { kind: "beginCount", subject: "visit", authority: "mandate", eligibility: "pay.Authorization" },
  decide: ctx => ({ write: { visit: { status: "counting", counted_by: ctx.actor.id } } }),
})
const recordEligibleCount = Norn.action(pay, {
  id: "record_eligible_count",
  consumes: { visit: Visit },
  pins: { drawer: Drawer },
  produces: { reading: CountObservation },
  decisionBasis: {
    kind: "recordCount",
    subject: "visit",
    authority: "mandate",
    eligibility: Authorization,
    source: { binding: "drawer", key: { code: "branch" }, measurementField: "amount" },
  },
  decide: ctx => ({ write: { visit: { status: "closed" }, reading: { amount: E.dec("1.00"), note: ctx.drawer.code } } }),
})
const recordEligibleCountByName = Norn.action(pay, {
  id: "record_eligible_count_by_name",
  consumes: { visit: Visit },
  pins: { drawer: Drawer },
  produces: { reading: CountObservation },
  decisionBasis: {
    kind: "recordCount",
    subject: "visit",
    authority: "mandate",
    eligibility: "pay.Authorization",
    source: { binding: "drawer", key: { code: "branch", company: "company" }, measurementField: "amount" },
  },
  decide: () => ({}),
})
type AuthEligibility = NonNullable<(typeof Authorization)["countEligibility"]>
type AuthRoleEligibility = Extract<AuthEligibility, { readonly roleField: "role" }>
type EmptyRoleEligibility = NonNullable<(typeof AuthorizationEmptyRoles)["countEligibility"]>
type BeginEligibleBasis = Extract<NonNullable<(typeof beginEligibleCount)["decisionBasis"]>, { kind: "beginCount" }>
type RecordEligibleBasis = Extract<NonNullable<(typeof recordEligibleCount)["decisionBasis"]>, { kind: "recordCount" }>
type BeginEligibleCtx = Parameters<typeof beginEligibleCount.decide>[0]
type RecordEligibleCtx = Parameters<typeof recordEligibleCount.decide>[0]
type EligibleBasisParam<Pi extends Readonly<Record<string, ObjectDef>>, Basis extends NonNullable<(typeof beginEligibleCount)["decisionBasis"]>> = NonNullable<
  Parameters<
    typeof Norn.action<
      "pay",
      "check",
      Readonly<Record<never, ObjectDef>>,
      Pi,
      Readonly<Record<never, ObjectDef>>,
      Readonly<Record<never, never>>,
      Readonly<Record<never, never>>,
      Record<never, never>,
      Basis
    >
  >[1]["decisionBasis"]
>
type PinAuthorityBasis = { readonly kind: "beginCount"; readonly subject: "visit"; readonly authority: "mandate"; readonly eligibility: typeof Authorization }
type SubjectAuthorityBasis = { readonly kind: "beginCount"; readonly subject: "visit"; readonly authority: "visit"; readonly eligibility: typeof Authorization }
type EmptyAuthorityBasis = { readonly kind: "beginCount"; readonly subject: "visit"; readonly authority: ""; readonly eligibility: typeof Authorization }

type MatchFields = typeof matched extends Expr<infer R> ? keyof NonNullable<R> : never
type Projected = { page: number; line: number; cost: Decimal }
export type AuthoringContract = [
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
  Require<typeof Authorization extends ObjectDef ? true : false>,
  Require<typeof AuthorizationEmptyRoles extends ObjectDef ? true : false>,
  Require<undefined extends (typeof Authorization)["countEligibility"] ? true : false>,
  Require<undefined extends ObjectDef["countEligibility"] ? true : false>,
  Require<"pay.Visit" extends AuthEligibility["subjectType"] ? true : false>,
  Require<"Visit" extends AuthEligibility["subjectType"] ? false : true>,
  Require<"pay.visit" extends AuthEligibility["subjectType"] ? false : true>,
  Require<"pay.begin_eligible_count" extends AuthEligibility["beginAction"] ? true : false>,
  Require<"begin_eligible_count" extends AuthEligibility["beginAction"] ? false : true>,
  Require<"pay.record_eligible_count" extends AuthEligibility["recordAction"] ? true : false>,
  Require<"record_eligible_count" extends AuthEligibility["recordAction"] ? false : true>,
  Require<string extends AuthEligibility["actorField"] ? true : false>,
  Require<string extends AuthEligibility["subjectCompanyField"] ? true : false>,
  Require<string extends AuthEligibility["subjectBranchField"] ? true : false>,
  Require<"principal" extends AuthEligibility["principalField"] ? true : false>,
  Require<"optional" extends AuthEligibility["principalField"] ? false : true>,
  Require<"missing" extends AuthEligibility["principalField"] ? false : true>,
  Require<"issuer" extends AuthEligibility["issuerField"] ? true : false>,
  Require<"valid_from" extends AuthEligibility["issuerField"] ? false : true>,
  Require<"status" extends AuthEligibility["activeField"] ? true : false>,
  Require<"principal" extends AuthEligibility["activeField"] ? false : true>,
  Require<"role" extends AuthEligibility["activeField"] ? false : true>,
  Require<"active_state" extends EmptyRoleEligibility["activeField"] ? true : false>,
  Require<"status" extends EmptyRoleEligibility["activeField"] ? false : true>,
  Require<"company" extends AuthEligibility["companyField"] ? true : false>,
  Require<"optional" extends AuthEligibility["companyField"] ? false : true>,
  Require<"branch" extends AuthEligibility["branchField"] ? true : false>,
  Require<"branch" extends EmptyRoleEligibility["branchField"] ? true : false>,
  Require<"valid_from" extends AuthEligibility["branchField"] ? false : true>,
  Require<"grant_scope" extends AuthEligibility["grantScopeField"] ? true : false>,
  Require<"qty" extends AuthEligibility["grantScopeField"] ? false : true>,
  Require<"principal" extends AuthEligibility["grantScopeField"] ? false : true>,
  Require<"role" extends AuthEligibility["grantScopeField"] ? false : true>,
  Require<"optional" extends AuthEligibility["branchField"] ? false : true>,
  Require<"role" extends AuthEligibility["roleField"] ? true : false>,
  Require<"principal" extends AuthEligibility["roleField"] ? false : true>,
  Require<readonly ["counter"] extends AuthRoleEligibility["branchRoles"] ? true : false>,
  Require<readonly [] extends AuthRoleEligibility["branchRoles"] ? true : false>,
  Require<readonly ["unknown"] extends AuthRoleEligibility["branchRoles"] ? false : true>,
  Require<readonly ["company"] extends AuthRoleEligibility["branchRoles"] ? false : true>,
  Require<"valid_from" extends AuthEligibility["validFromField"] ? true : false>,
  Require<"valid_to" extends AuthEligibility["validToField"] ? true : false>,
  Require<"plain_date" extends AuthEligibility["validFromField"] ? false : true>,
  Require<"principal" extends AuthEligibility["validToField"] ? false : true>,
  Require<"branch" extends AuthEligibility["validToField"] ? false : true>,
  Require<typeof beginEligibleCount extends { readonly actionId: "pay.begin_eligible_count" } ? true : false>,
  Require<typeof beginEligibleCountByName extends { readonly actionId: "pay.begin_eligible_count_by_name" } ? true : false>,
  Require<typeof recordEligibleCount extends { readonly actionId: "pay.record_eligible_count" } ? true : false>,
  Require<typeof recordEligibleCountByName extends { readonly actionId: "pay.record_eligible_count_by_name" } ? true : false>,
  Require<{ readonly kind: "beginCount"; readonly subject: "visit"; readonly authority: "mandate"; readonly eligibility: typeof Authorization } extends BeginEligibleBasis ? true : false>,
  Require<{ readonly kind: "beginCount"; readonly subject: "visit"; readonly authority: "mandate"; readonly eligibility: "pay.Authorization" } extends BeginEligibleBasis ? true : false>,
  Require<{ readonly kind: "beginCount"; readonly subject: "visit"; readonly authority: "mandate"; readonly eligibility: "Authorization" } extends BeginEligibleBasis ? false : true>,
  Require<{ readonly kind: "beginCount"; readonly subject: "visit"; readonly authority: "mandate" } extends BeginEligibleBasis ? false : true>,
  Require<BeginEligibleBasis extends { source: unknown } ? false : true>,
  Require<{ readonly kind: "beginCount"; readonly subject: "visit"; readonly authority: "mandate"; readonly eligibility: typeof Authorization; readonly actorField: "counted_by" } extends NonNullable<(typeof beginEligibleCount)["decisionBasis"]> ? false : true>,
  Require<{ readonly kind: "beginCount"; readonly subject: "census"; readonly actorField: "person"; readonly authority: "authority"; readonly principalField: "principal"; readonly issuerField: "issuer"; readonly activeField: "status"; readonly scopeField: "tenant"; readonly authorityScopeField: "tenant"; readonly eligibility: typeof Authorization } extends NonNullable<(typeof beginCount)["decisionBasis"]> ? false : true>,
  Require<{ readonly kind: "recordCount"; readonly subject: "visit"; readonly authority: "mandate"; readonly eligibility: typeof Authorization; readonly source: { readonly binding: "drawer"; readonly key: { readonly code: "branch" }; readonly measurementField: "amount" } } extends RecordEligibleBasis ? true : false>,
  Require<{ readonly kind: "recordCount"; readonly subject: "visit"; readonly authority: "mandate"; readonly eligibility: typeof Authorization } extends RecordEligibleBasis ? false : true>,
  Require<{ readonly kind: "recordCount"; readonly subject: "visit"; readonly authority: "mandate"; readonly eligibility: typeof Authorization; readonly actorField: "counted_by"; readonly source: { readonly binding: "drawer"; readonly key: { readonly code: "branch" }; readonly measurementField: "amount" } } extends NonNullable<(typeof recordEligibleCount)["decisionBasis"]> ? false : true>,
  Require<{ readonly kind: "recordCount"; readonly subject: "count"; readonly actorField: "subject"; readonly authority: "authority"; readonly principalField: "principal"; readonly issuerField: "issuer"; readonly activeField: "status"; readonly scopeField: "tenant"; readonly authorityScopeField: "tenant"; readonly eligibility: typeof Authorization; readonly source: { readonly binding: "source"; readonly key: { readonly source: "subject" }; readonly measurementField: "total" } } extends NonNullable<(typeof recordCount)["decisionBasis"]> ? false : true>,
  Require<"drawer" extends RecordEligibleBasis["source"]["binding"] ? true : false>,
  Require<"amount" extends RecordEligibleBasis["source"]["measurementField"] ? true : false>,
  Require<"note" extends RecordEligibleBasis["source"]["measurementField"] ? false : true>,
  Require<{ readonly code: "branch" } extends RecordEligibleBasis["source"]["key"] ? true : false>,
  Require<{ readonly expected: "branch" } extends RecordEligibleBasis["source"]["key"] ? false : true>,
  Require<{ readonly code: "missing" } extends RecordEligibleBasis["source"]["key"] ? false : true>,
  Require<PinAuthorityBasis extends EligibleBasisParam<{ readonly visit: typeof Visit }, PinAuthorityBasis> ? true : false>,
  Require<PinAuthorityBasis extends EligibleBasisParam<{ readonly visit: typeof Visit; readonly mandate: typeof Authorization }, PinAuthorityBasis> ? false : true>,
  Require<SubjectAuthorityBasis extends EligibleBasisParam<{ readonly visit: typeof Visit }, SubjectAuthorityBasis> ? false : true>,
  Require<EmptyAuthorityBasis extends EligibleBasisParam<{ readonly visit: typeof Visit }, EmptyAuthorityBasis> ? false : true>,
  Require<"visit" extends keyof BeginEligibleCtx ? true : false>,
  Require<"mandate" extends keyof BeginEligibleCtx ? false : true>,
  Require<string extends keyof BeginEligibleCtx ? false : true>,
  Require<"visit" extends keyof RecordEligibleCtx ? true : false>,
  Require<"drawer" extends keyof RecordEligibleCtx ? true : false>,
  Require<"mandate" extends keyof RecordEligibleCtx ? false : true>,
  Require<string extends keyof RecordEligibleCtx ? false : true>,
]
