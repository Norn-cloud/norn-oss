import { E, Norn, T } from "@norn/authoring/v2"
import { Actor, business, Code, Inactive, Key, MissingValue, Name } from "./base.ts"
import { BookValue } from "./books.ts"
import { CashAccount, NotEnoughMoney, NotPaired, Payment, ShiftOpen, TooMuchMoney, WrongParties } from "./cash.ts"
import { Allocation, Applied, Invoice, InvoiceLine, InvoiceTax, MoreThanOpen, NotUsable, PartiesDiffer, PaysAnotherOrder } from "./invoices.ts"
import { Party } from "./parties.ts"

const noDebt = E.dec("0.00")
const DebtMoney = T.decimal({
  scale: 2, lo: "0.00", hi: "10000000000.00",
  currencySource: { property: "currency_code" }, additivity: { kind: "additive" },
})

export const Debt = Norn.object(business, {
  name: "Debt",
  implements: ["core.Claim"],
  distinctFrom: [{ target: "business.Invoice", reason: "Money that was handed over and has to come back, not something sold." }],
  properties: {
    code: Code,
    kind: T.enum(["loan", "salary_advance", "between_companies", "deposit"]),
    amount: T.named("core.money_amount", T.decimal({ scale: 6, lo: "0.000001", hi: "10000000000.000000", additivity: { kind: "additive" } })),
    settled_amount: DebtMoney,
    reserved: DebtMoney,
    forgiven_amount: DebtMoney,
    instalment: DebtMoney,
    currency: T.named("core.code", T.currency()),
    currency_code: T.currency(),
    due_date: T.named("iso8601.date", T.date()),
    creditor_code: Key,
    debtor_code: Key,
    forgiven: T.bool(),
    voided: T.bool(),
    recorded_by: Actor,
    forgiven_by: T.option(Actor),
    note: T.text({ maxBytes: 240 }),
  },
  links: { creditor: T.link(Party, "one"), debtor: T.link(Party, "one") },
  unique: [["code"]],
  invariants: { same_currency: row => row.currency === row.currency_code, not_oversettled: row => row.settled_amount + row.reserved + row.forgiven_amount <= row.amount },
})

export const NotALoan = Norn.refusal(business, { code: "not_a_loan", status: "precondition", message: "This money was paid for something else. Money that has to come back is paid out as a loan or a deposit." })

export const recordDebt = Norn.action(business, {
  id: "record_debt",
  pins: { payment: Payment, creditor: Party, debtor: Party },
  produces: { debt: Debt, allocation: Allocation },
  input: { code: Key, kind: Debt.properties.kind, amount: Applied, instalment: T.decimal({ scale: 2, lo: "0.00", hi: "10000000000.00" }), due_date: T.date(), note: Debt.properties.note },
  refusal: [NotALoan, NotPaired, MissingValue, NotUsable, PartiesDiffer, MoreThanOpen],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(!ctx.payment.may_be_debt || ctx.payment.order_code !== "", NotALoan),
      Norn.refuseIf((ctx.payment.provider.keeps_books && ctx.payment.receiver.keeps_books && (!ctx.payment.incoming || ctx.payment.paired_code === "") && ctx.payment.method !== "stored_value"), NotPaired),
      Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0, MissingValue),
      Norn.refuseIf(ctx.payment.reversed || ctx.payment.is_reversal || ctx.payment.is_refund || ctx.creditor.code === ctx.debtor.code, NotUsable),
      Norn.refuseIf(ctx.payment.provider.code !== ctx.creditor.code || ctx.payment.receiver.code !== ctx.debtor.code, PartiesDiffer),
      Norn.refuseIf(ctx.payment.allocated + ctx.input.amount > ctx.payment.quantity || ctx.input.instalment > ctx.input.amount, MoreThanOpen),
    ],
    write: {
      payment: { allocated: ctx.payment.allocated + ctx.input.amount },
      debt: {
        creditor: ctx.creditor, debtor: ctx.debtor, code: ctx.input.code, kind: ctx.input.kind, amount: E.round(ctx.input.amount, 6, "half_even"), settled_amount: noDebt, reserved: noDebt, forgiven_amount: noDebt, instalment: ctx.input.instalment,
        currency: ctx.payment.currency_code, currency_code: ctx.payment.currency_code, due_date: ctx.input.due_date, creditor_code: ctx.creditor.code, debtor_code: ctx.debtor.code,
        forgiven: false, voided: false, recorded_by: ctx.actor.id, forgiven_by: null, note: ctx.input.note,
      },
      allocation: { kind: "payment", purpose: "debt", payment: ctx.payment, currency: ctx.payment.currency_code, code: ctx.input.code, amount: E.round(ctx.input.amount, 6, "half_even"), payment_code: ctx.payment.code, run_code: "", slip_code: "", happened_at: ctx.payment.occurred_at, released: false, recorded_by: ctx.actor.id, released_by: null, released_at: null },
    },
  }),
})

export const repayDebt = Norn.action(business, {
  id: "repay_debt",
  pins: { debt: Debt, payment: Payment },
  produces: { allocation: Allocation },
  input: { code: Key, amount: Applied },
  refusal: [PaysAnotherOrder, MissingValue, NotPaired, NotUsable, PartiesDiffer, MoreThanOpen],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0, MissingValue),
      Norn.refuseIf((ctx.payment.provider.keeps_books && ctx.payment.receiver.keeps_books && (!ctx.payment.incoming || ctx.payment.paired_code === "") && ctx.payment.method !== "stored_value"), NotPaired),
      Norn.refuseIf(ctx.payment.order_code !== "", PaysAnotherOrder),
      Norn.refuseIf(ctx.debt.forgiven || ctx.debt.voided || ctx.payment.reversed || ctx.payment.is_reversal || ctx.payment.is_refund, NotUsable),
      Norn.refuseIf(ctx.payment.provider.code !== ctx.debt.debtor_code || ctx.payment.receiver.code !== ctx.debt.creditor_code || ctx.payment.currency_code !== ctx.debt.currency_code, PartiesDiffer),
      Norn.refuseIf(ctx.payment.allocated + ctx.input.amount > ctx.payment.quantity || ctx.debt.settled_amount + ctx.debt.reserved + ctx.input.amount > ctx.debt.amount, MoreThanOpen),
    ],
    write: {
      payment: { allocated: ctx.payment.allocated + ctx.input.amount },
      debt: { settled_amount: ctx.debt.settled_amount + ctx.input.amount },
      allocation: { kind: "payment", purpose: "repayment", payment: ctx.payment, debt: ctx.debt, currency: ctx.debt.currency_code, code: ctx.input.code, amount: E.round(ctx.input.amount, 6, "half_even"), payment_code: ctx.payment.code, run_code: "", slip_code: "", happened_at: ctx.payment.occurred_at, released: false, recorded_by: ctx.actor.id, released_by: null, released_at: null },
    },
  }),
})

export const releaseRepayment = Norn.action(business, {
  id: "release_repayment",
  pins: { allocation: Allocation, payment: Payment, debt: Debt },
  refusal: [NotUsable],
  decide: ctx => ({
    refuse: [Norn.refuseIf(ctx.allocation.released || ctx.allocation.purpose !== "repayment" || ctx.debt.forgiven || ctx.debt.voided, NotUsable)],
    write: {
      allocation: { released: true, released_by: ctx.actor.id, released_at: ctx.now },
      payment: { allocated: E.max(E.round(ctx.payment.allocated - ctx.allocation.amount, 2, "half_even"), noDebt) },
      debt: { settled_amount: E.max(E.round(ctx.debt.settled_amount - ctx.allocation.amount, 2, "half_even"), noDebt) },
    },
  }),
})

export const OwnDebt = Norn.refusal(business, { code: "own_debt", status: "permission", message: "Someone else has to forgive or void the debt you recorded." })
export const forgiveDebt = Norn.action(business, {
  id: "forgive_debt",
  pins: { debt: Debt },
  produces: { given_up: BookValue, spared: BookValue },
  input: { reason: T.text({ maxBytes: 240 }) },
  refusal: [MissingValue, NotUsable, OwnDebt],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(E.len(E.trim(ctx.input.reason)) === 0, MissingValue),
      Norn.refuseIf(ctx.debt.forgiven || ctx.debt.voided || ctx.debt.reserved > noDebt || ctx.debt.settled_amount === ctx.debt.amount, NotUsable),
      Norn.refuseIf(ctx.debt.recorded_by === ctx.actor.id, OwnDebt),
    ],
    write: {
      debt: { forgiven: true, forgiven_amount: E.max(E.round(ctx.debt.amount - ctx.debt.settled_amount, 2, "half_even"), noDebt), forgiven_by: ctx.actor.id, note: ctx.input.reason },
      given_up: {
        observation_id: ctx.debt.code, source_system: "debts", source_record: ctx.debt.code, occurred_at: ctx.now, observed_at: ctx.now, observable_property: "forgiven", payload_digest: ctx.debt.code,
        amount: E.max(E.round(ctx.debt.amount - ctx.debt.settled_amount, 6, "half_even"), E.dec("0.000000")), currency_code: ctx.debt.currency_code, stated_by: ctx.actor.id, owner_code: ctx.debt.creditor_code, item_code: "",
        provider_code: ctx.debt.creditor_code, receiver_code: ctx.debt.debtor_code, action: "transfer_ownership", is_reversal: false, reverses_code: "", event: "debt_forgiven_by_us",
      },
      spared: {
        observation_id: ctx.debt.code, source_system: "debts", source_record: ctx.debt.code, occurred_at: ctx.now, observed_at: ctx.now, observable_property: "forgiven", payload_digest: ctx.debt.code,
        amount: E.max(E.round(ctx.debt.amount - ctx.debt.settled_amount, 6, "half_even"), E.dec("0.000000")), currency_code: ctx.debt.currency_code, stated_by: ctx.actor.id, owner_code: ctx.debt.debtor_code, item_code: "",
        provider_code: ctx.debt.creditor_code, receiver_code: ctx.debt.debtor_code, action: "transfer_ownership", is_reversal: false, reverses_code: "", event: "debt_forgiven_to_us",
      },
    },
  }),
})

export const StoredValue = Norn.object(business, {
  name: "StoredValue",
  implements: ["core.Resource"],
  distinctFrom: [{ target: "business.CashAccount", reason: "Money a customer can still spend with the issuer, not money the issuer has." }],
  properties: {
    resource_code: Code,
    display_name: Name,
    kind: T.enum(["gift_card", "store_credit"]),
    quantity: T.named("core.quantity", T.decimal({ scale: 6, lo: "0.000000", hi: "1000000000.000000" })),
    unit: T.option(T.named("ucum.unit_code", T.text({ maxBytes: 32 }))),
    currency: T.option(T.named("core.code", T.currency())),
    currency_code: T.currency(),
    valuation_method: T.option(T.enum(["fifo", "moving_average"])),
    source_code: Key,
    usable_until: T.instant(),
    stopped: T.bool(),
    stopped_by: T.option(Actor),
    written_off: T.bool(),
    issued_by: Actor,
  },
  links: { owner: T.link(Party, "one"), issuer: T.link(Party, "one") },
  unique: [["resource_code"], ["source_code"]],
})

export const CardNotUsable = Norn.refusal(business, { code: "card_not_usable", status: "precondition", message: "This card is stopped, has run out of time, or has less left than this." })
export const NotSold = Norn.refusal(business, { code: "not_sold", status: "precondition", message: "This invoice line does not sell this card." })

export const issueCard = Norn.action(business, {
  id: "issue_card",
  pins: { line: InvoiceLine, tax: InvoiceTax, invoice: Invoice, owner: Party, issuer: Party },
  produces: { card: StoredValue },
  input: { code: Key, display_name: Name, usable_until: T.instant() },
  refusal: [MissingValue, NotSold, MoreThanOpen],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0 || ctx.input.usable_until <= ctx.now || !ctx.owner.active, MissingValue),
      Norn.refuseIf(ctx.invoice.status !== "issued", NotSold),
      Norn.refuseIf(ctx.invoice.kind !== "invoice" || ctx.line.document.code !== ctx.invoice.code || ctx.line.document.issuer_code !== ctx.invoice.issuer_code || ctx.line.document.draft_code !== ctx.invoice.draft_code ||
        ctx.tax.document.code !== ctx.invoice.code || ctx.tax.document.issuer_code !== ctx.invoice.issuer_code || ctx.tax.document.draft_code !== ctx.invoice.draft_code || ctx.tax.tax_position !== ctx.line.tax_position || ctx.line.books_as !== "stored_value" || ctx.line.kind === "allowance" || ctx.invoice.creditor.code !== ctx.issuer.code || ctx.invoice.settled_amount !== ctx.invoice.amount, NotSold),
      Norn.refuseIf(ctx.line.amount > E.dec("1000000000.00") || ctx.line.credited + ctx.line.exchanged > noDebt || ctx.tax.credited + ctx.line.amount > ctx.tax.base || ctx.invoice.credited_amount + ctx.invoice.exchanged + ctx.invoice.cards_value + ctx.line.amount > ctx.invoice.net_total + ctx.invoice.credited_tax, MoreThanOpen),
    ],
    write: { line: { exchanged: ctx.line.amount }, invoice: { cards_value: E.min(ctx.invoice.cards_value + ctx.line.amount, E.dec("10000000000.00")) }, card: {
      owner: ctx.owner, issuer: ctx.issuer, resource_code: ctx.input.code, display_name: ctx.input.display_name, kind: "gift_card", quantity: E.min(E.round(ctx.line.amount, 6, "half_even"), E.dec("1000000000.000000")),
      unit: null, currency: ctx.invoice.currency_code, currency_code: ctx.invoice.currency_code, valuation_method: null, source_code: ctx.line.row_id, usable_until: ctx.input.usable_until, stopped: false, stopped_by: null, written_off: false, issued_by: ctx.actor.id,
    } },
  }),
})

export const giveStoreCredit = Norn.action(business, {
  id: "give_store_credit",
  pins: { credit: Invoice, account: CashAccount, owner: Party, issuer: Party },
  produces: { card: StoredValue, payment: Payment, allocation: Allocation },
  input: { code: Key, display_name: Name, amount: Applied, usable_until: T.instant() },
  refusal: [MissingValue, NotUsable, PartiesDiffer, MoreThanOpen],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0 || ctx.input.usable_until <= ctx.now, MissingValue),
      Norn.refuseIf(ctx.credit.status !== "issued", NotUsable),
      Norn.refuseIf(ctx.credit.kind !== "credit_note" || ctx.account.kind !== "stored_value" || !ctx.account.active, NotUsable),
      Norn.refuseIf(ctx.credit.creditor.code !== ctx.owner.code || ctx.credit.debtor.code !== ctx.issuer.code || ctx.account.owner.code !== ctx.issuer.code || ctx.account.currency_code !== ctx.credit.currency_code, PartiesDiffer),
      Norn.refuseIf(ctx.credit.settled_amount + ctx.input.amount > ctx.credit.amount || ctx.input.amount > E.dec("1000000000.00"), MoreThanOpen),
    ],
    write: {
      credit: { settled_amount: ctx.credit.settled_amount + ctx.input.amount },
      card: {
        owner: ctx.owner, issuer: ctx.issuer, resource_code: ctx.input.code, display_name: ctx.input.display_name, kind: "store_credit", quantity: E.min(E.round(ctx.input.amount, 6, "half_even"), E.dec("1000000000.000000")),
        unit: null, currency: ctx.credit.currency_code, currency_code: ctx.credit.currency_code, valuation_method: null, source_code: ctx.input.code, usable_until: ctx.input.usable_until, stopped: false, stopped_by: null, written_off: false, issued_by: ctx.actor.id,
      },
      payment: {
        provider: ctx.issuer, receiver: ctx.owner, resource: ctx.account, code: ctx.input.code, action: "transfer_ownership", incoming: false, method: "stored_value", occurred_at: ctx.now,
        quantity: E.min(E.round(ctx.input.amount, 6, "half_even"), E.dec("1000000000.000000")), unit: null, currency: ctx.account.currency_code, currency_code: ctx.account.currency_code, is_refund: true, allocated: ctx.input.amount, source_ref: ctx.input.code,
        shift_code: "", confirmed_by: "", account_code: ctx.account.resource_code, card_code: ctx.input.code, shipment_code: "", paired_code: "", closed_code: "", is_fee: false, may_be_debt: false, order_code: "", claim_code: "", is_reversal: false, reverses_code: "", reversed: false, recorded_by: ctx.actor.id,
      },
      allocation: { kind: "payment", purpose: "settle", invoice: ctx.credit, payment: ctx.payment, currency: ctx.credit.currency_code, code: ctx.input.code, amount: E.round(ctx.input.amount, 6, "half_even"), payment_code: ctx.input.code, run_code: "", slip_code: "", happened_at: ctx.now, released: false, recorded_by: ctx.actor.id, released_by: null, released_at: null },
    },
  }),
})

export const spendCard = Norn.action(business, {
  id: "spend_card",
  pins: { card: StoredValue, account: CashAccount, provider: Party, receiver: Party },
  produces: { payment: Payment },
  input: { code: Key, amount: Applied },
  refusal: [MissingValue, CardNotUsable, PartiesDiffer],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0, MissingValue),
      Norn.refuseIf(ctx.card.stopped || ctx.now >= ctx.card.usable_until || ctx.card.quantity < ctx.input.amount, CardNotUsable),
      Norn.refuseIf(ctx.account.kind !== "stored_value" || !ctx.account.active || ctx.account.owner.code !== ctx.card.issuer.code || ctx.receiver.code !== ctx.card.issuer.code ||
        ctx.provider.code === ctx.receiver.code || !ctx.provider.active || ctx.account.currency_code !== ctx.card.currency_code, PartiesDiffer),
    ],
    write: {
      card: { quantity: E.max(ctx.card.quantity - ctx.input.amount, E.dec("0.000000")) },
      payment: {
        provider: ctx.provider, receiver: ctx.receiver, resource: ctx.account, code: ctx.input.code, action: "transfer_ownership", incoming: true, method: "stored_value", occurred_at: ctx.now,
        quantity: E.min(E.round(ctx.input.amount, 6, "half_even"), E.dec("1000000000.000000")), unit: null, currency: ctx.account.currency_code, currency_code: ctx.account.currency_code, is_refund: false, allocated: noDebt, source_ref: ctx.input.code,
        shift_code: "", confirmed_by: "", account_code: ctx.account.resource_code, card_code: ctx.card.resource_code, shipment_code: "", paired_code: "", closed_code: "", is_fee: false, may_be_debt: false, order_code: "", claim_code: "", is_reversal: false, reverses_code: "", reversed: false, recorded_by: ctx.actor.id,
      },
    },
  }),
})

export const undoSpend = Norn.action(business, {
  id: "undo_spend",
  pins: { original: Payment, card: StoredValue, account: CashAccount, provider: Party, receiver: Party },
  produces: { reversal: Payment },
  input: { code: Key },
  refusal: [MissingValue, CardNotUsable, NotUsable, MoreThanOpen],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0, MissingValue),
      Norn.refuseIf(ctx.original.reversed || ctx.original.is_reversal || ctx.original.allocated > noDebt || ctx.original.method !== "stored_value" || !ctx.original.incoming || ctx.original.confirmed_by !== "" || ctx.original.shipment_code !== "" || ctx.original.paired_code !== "", NotUsable),
      Norn.refuseIf(ctx.original.card_code !== ctx.card.resource_code || ctx.account.resource_code !== ctx.original.account_code || ctx.provider.code === ctx.receiver.code, CardNotUsable),
      Norn.refuseIf(ctx.card.written_off, CardNotUsable),
      Norn.refuseIf(ctx.card.quantity + ctx.original.quantity > E.dec("1000000000.000000"), MoreThanOpen),
    ],
    write: {
      original: { reversed: true },
      card: { quantity: E.min(ctx.card.quantity + ctx.original.quantity, E.dec("1000000000.000000")) },
      reversal: {
        provider: ctx.receiver, receiver: ctx.provider, resource: ctx.account, reverses: ctx.original, code: ctx.input.code, action: "transfer_ownership", incoming: false, method: "stored_value", occurred_at: ctx.now,
        quantity: ctx.original.quantity, unit: null, currency: ctx.original.currency, currency_code: ctx.original.currency_code, is_refund: false, allocated: noDebt, source_ref: ctx.input.code,
        shift_code: "", confirmed_by: "", account_code: ctx.account.resource_code, card_code: ctx.card.resource_code, shipment_code: "", paired_code: "", closed_code: "", is_fee: false, may_be_debt: false, order_code: "", claim_code: "", is_reversal: true, reverses_code: ctx.original.code, reversed: false, recorded_by: ctx.actor.id,
      },
    },
  }),
})

export const takeBackCredit = Norn.action(business, {
  id: "take_back_credit",
  pins: { allocation: Allocation, payment: Payment, invoice: Invoice, card: StoredValue, account: CashAccount, provider: Party, receiver: Party },
  produces: { reversal: Payment },
  input: { code: Key },
  refusal: [MissingValue, CardNotUsable, NotUsable],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0, MissingValue),
      Norn.refuseIf(ctx.allocation.released || ctx.allocation.purpose !== "settle" || ctx.payment.method !== "stored_value" || ctx.payment.incoming || ctx.payment.reversed || ctx.payment.is_reversal, NotUsable),
      Norn.refuseIf(ctx.card.resource_code !== ctx.payment.card_code || ctx.card.quantity !== ctx.payment.quantity || ctx.card.stopped || ctx.account.resource_code !== ctx.payment.account_code ||
        ctx.provider.code !== ctx.payment.provider.code || ctx.receiver.code !== ctx.payment.receiver.code, CardNotUsable),
    ],
    write: {
      allocation: { released: true, released_by: ctx.actor.id, released_at: ctx.now },
      payment: { allocated: noDebt, reversed: true },
      invoice: { settled_amount: E.max(E.round(ctx.invoice.settled_amount - ctx.allocation.amount, 2, "half_even"), noDebt) },
      card: { quantity: E.dec("0.000000"), stopped: true },
      reversal: {
        provider: ctx.receiver, receiver: ctx.provider, resource: ctx.account, reverses: ctx.payment, code: ctx.input.code, action: "transfer_ownership", incoming: true, method: "stored_value", occurred_at: ctx.now,
        quantity: ctx.payment.quantity, unit: null, currency: ctx.payment.currency, currency_code: ctx.payment.currency_code, is_refund: true, allocated: noDebt, source_ref: ctx.input.code,
        shift_code: "", confirmed_by: "", account_code: ctx.account.resource_code, card_code: ctx.card.resource_code, shipment_code: "", paired_code: "", closed_code: "", is_fee: false, may_be_debt: false, order_code: "", claim_code: "", is_reversal: true, reverses_code: ctx.payment.code, reversed: false, recorded_by: ctx.actor.id,
      },
    },
  }),
})

export const stopCard = Norn.action(business, {
  id: "stop_card",
  pins: { card: StoredValue },
  input: { reason: T.text({ maxBytes: 240 }) },
  refusal: [MissingValue, CardNotUsable],
  decide: ctx => ({
    refuse: [Norn.refuseIf(E.len(E.trim(ctx.input.reason)) === 0, MissingValue), Norn.refuseIf(ctx.card.stopped, CardNotUsable)],
    write: { card: { stopped: true, stopped_by: ctx.actor.id } },
  }),
})

export const OutsideRecord = Norn.object(business, {
  name: "OutsideRecord",
  implements: ["data.Observation"],
  distinctFrom: [{ target: "business.BookValue", reason: "What a bank or payment provider reports about its own account." }],
  properties: {
    observation_id: Key,
    source_system: Key,
    source_record: Key,
    occurred_at: T.named("core.time.instant", T.instant()),
    observed_at: T.named("core.time.instant", T.instant()),
    observable_property: Key,
    payload_digest: Key,
    account_code: Key,
    incoming: T.bool(),
    amount: DebtMoney,
    fee: DebtMoney,
    currency_code: T.currency(),
    description: T.text({ maxBytes: 480 }),
    matched_code: Key,
    fee_code: Key,
    set_aside: T.text({ maxBytes: 240 }),
    explanation: T.text({ maxBytes: 240 }),
    recorded_by: Actor,
  },
  links: { account: T.link(CashAccount, "one") },
  unique: [["account_code", "source_record"]],
})

export const NotAMatch = Norn.refusal(business, { code: "not_a_match", status: "precondition", message: "The account, direction, currency or amount differ." })
export const AlreadyMatched = Norn.refusal(business, { code: "already_matched", status: "conflict", message: "One of these is already matched or set aside." })

export const recordOutside = Norn.action(business, {
  id: "record_outside",
  pins: { account: CashAccount },
  produces: { record: OutsideRecord },
  input: { source_system: Key, source_record: Key, digest: Key, occurred_at: T.instant(), incoming: T.bool(), amount: Applied, fee: T.decimal({ scale: 2, lo: "0.00", hi: "10000000000.00" }), currency: T.currency(), description: OutsideRecord.properties.description },
  refusal: [MissingValue, NotAMatch],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(E.len(E.trim(ctx.input.source_system)) === 0 || E.len(E.trim(ctx.input.source_record)) === 0 || E.len(E.trim(ctx.input.digest)) === 0 || ctx.input.occurred_at > ctx.now, MissingValue),
      Norn.refuseIf(ctx.account.currency_code !== ctx.input.currency || ctx.account.kind === "till" || ctx.account.kind === "safe" || ctx.account.kind === "stored_value", NotAMatch),
    ],
    write: { record: {
      account: ctx.account, observation_id: ctx.input.source_record, source_system: ctx.input.source_system, source_record: ctx.input.source_record, occurred_at: ctx.input.occurred_at, observed_at: ctx.now,
      observable_property: "account_line", payload_digest: ctx.input.digest, account_code: ctx.account.resource_code, incoming: ctx.input.incoming, amount: ctx.input.amount, fee: ctx.input.fee,
      currency_code: ctx.input.currency, description: ctx.input.description, matched_code: "", fee_code: "", set_aside: "", explanation: "", recorded_by: ctx.actor.id,
    } },
  }),
})

export const matchRecord = Norn.action(business, {
  id: "match_record",
  pins: { record: OutsideRecord, payment: Payment },
  refusal: [AlreadyMatched, NotAMatch],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(ctx.record.matched_code !== "" || ctx.record.set_aside !== "" || ctx.payment.confirmed_by !== "", AlreadyMatched),
      Norn.refuseIf(ctx.payment.resource.resource_code !== ctx.record.account_code || ctx.payment.incoming !== ctx.record.incoming || ctx.payment.currency_code !== ctx.record.currency_code ||
        ctx.payment.quantity !== ctx.record.amount, NotAMatch),
    ],
    write: { record: { matched_code: ctx.payment.code }, payment: { confirmed_by: ctx.record.source_record } },
  }),
})

export const unmatchRecord = Norn.action(business, {
  id: "unmatch_record",
  pins: { record: OutsideRecord, payment: Payment },
  refusal: [NotAMatch],
  decide: ctx => ({
    refuse: [Norn.refuseIf(ctx.record.matched_code !== ctx.payment.code || ctx.payment.confirmed_by !== ctx.record.source_record, NotAMatch)],
    write: { record: { matched_code: "" }, payment: { confirmed_by: "" } },
  }),
})

export const setAsideRecord = Norn.action(business, {
  id: "set_aside_record",
  pins: { record: OutsideRecord },
  input: { reason: T.text({ maxBytes: 240 }) },
  refusal: [MissingValue, AlreadyMatched],
  decide: ctx => ({
    refuse: [Norn.refuseIf(E.len(E.trim(ctx.input.reason)) === 0, MissingValue), Norn.refuseIf(ctx.record.matched_code !== "" || ctx.record.fee_code !== "" || ctx.record.set_aside !== "", AlreadyMatched)],
    write: { record: { set_aside: ctx.input.reason } },
  }),
})

export const OwnRecord = Norn.refusal(business, { code: "own_record", status: "permission", message: "Someone else has to book the bank line you entered." })
export const adoptRecord = Norn.action(business, {
  id: "adopt_record",
  pins: { record: OutsideRecord, account: CashAccount, provider: Party, receiver: Party },
  produces: { payment: Payment },
  input: { code: Key, is_refund: T.bool(), method: T.enum(["card", "transfer", "wallet", "cheque"]), explanation: OutsideRecord.properties.explanation },
  refusal: [MissingValue, AlreadyMatched, OwnRecord, WrongParties, NotEnoughMoney, TooMuchMoney],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0 || !ctx.account.active || !ctx.provider.active || !ctx.receiver.active || (!ctx.record.incoming && E.len(E.trim(ctx.input.explanation)) === 0), MissingValue),
      Norn.refuseIf(ctx.record.matched_code !== "" || ctx.record.set_aside !== "", AlreadyMatched),
      Norn.refuseIf(ctx.record.recorded_by === ctx.actor.id, OwnRecord),
      Norn.refuseIf(ctx.account.resource_code !== ctx.record.account_code || ctx.provider.code === ctx.receiver.code || (ctx.record.incoming ? ctx.receiver.code : ctx.provider.code) !== ctx.account.owner.code, WrongParties),
      Norn.refuseIf(!ctx.record.incoming && ctx.account.quantity < ctx.record.amount, NotEnoughMoney),
      Norn.refuseIf(ctx.record.amount > E.dec("1000000000.00") || (ctx.record.incoming && ctx.account.quantity + ctx.record.amount > E.dec("1000000000.000000")), TooMuchMoney),
    ],
    write: {
      record: { matched_code: ctx.input.code, explanation: ctx.input.explanation },
      account: { quantity: ctx.record.incoming ? E.min(ctx.account.quantity + ctx.record.amount, E.dec("1000000000.000000")) : E.max(ctx.account.quantity - ctx.record.amount, E.dec("0.000000")) },
      payment: {
        provider: ctx.provider, receiver: ctx.receiver, resource: ctx.account, code: ctx.input.code, action: "transfer_ownership", incoming: ctx.record.incoming, method: ctx.input.method, occurred_at: ctx.record.occurred_at,
        quantity: E.min(E.round(ctx.record.amount, 6, "half_even"), E.dec("1000000000.000000")), unit: null, currency: ctx.account.currency, currency_code: ctx.account.currency_code, is_refund: ctx.input.is_refund, allocated: noDebt,
        source_ref: ctx.record.source_record, shift_code: "", confirmed_by: ctx.record.source_record, account_code: ctx.account.resource_code, card_code: "", shipment_code: "", paired_code: "", closed_code: "", is_fee: false, may_be_debt: true, order_code: "", claim_code: "", is_reversal: false, reverses_code: "", reversed: false, recorded_by: ctx.actor.id,
      },
    },
  }),
})

export const voidDebt = Norn.action(business, {
  id: "void_debt",
  pins: { debt: Debt, allocation: Allocation, payment: Payment },
  input: { reason: T.text({ maxBytes: 240 }) },
  refusal: [MissingValue, NotUsable, OwnDebt],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(E.len(E.trim(ctx.input.reason)) === 0, MissingValue),
      Norn.refuseIf(ctx.debt.forgiven || ctx.debt.voided || ctx.debt.reserved > noDebt || ctx.debt.settled_amount > noDebt || ctx.allocation.released || ctx.allocation.purpose !== "debt" || ctx.allocation.code !== ctx.debt.code || ctx.allocation.payment_code !== ctx.payment.code, NotUsable),
      Norn.refuseIf(ctx.debt.recorded_by === ctx.actor.id, OwnDebt),
    ],
    write: {
      debt: { voided: true, note: ctx.input.reason },
      allocation: { released: true, released_by: ctx.actor.id, released_at: ctx.now },
      payment: { allocated: E.max(E.round(ctx.payment.allocated - ctx.allocation.amount, 2, "half_even"), noDebt) },
    },
  }),
})

export const chargeFee = Norn.action(business, {
  id: "charge_fee",
  pins: { record: OutsideRecord, account: CashAccount, provider: Party, receiver: Party },
  produces: { payment: Payment },
  input: { code: Key, source_ref: T.text({ maxBytes: 160 }) },
  refusal: [MissingValue, AlreadyMatched, OwnRecord, WrongParties, NotEnoughMoney],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0 || E.len(E.trim(ctx.input.source_ref)) === 0 || !ctx.account.active || !ctx.receiver.active, MissingValue),
      Norn.refuseIf(ctx.record.fee === noDebt || ctx.record.fee_code !== "" || ctx.record.fee > E.dec("1000000000.00") || ctx.record.set_aside !== "", AlreadyMatched),
      Norn.refuseIf(ctx.record.recorded_by === ctx.actor.id, OwnRecord),
      Norn.refuseIf(ctx.account.resource_code !== ctx.record.account_code || ctx.provider.code !== ctx.account.owner.code || ctx.provider.code === ctx.receiver.code, WrongParties),
      Norn.refuseIf(ctx.account.quantity < ctx.record.fee, NotEnoughMoney),
    ],
    write: {
      record: { fee_code: ctx.input.code },
      account: { quantity: E.max(ctx.account.quantity - ctx.record.fee, E.dec("0.000000")) },
      payment: {
        provider: ctx.provider, receiver: ctx.receiver, resource: ctx.account, code: ctx.input.code, action: "transfer_ownership", incoming: false, method: "transfer", occurred_at: ctx.record.occurred_at,
        quantity: E.min(E.round(ctx.record.fee, 6, "half_even"), E.dec("1000000000.000000")), unit: null, currency: ctx.account.currency, currency_code: ctx.account.currency_code, is_refund: false, allocated: ctx.record.fee,
        source_ref: ctx.input.source_ref, shift_code: "", confirmed_by: ctx.record.source_record, account_code: ctx.account.resource_code, card_code: "", shipment_code: "", paired_code: "", closed_code: "", is_fee: true, may_be_debt: false, order_code: "", claim_code: "", is_reversal: false, reverses_code: "", reversed: false, recorded_by: ctx.actor.id,
      },
    },
  }),
})

export const returnCard = Norn.action(business, {
  id: "return_card",
  pins: { line: InvoiceLine, card: StoredValue, invoice: Invoice },
  refusal: [CardNotUsable],
  decide: ctx => ({
    refuse: [Norn.refuseIf(ctx.card.kind !== "gift_card" || ctx.card.source_code !== ctx.line.row_id || ctx.card.quantity !== ctx.line.amount || ctx.line.document.code !== ctx.invoice.code || ctx.line.document.issuer_code !== ctx.invoice.issuer_code, CardNotUsable)],
    write: { card: { quantity: E.dec("0.000000"), stopped: true }, line: { exchanged: noDebt }, invoice: { cards_value: E.max(ctx.invoice.cards_value - ctx.line.amount, noDebt) } },
  }),
})

export const StillUsable = Norn.refusal(business, { code: "still_usable", status: "precondition", message: "This card can still be spent, or nothing is left on it." })
export const OwnCard = Norn.refusal(business, { code: "own_card", status: "permission", message: "Someone else has to write off the card you stopped, unless it ran out." })

export const writeOffCard = Norn.action(business, {
  id: "write_off_card",
  pins: { card: StoredValue },
  produces: { value: BookValue },
  refusal: [StillUsable, OwnCard],
  decide: ctx => ({
    refuse: [Norn.refuseIf((!ctx.card.stopped && ctx.now < ctx.card.usable_until) || ctx.card.quantity === E.dec("0.000000"), StillUsable), Norn.refuseIf(ctx.now < ctx.card.usable_until && E.orElse(ctx.card.stopped_by, "") === ctx.actor.id, OwnCard)],
    write: {
      card: { quantity: E.dec("0.000000"), stopped: true, written_off: true },
      value: {
        observation_id: ctx.card.resource_code, source_system: "cards", source_record: ctx.card.resource_code, occurred_at: ctx.now, observed_at: ctx.now, observable_property: "unused_value", payload_digest: ctx.card.resource_code,
        amount: ctx.card.quantity, currency_code: ctx.card.currency_code, stated_by: ctx.actor.id, owner_code: ctx.card.issuer.code, item_code: "",
        provider_code: ctx.card.owner.code, receiver_code: ctx.card.issuer.code, action: "transfer_ownership", is_reversal: false, reverses_code: "", event: "card_unused",
      },
    },
  }),
})

export const releaseFee = Norn.action(business, {
  id: "release_fee",
  pins: { record: OutsideRecord, payment: Payment, account: CashAccount, provider: Party, receiver: Party },
  produces: { reversal: Payment },
  input: { code: Key, source_ref: T.text({ maxBytes: 160 }) },
  refusal: [MissingValue, Inactive, NotAMatch, WrongParties, ShiftOpen, TooMuchMoney],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0 || E.len(E.trim(ctx.input.source_ref)) === 0, MissingValue),
      Norn.refuseIf(!ctx.account.active, Inactive),
      Norn.refuseIf(!ctx.payment.is_fee || ctx.record.fee_code !== ctx.payment.code || ctx.payment.account_code !== ctx.record.account_code, NotAMatch),
      Norn.refuseIf(ctx.account.resource_code !== ctx.payment.account_code || ctx.payment.reversed || ctx.provider.code !== ctx.payment.provider.code || ctx.receiver.code !== ctx.payment.receiver.code, WrongParties),
      Norn.refuseIf(ctx.account.kind === "till", ShiftOpen),
      Norn.refuseIf(ctx.account.quantity + ctx.payment.quantity > E.dec("1000000000.000000"), TooMuchMoney),
    ],
    write: {
      record: { fee_code: "" },
      payment: { allocated: E.dec("0.00"), reversed: true, closed_code: ctx.payment.code },
      account: { quantity: E.min(ctx.account.quantity + ctx.payment.quantity, E.dec("1000000000.000000")) },
      reversal: {
        provider: ctx.receiver, receiver: ctx.provider, resource: ctx.account, reverses: ctx.payment, code: ctx.input.code, action: "transfer_ownership", incoming: true, method: ctx.payment.method, occurred_at: ctx.now,
        quantity: ctx.payment.quantity, unit: null, currency: ctx.payment.currency, currency_code: ctx.payment.currency_code, is_refund: ctx.payment.is_refund, allocated: E.dec("0.00"), source_ref: ctx.input.source_ref,
        shift_code: "", confirmed_by: "", account_code: ctx.account.resource_code, card_code: "", shipment_code: "", paired_code: "", closed_code: "", is_fee: true, may_be_debt: false, order_code: "", claim_code: "", is_reversal: true, reverses_code: ctx.payment.code, reversed: false, recorded_by: ctx.actor.id,
      },
    },
  }),
})
