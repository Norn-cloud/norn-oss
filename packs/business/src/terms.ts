import { E, Norn, T } from "@norn/authoring/v2"
import { Actor, business, Code, Inactive, Key, MissingValue, Moment, Name, Quantity, Unit } from "./base.ts"
import { Invoice } from "./invoices.ts"
import { Order } from "./orders.ts"
import { Party } from "./parties.ts"
import { Item } from "./stock.ts"

const Bps = T.int({ lo: 0, hi: 10000 })
const Limit = T.decimal({
  scale: 2, lo: "0.00", hi: "10000000000.00",
  currencySource: { property: "currency_code" }, additivity: { kind: "non_additive" },
})

const BillEvery = T.enum(["never", "week", "month", "quarter", "year"])

export const Agreement = Norn.object(business, {
  name: "Agreement",
  implements: ["core.Commitment"],
  distinctFrom: [{ target: "business.Order", reason: "Lasting terms between two parties, not goods to deliver once." }],
  properties: {
    code: Code,
    title: Name,
    kind: T.enum(["supply", "sale", "lease", "commission", "service", "credit", "subscription"]),
    starts_on: T.date(),
    ends_on: T.date(),
    due_at: Moment,
    quantity: Quantity,
    unit: T.option(Unit),
    currency: T.named("core.code", T.currency()),
    currency_code: T.currency(),
    payment_days: T.int({ lo: 0, hi: 730 }),
    credit_limit: Limit,
    discount_bps: Bps,
    commission_bps: Bps,
    notice_days: T.int({ lo: 0, hi: 730 }),
    bill_every: BillEvery,
    bill_amount: Limit,
    first_bill_on: T.date(),
    next_bill_on: T.date(),
    bills: T.int({ lo: 0, hi: 10000 }),
    last_bill: Key,
    renews: Key,
    renewal_slot: Key,
    requested_by: Actor,
    promised_by: T.option(Actor),
    closing_reason: T.text({ maxBytes: 240 }),
  },
  links: { provider: T.link(Party, "one"), receiver: T.link(Party, "one") },
  unique: [["code"], ["renews", "renewal_slot"]],
  invariants: { same_currency: row => row.currency === row.currency_code, starts_before_end: row => row.starts_on <= row.ends_on },
  lifecycle: {
    states: ["requested", "promised", "fulfilled", "cancelled", "breached"], initial: "requested",
    endings: { fulfilled: "completed", cancelled: "cancelled", breached: "breached_visible" },
  },
})

export const AgreementNotOpen = Norn.refusal(business, { code: "agreement_not_open", status: "conflict", message: "This agreement is not in a state that allows this." })
export const DatesReversed = Norn.refusal(business, { code: "dates_reversed", status: "invalid", message: "The end is before the start." })
export const NotRenewable = Norn.refusal(business, { code: "not_renewable", status: "precondition", message: "A renewal keeps the parties and starts after the old agreement ends." })

const agreementTerms = {
  code: Key, title: Name, kind: Agreement.properties.kind, starts_on: T.date(), ends_on: T.date(), due_at: T.instant(), currency: T.currency(),
  payment_days: Agreement.properties.payment_days, credit_limit: T.decimal({ scale: 2, lo: "0.00", hi: "10000000000.00" }), discount_bps: Bps, commission_bps: Bps, notice_days: Agreement.properties.notice_days,
  bill_every: BillEvery, bill_amount: T.decimal({ scale: 2, lo: "0.00", hi: "10000000000.00" }), first_bill_on: T.date(),
}

export const draftAgreement = Norn.action(business, {
  id: "draft_agreement",
  pins: { provider: Party, receiver: Party },
  produces: { agreement: Agreement },
  input: agreementTerms,
  refusal: [MissingValue, Inactive, DatesReversed],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0 || E.len(E.trim(ctx.input.title)) === 0, MissingValue),
      Norn.refuseIf(!ctx.provider.active || !ctx.receiver.active || ctx.provider.code === ctx.receiver.code, Inactive),
      Norn.refuseIf(ctx.input.ends_on < ctx.input.starts_on, DatesReversed),
    ],
    write: { agreement: {
      provider: ctx.provider, receiver: ctx.receiver, code: ctx.input.code, title: ctx.input.title, kind: ctx.input.kind, starts_on: ctx.input.starts_on, ends_on: ctx.input.ends_on,
      due_at: ctx.input.due_at, quantity: E.dec("1.000000"), unit: null, currency: ctx.input.currency, currency_code: ctx.input.currency, payment_days: ctx.input.payment_days,
      credit_limit: ctx.input.credit_limit, discount_bps: ctx.input.discount_bps, commission_bps: ctx.input.commission_bps, notice_days: ctx.input.notice_days, bill_every: ctx.input.bill_every, bill_amount: ctx.input.bill_amount, first_bill_on: ctx.input.first_bill_on, next_bill_on: ctx.input.first_bill_on, bills: 0, last_bill: "", renews: "", renewal_slot: ctx.input.code,
      requested_by: ctx.actor.id, promised_by: null, closing_reason: "", status: "requested",
    } },
  }),
})

export const renewAgreement = Norn.action(business, {
  id: "renew_agreement",
  pins: { old: Agreement, provider: Party, receiver: Party },
  produces: { agreement: Agreement },
  input: agreementTerms,
  refusal: [MissingValue, Inactive, AgreementNotOpen, DatesReversed, NotRenewable],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0 || E.len(E.trim(ctx.input.title)) === 0, MissingValue),
      Norn.refuseIf(!ctx.provider.active || !ctx.receiver.active, Inactive),
      Norn.refuseIf(ctx.old.status !== "promised" && ctx.old.status !== "fulfilled", AgreementNotOpen),
      Norn.refuseIf(ctx.input.ends_on < ctx.input.starts_on, DatesReversed),
      Norn.refuseIf(ctx.provider.code !== ctx.old.provider.code || ctx.receiver.code !== ctx.old.receiver.code || ctx.input.starts_on <= ctx.old.ends_on || ctx.input.kind !== ctx.old.kind, NotRenewable),
    ],
    write: { agreement: {
      provider: ctx.provider, receiver: ctx.receiver, code: ctx.input.code, title: ctx.input.title, kind: ctx.input.kind, starts_on: ctx.input.starts_on, ends_on: ctx.input.ends_on,
      due_at: ctx.input.due_at, quantity: E.dec("1.000000"), unit: null, currency: ctx.input.currency, currency_code: ctx.input.currency, payment_days: ctx.input.payment_days,
      credit_limit: ctx.input.credit_limit, discount_bps: ctx.input.discount_bps, commission_bps: ctx.input.commission_bps, notice_days: ctx.input.notice_days, bill_every: ctx.input.bill_every, bill_amount: ctx.input.bill_amount, first_bill_on: ctx.input.first_bill_on, next_bill_on: ctx.input.first_bill_on, bills: 0, last_bill: "", renews: ctx.old.code, renewal_slot: "",
      requested_by: ctx.actor.id, promised_by: null, closing_reason: "", status: "requested",
    } },
  }),
})

export const signAgreement = Norn.action(business, {
  id: "sign_agreement",
  pins: { agreement: Agreement },
  refusal: [AgreementNotOpen],
  decide: ctx => ({
    refuse: [Norn.refuseIf(ctx.agreement.status !== "requested", AgreementNotOpen)],
    write: { agreement: { status: "promised", promised_by: ctx.actor.id } },
  }),
})

export const NotEndedYet = Norn.refusal(business, { code: "not_ended_yet", status: "precondition", message: "This has not reached its end yet." })
export const completeAgreement = Norn.action(business, {
  id: "complete_agreement",
  pins: { agreement: Agreement },
  refusal: [AgreementNotOpen, NotEndedYet],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(ctx.agreement.status !== "promised", AgreementNotOpen),
      Norn.refuseIf(ctx.now < ctx.agreement.due_at, NotEndedYet),
    ],
    write: { agreement: { status: "fulfilled" } },
  }),
})

export const cancelAgreement = Norn.action(business, {
  id: "cancel_agreement",
  pins: { agreement: Agreement },
  input: { reason: T.text({ maxBytes: 240 }) },
  refusal: [MissingValue, AgreementNotOpen],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(E.len(E.trim(ctx.input.reason)) === 0, MissingValue),
      Norn.refuseIf(ctx.agreement.status !== "requested" && ctx.agreement.status !== "promised", AgreementNotOpen),
    ],
    write: { agreement: { status: "cancelled", closing_reason: ctx.input.reason, renewal_slot: ctx.agreement.code } },
  }),
})

export const breachAgreement = Norn.action(business, {
  id: "breach_agreement",
  pins: { agreement: Agreement },
  input: { reason: T.text({ maxBytes: 240 }) },
  refusal: [MissingValue, AgreementNotOpen],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(E.len(E.trim(ctx.input.reason)) === 0, MissingValue),
      Norn.refuseIf(ctx.agreement.status !== "promised", AgreementNotOpen),
    ],
    write: { agreement: { status: "breached", closing_reason: ctx.input.reason } },
  }),
})

export const NotDueYet = Norn.refusal(business, { code: "not_due_yet", status: "precondition", message: "This bill does not fit the agreement, or it is not due yet." })
export const billAgreement = Norn.action(business, {
  id: "bill_agreement",
  pins: { agreement: Agreement, invoice: Invoice },
  refusal: [AgreementNotOpen, NotDueYet],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(ctx.agreement.status !== "promised", AgreementNotOpen),
      Norn.refuseIf(ctx.invoice.status !== "issued" || ctx.invoice.credited_amount > E.dec("0.00"), NotDueYet),
      Norn.refuseIf(ctx.agreement.bill_every === "never" || ctx.invoice.kind !== "invoice" || ctx.invoice.creditor.code !== ctx.agreement.provider.code || ctx.invoice.debtor.code !== ctx.agreement.receiver.code ||
        ctx.invoice.currency_code !== ctx.agreement.currency_code || ctx.invoice.net_total !== ctx.agreement.bill_amount || ctx.invoice.invoice_date < ctx.agreement.next_bill_on, NotDueYet),
      Norn.refuseIf(ctx.invoice.agreement_code !== "" || ctx.invoice.order_code !== "" || ctx.agreement.next_bill_on > ctx.agreement.ends_on || ctx.agreement.bills >= 10000, NotDueYet),
    ],
    write: {
      invoice: { agreement_code: ctx.agreement.code, previous_bill: ctx.agreement.last_bill },
      agreement: {
        bills: E.min(ctx.agreement.bills + 1, 10000), last_bill: ctx.invoice.code,
        next_bill_on: E.if(ctx.agreement.bill_every === "week", E.addDays(ctx.agreement.first_bill_on, (ctx.agreement.bills + 1) * 7),
          E.dateAddMonths(ctx.agreement.first_bill_on, (ctx.agreement.bills + 1) * E.if(ctx.agreement.bill_every === "month", 1, E.if(ctx.agreement.bill_every === "quarter", 3, 12)), "clamp")),
      },
    },
  }),
})

export const unbillAgreement = Norn.action(business, {
  id: "unbill_agreement",
  pins: { agreement: Agreement, invoice: Invoice },
  refusal: [AgreementNotOpen, NotDueYet],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(ctx.agreement.status !== "promised", AgreementNotOpen),
      Norn.refuseIf(ctx.agreement.last_bill === "" || ctx.agreement.last_bill !== ctx.invoice.code || ctx.invoice.agreement_code !== ctx.agreement.code || ctx.invoice.creditor.code !== ctx.agreement.provider.code ||
        ctx.invoice.credited_amount !== ctx.invoice.amount || ctx.agreement.bills === 0, NotDueYet),
    ],
    write: {
      invoice: { agreement_code: "" },
      agreement: {
        bills: E.max(ctx.agreement.bills - 1, 0), last_bill: ctx.invoice.previous_bill,
        next_bill_on: E.if(ctx.agreement.bill_every === "week", E.addDays(ctx.agreement.first_bill_on, (ctx.agreement.bills - 1) * 7),
          E.dateAddMonths(ctx.agreement.first_bill_on, (ctx.agreement.bills - 1) * E.if(ctx.agreement.bill_every === "month", 1, E.if(ctx.agreement.bill_every === "quarter", 3, 12)), "clamp")),
      },
    },
  }),
})

const PriceAmount = T.decimal({
  scale: 6, lo: "0.000000", hi: "10000000.000000",
  currencySource: { property: "currency" }, additivity: { kind: "non_additive" },
})
const PriceKind = T.enum(["list", "sale", "buy", "buy_back", "minimum"])
const FromQuantity = T.decimal({ scale: 6, lo: "0.000000", hi: "1000000000.000000" })

export const Price = Norn.object(business, {
  name: "Price",
  implements: ["canon.Catalog"],
  properties: {
    id: T.text({ maxBytes: 64 }),
    code: T.text({ maxBytes: 64 }),
    label: T.text({ maxBytes: 160 }),
    kind: PriceKind,
    item_code: Key,
    party_code: Key,
    place_code: Key,
    from_quantity: FromQuantity,
    unit: T.text({ maxBytes: 32 }),
    currency: T.currency(),
    amount: PriceAmount,
    includes_tax: T.bool(),
    starts_at: T.instant(),
    ends_at: T.instant(),
    closed_code: Key,
    proposed_by: Actor,
    approved_by: T.option(Actor),
  },
  links: { item: T.link(Item, "one") },
  unique: [["code"]],
  lifecycle: { states: ["proposed", "in_use", "ended", "rejected"], initial: "proposed", endings: { ended: "completed", rejected: "cancelled" } },
})

export const onePrice = Norn.noOverlap(business, { id: "one_price", on: Price, partitionBy: ["item_code", "kind", "party_code", "place_code", "currency", "from_quantity", "closed_code"], start: "starts_at", end: "ends_at" })
export const PriceDecided = Norn.refusal(business, { code: "price_decided", status: "conflict", message: "This price was already decided." })
export const PriceStarted = Norn.refusal(business, { code: "price_started", status: "precondition", message: "A price cannot start in the past, end in the past, or last longer than agreed." })

export const proposePrice = Norn.action(business, {
  id: "propose_price",
  pins: { item: Item },
  produces: { price: Price },
  input: {
    code: Key, label: Name, kind: PriceKind, party_code: Key, place_code: Key, from_quantity: FromQuantity, currency: T.currency(),
    amount: T.decimal({ scale: 6, lo: "0.000000", hi: "10000000.000000" }), includes_tax: T.bool(), starts_at: T.instant(), ends_at: T.instant(),
  },
  refusal: [MissingValue, DatesReversed, Inactive],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0 || E.len(E.trim(ctx.input.label)) === 0, MissingValue),
      Norn.refuseIf(ctx.input.ends_at <= ctx.input.starts_at, DatesReversed),
      Norn.refuseIf(!ctx.item.active, Inactive),
    ],
    write: { price: {
      item: ctx.item, id: ctx.input.code, code: ctx.input.code, label: ctx.input.label, kind: ctx.input.kind, item_code: ctx.item.code, party_code: ctx.input.party_code, place_code: ctx.input.place_code,
      from_quantity: ctx.input.from_quantity, unit: ctx.item.unit, currency: ctx.input.currency, amount: ctx.input.amount, includes_tax: ctx.input.includes_tax,
      starts_at: ctx.input.starts_at, ends_at: ctx.input.ends_at, closed_code: ctx.input.code, proposed_by: ctx.actor.id, approved_by: null, status: "proposed",
    } },
  }),
})

export const approvePrice = Norn.action(business, {
  id: "approve_price",
  pins: { price: Price },
  refusal: [PriceDecided, PriceStarted],
  decide: ctx => ({
    refuse: [Norn.refuseIf(ctx.price.status !== "proposed", PriceDecided), Norn.refuseIf(ctx.price.starts_at < ctx.now, PriceStarted)],
    write: { price: { status: "in_use", closed_code: "", approved_by: ctx.actor.id } },
  }),
})

export const rejectPrice = Norn.action(business, {
  id: "reject_price",
  pins: { price: Price },
  refusal: [PriceDecided],
  decide: ctx => ({
    refuse: [Norn.refuseIf(ctx.price.status !== "proposed", PriceDecided)],
    write: { price: { status: "rejected" } },
  }),
})

export const endPrice = Norn.action(business, {
  id: "end_price",
  pins: { price: Price },
  input: { ends_at: T.instant() },
  refusal: [PriceDecided, PriceStarted],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(ctx.price.status !== "in_use", PriceDecided),
      Norn.refuseIf(ctx.input.ends_at > ctx.price.ends_at || (ctx.price.starts_at <= ctx.now && (ctx.input.ends_at <= ctx.price.starts_at || (ctx.input.ends_at < ctx.now && ctx.input.ends_at !== ctx.price.ends_at))), PriceStarted),
    ],
    write: { price: { status: "ended", ends_at: E.if(ctx.input.ends_at <= ctx.price.starts_at, ctx.price.ends_at, ctx.input.ends_at), closed_code: E.if(ctx.input.ends_at <= ctx.now || ctx.input.ends_at <= ctx.price.starts_at, ctx.price.code, "") } },
  }),
})

export const Promotion = Norn.object(business, {
  name: "Promotion",
  implements: ["canon.Catalog"],
  distinctFrom: [{ target: "business.Price", reason: "A reduction on a whole order for a limited time and number of uses." }],
  properties: {
    id: T.text({ maxBytes: 64 }),
    code: T.text({ maxBytes: 64 }),
    label: T.text({ maxBytes: 160 }),
    owner_code: Key,
    percent_bps: Bps,
    minimum: Limit,
    currency_code: T.currency(),
    starts_at: T.instant(),
    ends_at: T.instant(),
    most_uses: T.int({ lo: 1, hi: 100000000 }),
    uses: T.int({ lo: 0, hi: 100000000 }),
    stopped: T.bool(),
  },
  links: { owner: T.link(Party, "one") },
  unique: [["code"]],
  invariants: { within_limit: row => row.uses <= row.most_uses, starts_before_end: row => row.starts_at < row.ends_at },
})

export const PromotionClosed = Norn.refusal(business, { code: "promotion_closed", status: "precondition", message: "This promotion is stopped, used up, or not running now." })
export const PromotionNotFitting = Norn.refusal(business, { code: "promotion_not_fitting", status: "precondition", message: "This promotion does not fit the order, or the order already has one." })

export const openPromotion = Norn.action(business, {
  id: "open_promotion",
  pins: { owner: Party },
  produces: { promotion: Promotion },
  input: {
    code: Key, label: Name, percent_bps: T.int({ lo: 1, hi: 10000 }), minimum: T.decimal({ scale: 2, lo: "0.00", hi: "10000000000.00" }), currency: T.currency(),
    starts_at: T.instant(), ends_at: T.instant(), most_uses: Promotion.properties.most_uses,
  },
  refusal: [MissingValue, DatesReversed],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0 || !ctx.owner.active, MissingValue),
      Norn.refuseIf(ctx.input.ends_at <= ctx.input.starts_at, DatesReversed),
    ],
    write: { promotion: {
      owner: ctx.owner, id: ctx.input.code, code: ctx.input.code, label: ctx.input.label, owner_code: ctx.owner.code, percent_bps: ctx.input.percent_bps, minimum: ctx.input.minimum,
      currency_code: ctx.input.currency, starts_at: ctx.input.starts_at, ends_at: ctx.input.ends_at, most_uses: ctx.input.most_uses, uses: 0, stopped: false,
    } },
  }),
})

export const usePromotion = Norn.action(business, {
  id: "use_promotion",
  pins: { promotion: Promotion, order: Order },
  refusal: [PromotionClosed, PromotionNotFitting],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(ctx.promotion.stopped || ctx.promotion.uses >= ctx.promotion.most_uses || ctx.now < ctx.promotion.starts_at || ctx.now >= ctx.promotion.ends_at, PromotionClosed),
      Norn.refuseIf(ctx.order.status !== "requested", PromotionNotFitting),
      Norn.refuseIf(ctx.order.kind !== "sale" || ctx.order.promotion_code !== "" || ctx.order.provider.code !== ctx.promotion.owner_code ||
        ctx.order.currency_code !== ctx.promotion.currency_code || ctx.order.total < ctx.promotion.minimum, PromotionNotFitting),
    ],
    write: { promotion: { uses: E.min(ctx.promotion.uses + 1, 100000000) }, order: { promotion_code: ctx.promotion.code, discount_bps: ctx.promotion.percent_bps } },
  }),
})

export const stopPromotion = Norn.action(business, {
  id: "stop_promotion",
  pins: { promotion: Promotion },
  refusal: [PromotionClosed],
  decide: ctx => ({
    refuse: [Norn.refuseIf(ctx.promotion.stopped, PromotionClosed)],
    write: { promotion: { stopped: true } },
  }),
})
