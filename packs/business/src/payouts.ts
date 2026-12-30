import { E, Norn, T } from "@norn/authoring/v2"
import { Actor, business, Code, Inactive, Key, MissingValue, Moment, NotYet, Quantity, Unit, When } from "./base.ts"
import { BankConfirmed, CashAccount, NotEnoughMoney, NotPaired, NotTheCashier, Payment, ShiftNotOpen, ShiftOpen, TillShift, TooMuchMoney, WrongParties } from "./cash.ts"
import { Allocation, CardsOut, Invoice, MoreThanOpen, NotUsable, PaysAnotherOrder } from "./invoices.ts"
import { Party } from "./parties.ts"

export const Payout = Norn.object(business, {
  name: "Payout",
  implements: ["core.Commitment"],
  distinctFrom: [{ target: "business.Payment", reason: "Permission to send money, not money that moved." }],
  properties: {
    code: Code,
    account_code: Key,
    reason: T.enum(["bill", "refund", "wages", "loan", "deposit", "tax", "other"]),
    pays_code: Key,
    note: T.text({ maxBytes: 240 }),
    due_at: Moment,
    quantity: Quantity,
    unit: T.option(Unit),
    currency: T.named("core.code", T.currency()),
    currency_code: T.currency(),
    payment_code: Key,
    requested_by: Actor,
    approved_by: T.option(Actor),
  },
  links: { provider: T.link(Party, "one"), receiver: T.link(Party, "one"), account: T.link(CashAccount, "one") },
  unique: [["code"]],
  lifecycle: {
    states: ["requested", "promised", "fulfilled", "cancelled"], initial: "requested",
    endings: { fulfilled: "completed", cancelled: "cancelled" },
  },
})

export const PayoutNotOpen = Norn.refusal(business, { code: "payout_not_open", status: "conflict", message: "This payout is not in a state that allows this." })
export const PayoutMismatch = Norn.refusal(business, { code: "payout_mismatch", status: "precondition", message: "The account, currency and parties of this payout do not belong together." })
export const NamesAClaim = Norn.refusal(business, { code: "names_a_claim", status: "precondition", message: "Pay a bill, a refund or wages with the step that settles it at once, so it cannot be paid twice." })

export const requestPayout = Norn.action(business, {
  id: "request_payout",
  pins: { account: CashAccount, provider: Party, receiver: Party },
  produces: { payout: Payout },
  input: {
    code: Key, reason: Payout.properties.reason, pays_code: Key, note: Payout.properties.note, due_at: T.instant(),
    amount: T.decimal({ scale: 2, lo: "0.01", hi: "1000000000.00" }),
  },
  refusal: [MissingValue, Inactive, PayoutMismatch],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0 || (ctx.input.reason === "other" ? E.len(E.trim(ctx.input.note)) === 0 : E.len(E.trim(ctx.input.pays_code)) === 0), MissingValue),
      Norn.refuseIf(!ctx.provider.active || !ctx.receiver.active || !ctx.account.active, Inactive),
      Norn.refuseIf(ctx.account.owner.code !== ctx.provider.code || ctx.provider.code === ctx.receiver.code || ctx.account.kind === "stored_value", PayoutMismatch),
    ],
    write: { payout: {
      provider: ctx.provider, receiver: ctx.receiver, account: ctx.account, code: ctx.input.code, account_code: ctx.account.resource_code, reason: ctx.input.reason, pays_code: ctx.input.pays_code,
      note: ctx.input.note, due_at: ctx.input.due_at, quantity: E.round(ctx.input.amount, 6, "half_even"), unit: null, currency: ctx.account.currency_code, currency_code: ctx.account.currency_code,
      payment_code: "", requested_by: ctx.actor.id, approved_by: null, status: "requested",
    } },
  }),
})

export const approvePayout = Norn.action(business, {
  id: "approve_payout",
  pins: { payout: Payout },
  refusal: [PayoutNotOpen],
  decide: ctx => ({
    refuse: [Norn.refuseIf(ctx.payout.status !== "requested", PayoutNotOpen)],
    write: { payout: { status: "promised", approved_by: ctx.actor.id } },
  }),
})

export const cancelPayout = Norn.action(business, {
  id: "cancel_payout",
  pins: { payout: Payout },
  refusal: [PayoutNotOpen],
  decide: ctx => ({
    refuse: [Norn.refuseIf(ctx.payout.status !== "requested" && ctx.payout.status !== "promised", PayoutNotOpen)],
    write: { payout: { status: "cancelled" } },
  }),
})

export const sendPayout = Norn.action(business, {
  id: "send_payout",
  pins: { payout: Payout, account: CashAccount, provider: Party, receiver: Party },
  produces: { payment: Payment },
  input: { code: Key, method: T.enum(["cash", "transfer", "wallet", "cheque"]), source_ref: T.text({ maxBytes: 160 }), occurred_at: When },
  refusal: [NotYet, MissingValue, ShiftOpen, PayoutNotOpen, NamesAClaim, PayoutMismatch, NotEnoughMoney],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0 || E.len(E.trim(ctx.input.source_ref)) === 0, MissingValue),
      Norn.refuseIf(E.orElse(ctx.input.occurred_at, ctx.now) > ctx.now, NotYet),
      Norn.refuseIf(ctx.account.kind === "till", ShiftOpen),
      Norn.refuseIf(ctx.payout.status !== "promised", PayoutNotOpen),
      Norn.refuseIf(ctx.payout.reason === "wages" || ctx.payout.reason === "bill" || ctx.payout.reason === "refund", NamesAClaim),
      Norn.refuseIf(ctx.account.resource_code !== ctx.payout.account_code || !ctx.account.active || !ctx.receiver.active || ctx.provider.code !== ctx.payout.provider.code || ctx.receiver.code !== ctx.payout.receiver.code, PayoutMismatch),
      Norn.refuseIf(ctx.account.quantity < ctx.payout.quantity, NotEnoughMoney),
    ],
    write: {
      payout: { status: "fulfilled", payment_code: ctx.input.code },
      account: { quantity: E.max(ctx.account.quantity - ctx.payout.quantity, E.dec("0.000000")) },
      payment: {
        provider: ctx.provider, receiver: ctx.receiver, resource: ctx.account, code: ctx.input.code, action: "transfer_ownership", incoming: false, method: ctx.input.method, occurred_at: E.orElse(ctx.input.occurred_at, ctx.now),
        quantity: ctx.payout.quantity, unit: null, currency: ctx.account.currency_code, currency_code: ctx.account.currency_code, is_refund: false, allocated: E.dec("0.00"), source_ref: ctx.input.source_ref,
        shift_code: "", confirmed_by: "", account_code: ctx.account.resource_code, card_code: "", shipment_code: "", paired_code: "", closed_code: "", is_fee: false, may_be_debt: ctx.payout.reason === "loan" || ctx.payout.reason === "deposit", order_code: "", claim_code: "", is_reversal: false, reverses_code: "", reversed: false, recorded_by: ctx.actor.id,
      },
    },
  }),
})

export const payOutAtTill = Norn.action(business, {
  id: "pay_out_at_till",
  pins: { payout: Payout, shift: TillShift, account: CashAccount, provider: Party, receiver: Party },
  produces: { payment: Payment },
  input: { code: Key },
  refusal: [MissingValue, PayoutNotOpen, ShiftNotOpen, NotTheCashier, NamesAClaim, PayoutMismatch, NotEnoughMoney],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0, MissingValue),
      Norn.refuseIf(ctx.payout.status !== "promised", PayoutNotOpen),
      Norn.refuseIf(ctx.payout.reason === "wages" || ctx.payout.reason === "bill" || ctx.payout.reason === "refund", NamesAClaim),
      Norn.refuseIf(ctx.shift.status !== "open", ShiftNotOpen),
      Norn.refuseIf(ctx.shift.cashier !== ctx.actor.id, NotTheCashier),
      Norn.refuseIf(ctx.shift.account_code !== ctx.payout.account_code || ctx.account.resource_code !== ctx.payout.account_code || !ctx.receiver.active || ctx.provider.code !== ctx.payout.provider.code || ctx.receiver.code !== ctx.payout.receiver.code, PayoutMismatch),
      Norn.refuseIf(Norn.declassify(ctx.shift.expected < ctx.payout.quantity, "business.blind_count", "till_has_enough"), NotEnoughMoney),
    ],
    write: {
      payout: { status: "fulfilled", payment_code: ctx.input.code },
      shift: { expected: E.max(E.round(ctx.shift.expected - ctx.payout.quantity, 2, "half_even"), E.dec("0.00")) },
      payment: {
        provider: ctx.provider, receiver: ctx.receiver, resource: ctx.account, code: ctx.input.code, action: "transfer_ownership", incoming: false, method: "cash", occurred_at: ctx.now,
        quantity: ctx.payout.quantity, unit: null, currency: ctx.account.currency_code, currency_code: ctx.account.currency_code, is_refund: false, allocated: E.dec("0.00"), source_ref: ctx.input.code,
        shift_code: ctx.shift.code, confirmed_by: "", account_code: ctx.account.resource_code, card_code: "", shipment_code: "", paired_code: "", closed_code: "", is_fee: false, may_be_debt: ctx.payout.reason === "loan" || ctx.payout.reason === "deposit", order_code: "", claim_code: "", is_reversal: false, reverses_code: "", reversed: false, recorded_by: ctx.actor.id,
      },
    },
  }),
})

export const payBill = Norn.action(business, {
  id: "pay_bill",
  pins: { payout: Payout, invoice: Invoice, account: CashAccount, provider: Party, receiver: Party },
  produces: { payment: Payment, allocation: Allocation },
  input: { code: Key, method: T.enum(["cash", "transfer", "wallet", "cheque"]), source_ref: T.text({ maxBytes: 160 }), occurred_at: When },
  refusal: [NotYet, MissingValue, ShiftOpen, PayoutNotOpen, PayoutMismatch, NotUsable, MoreThanOpen, NotEnoughMoney],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0 || E.len(E.trim(ctx.input.source_ref)) === 0, MissingValue),
      Norn.refuseIf(E.orElse(ctx.input.occurred_at, ctx.now) > ctx.now, NotYet),
      Norn.refuseIf(ctx.account.kind === "till", ShiftOpen),
      Norn.refuseIf(ctx.payout.status !== "promised", PayoutNotOpen),
      Norn.refuseIf(ctx.account.resource_code !== ctx.payout.account_code || !ctx.account.active || !ctx.receiver.active || ctx.provider.code !== ctx.payout.provider.code || ctx.receiver.code !== ctx.payout.receiver.code, PayoutMismatch),
      Norn.refuseIf((ctx.payout.reason !== "bill" && ctx.payout.reason !== "refund") || (ctx.payout.reason === "refund") !== (ctx.invoice.kind === "credit_note") || ctx.payout.pays_code !== ctx.invoice.code ||
        ctx.invoice.debtor.code !== ctx.payout.provider.code || ctx.invoice.creditor.code !== ctx.payout.receiver.code || ctx.invoice.currency_code !== ctx.payout.currency_code, PayoutMismatch),
      Norn.refuseIf(ctx.invoice.status !== "issued", NotUsable),
      Norn.refuseIf(ctx.invoice.settled_amount + ctx.payout.quantity > ctx.invoice.amount, MoreThanOpen),
      Norn.refuseIf(ctx.account.quantity < ctx.payout.quantity, NotEnoughMoney),
    ],
    write: {
      invoice: { settled_amount: E.round(ctx.invoice.settled_amount + ctx.payout.quantity, 2, "half_even") },
      allocation: { kind: "payment", purpose: "settle", invoice: ctx.invoice, payment: ctx.payment, currency: ctx.payout.currency_code, code: ctx.input.code, amount: E.max(ctx.payout.quantity, E.dec("0.000001")), payment_code: ctx.input.code, run_code: "", slip_code: "", happened_at: E.orElse(ctx.input.occurred_at, ctx.now), released: false, recorded_by: ctx.actor.id, released_by: null, released_at: null },
      payout: { status: "fulfilled", payment_code: ctx.input.code },
      account: { quantity: E.max(ctx.account.quantity - ctx.payout.quantity, E.dec("0.000000")) },
      payment: {
        provider: ctx.provider, receiver: ctx.receiver, resource: ctx.account, code: ctx.input.code, action: "transfer_ownership", incoming: false, method: ctx.input.method, occurred_at: E.orElse(ctx.input.occurred_at, ctx.now),
        quantity: ctx.payout.quantity, unit: null, currency: ctx.account.currency_code, currency_code: ctx.account.currency_code, is_refund: ctx.payout.reason === "refund", allocated: E.round(ctx.payout.quantity, 2, "half_even"), source_ref: ctx.input.source_ref,
        shift_code: "", confirmed_by: "", account_code: ctx.account.resource_code, card_code: "", shipment_code: "", paired_code: "", closed_code: "", is_fee: false, may_be_debt: false, order_code: ctx.invoice.order_code, claim_code: ctx.payout.pays_code, is_reversal: false, reverses_code: "", reversed: false, recorded_by: ctx.actor.id,
      },
    },
  }),
})

export const moneyBack = Norn.action(business, {
  id: "money_back",
  pins: { payout: Payout, original: Payment, account: CashAccount, provider: Party, receiver: Party },
  produces: { payment: Payment, allocation: Allocation },
  input: { code: Key, method: T.enum(["cash", "transfer", "wallet", "cheque"]), source_ref: T.text({ maxBytes: 160 }), occurred_at: When },
  refusal: [PaysAnotherOrder, NotYet, MissingValue, ShiftOpen, PayoutNotOpen, NotPaired, PayoutMismatch, NotUsable, MoreThanOpen, NotEnoughMoney],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0 || E.len(E.trim(ctx.input.source_ref)) === 0, MissingValue),
      Norn.refuseIf(E.orElse(ctx.input.occurred_at, ctx.now) > ctx.now, NotYet),
      Norn.refuseIf(ctx.account.kind === "till", ShiftOpen),
      Norn.refuseIf(ctx.payout.status !== "promised", PayoutNotOpen),
      Norn.refuseIf(ctx.provider.keeps_books && ctx.receiver.keeps_books && ctx.original.paired_code === "", NotPaired),
      Norn.refuseIf(ctx.account.resource_code !== ctx.payout.account_code || !ctx.account.active || !ctx.receiver.active || ctx.provider.code !== ctx.payout.provider.code || ctx.receiver.code !== ctx.payout.receiver.code, PayoutMismatch),
      Norn.refuseIf(ctx.payout.reason !== "refund" || ctx.payout.pays_code !== ctx.original.code || ctx.original.provider.code !== ctx.payout.receiver.code || ctx.original.receiver.code !== ctx.payout.provider.code || ctx.original.currency_code !== ctx.payout.currency_code, PayoutMismatch),
      Norn.refuseIf(ctx.original.order_code !== "", PaysAnotherOrder),
      Norn.refuseIf(!ctx.original.incoming || ctx.original.is_refund || ctx.original.reversed || ctx.original.is_reversal || ctx.original.method === "stored_value", NotUsable),
      Norn.refuseIf(ctx.original.allocated + ctx.payout.quantity > ctx.original.quantity, MoreThanOpen),
      Norn.refuseIf(ctx.account.quantity < ctx.payout.quantity, NotEnoughMoney),
    ],
    write: {
      original: { allocated: E.round(ctx.original.allocated + ctx.payout.quantity, 2, "half_even") },
      allocation: { kind: "refund", purpose: "refund", payment: ctx.original, refund: ctx.payment, currency: ctx.payout.currency_code, code: ctx.input.code, amount: E.max(ctx.payout.quantity, E.dec("0.000001")), payment_code: ctx.original.code, run_code: "", slip_code: "", happened_at: E.if(E.orElse(ctx.input.occurred_at, ctx.now) > ctx.original.occurred_at, E.orElse(ctx.input.occurred_at, ctx.now), ctx.original.occurred_at), released: false, recorded_by: ctx.actor.id, released_by: null, released_at: null },
      payout: { status: "fulfilled", payment_code: ctx.input.code },
      account: { quantity: E.max(ctx.account.quantity - ctx.payout.quantity, E.dec("0.000000")) },
      payment: {
        provider: ctx.provider, receiver: ctx.receiver, resource: ctx.account, code: ctx.input.code, action: "transfer_ownership", incoming: false, method: ctx.input.method, occurred_at: E.orElse(ctx.input.occurred_at, ctx.now),
        quantity: ctx.payout.quantity, unit: null, currency: ctx.account.currency_code, currency_code: ctx.account.currency_code, is_refund: ctx.payout.reason === "refund", allocated: E.round(ctx.payout.quantity, 2, "half_even"), source_ref: ctx.input.source_ref,
        shift_code: "", confirmed_by: "", account_code: ctx.account.resource_code, card_code: "", shipment_code: "", paired_code: "", closed_code: "", is_fee: false, may_be_debt: false, order_code: "", claim_code: ctx.payout.pays_code, is_reversal: false, reverses_code: "", reversed: false, recorded_by: ctx.actor.id,
      },
    },
  }),
})

export const payBillAtTill = Norn.action(business, {
  id: "pay_bill_at_till",
  pins: { payout: Payout, invoice: Invoice, shift: TillShift, account: CashAccount, provider: Party, receiver: Party },
  produces: { payment: Payment, allocation: Allocation },
  input: { code: Key },
  refusal: [MissingValue, PayoutNotOpen, ShiftNotOpen, NotTheCashier, PayoutMismatch, NotUsable, MoreThanOpen, NotEnoughMoney],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0, MissingValue),
      Norn.refuseIf(ctx.payout.status !== "promised", PayoutNotOpen),
      Norn.refuseIf(ctx.shift.status !== "open", ShiftNotOpen),
      Norn.refuseIf(ctx.shift.cashier !== ctx.actor.id, NotTheCashier),
      Norn.refuseIf(ctx.shift.account_code !== ctx.payout.account_code || ctx.account.resource_code !== ctx.payout.account_code || !ctx.receiver.active || ctx.provider.code !== ctx.payout.provider.code || ctx.receiver.code !== ctx.payout.receiver.code, PayoutMismatch),
      Norn.refuseIf((ctx.payout.reason !== "bill" && ctx.payout.reason !== "refund") || (ctx.payout.reason === "refund") !== (ctx.invoice.kind === "credit_note") || ctx.payout.pays_code !== ctx.invoice.code ||
        ctx.invoice.debtor.code !== ctx.payout.provider.code || ctx.invoice.creditor.code !== ctx.payout.receiver.code || ctx.invoice.currency_code !== ctx.payout.currency_code, PayoutMismatch),
      Norn.refuseIf(ctx.invoice.status !== "issued", NotUsable),
      Norn.refuseIf(ctx.invoice.settled_amount + ctx.payout.quantity > ctx.invoice.amount, MoreThanOpen),
      Norn.refuseIf(Norn.declassify(ctx.shift.expected < ctx.payout.quantity, "business.blind_count", "till_has_enough"), NotEnoughMoney),
    ],
    write: {
      invoice: { settled_amount: E.round(ctx.invoice.settled_amount + ctx.payout.quantity, 2, "half_even") },
      allocation: { kind: "payment", purpose: "settle", invoice: ctx.invoice, payment: ctx.payment, currency: ctx.payout.currency_code, code: ctx.input.code, amount: E.max(ctx.payout.quantity, E.dec("0.000001")), payment_code: ctx.input.code, run_code: "", slip_code: "", happened_at: ctx.now, released: false, recorded_by: ctx.actor.id, released_by: null, released_at: null },
      payout: { status: "fulfilled", payment_code: ctx.input.code },
      shift: { expected: E.max(E.round(ctx.shift.expected - ctx.payout.quantity, 2, "half_even"), E.dec("0.00")) },
      payment: {
        provider: ctx.provider, receiver: ctx.receiver, resource: ctx.account, code: ctx.input.code, action: "transfer_ownership", incoming: false, method: "cash", occurred_at: ctx.now,
        quantity: ctx.payout.quantity, unit: null, currency: ctx.account.currency_code, currency_code: ctx.account.currency_code, is_refund: ctx.payout.reason === "refund", allocated: E.round(ctx.payout.quantity, 2, "half_even"), source_ref: ctx.input.code,
        shift_code: ctx.shift.code, confirmed_by: "", account_code: ctx.account.resource_code, card_code: "", shipment_code: "", paired_code: "", closed_code: "", is_fee: false, may_be_debt: false, order_code: ctx.invoice.order_code, claim_code: ctx.payout.pays_code, is_reversal: false, reverses_code: "", reversed: false, recorded_by: ctx.actor.id,
      },
    },
  }),
})

export const moneyBackAtTill = Norn.action(business, {
  id: "money_back_at_till",
  pins: { payout: Payout, original: Payment, shift: TillShift, account: CashAccount, provider: Party, receiver: Party },
  produces: { payment: Payment, allocation: Allocation },
  input: { code: Key },
  refusal: [PaysAnotherOrder, MissingValue, PayoutNotOpen, ShiftNotOpen, NotTheCashier, NotPaired, PayoutMismatch, NotUsable, MoreThanOpen, NotEnoughMoney],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0, MissingValue),
      Norn.refuseIf(ctx.payout.status !== "promised", PayoutNotOpen),
      Norn.refuseIf(ctx.provider.keeps_books && ctx.receiver.keeps_books && ctx.original.paired_code === "", NotPaired),
      Norn.refuseIf(ctx.shift.status !== "open", ShiftNotOpen),
      Norn.refuseIf(ctx.shift.cashier !== ctx.actor.id, NotTheCashier),
      Norn.refuseIf(ctx.shift.account_code !== ctx.payout.account_code || ctx.account.resource_code !== ctx.payout.account_code || !ctx.receiver.active || ctx.provider.code !== ctx.payout.provider.code || ctx.receiver.code !== ctx.payout.receiver.code, PayoutMismatch),
      Norn.refuseIf(ctx.payout.reason !== "refund" || ctx.payout.pays_code !== ctx.original.code || ctx.original.provider.code !== ctx.payout.receiver.code || ctx.original.receiver.code !== ctx.payout.provider.code || ctx.original.currency_code !== ctx.payout.currency_code, PayoutMismatch),
      Norn.refuseIf(ctx.original.order_code !== "", PaysAnotherOrder),
      Norn.refuseIf(!ctx.original.incoming || ctx.original.is_refund || ctx.original.reversed || ctx.original.is_reversal || ctx.original.method === "stored_value", NotUsable),
      Norn.refuseIf(ctx.original.allocated + ctx.payout.quantity > ctx.original.quantity, MoreThanOpen),
      Norn.refuseIf(Norn.declassify(ctx.shift.expected < ctx.payout.quantity, "business.blind_count", "till_has_enough"), NotEnoughMoney),
    ],
    write: {
      original: { allocated: E.round(ctx.original.allocated + ctx.payout.quantity, 2, "half_even") },
      allocation: { kind: "refund", purpose: "refund", payment: ctx.original, refund: ctx.payment, currency: ctx.payout.currency_code, code: ctx.input.code, amount: E.max(ctx.payout.quantity, E.dec("0.000001")), payment_code: ctx.original.code, run_code: "", slip_code: "", happened_at: ctx.now, released: false, recorded_by: ctx.actor.id, released_by: null, released_at: null },
      payout: { status: "fulfilled", payment_code: ctx.input.code },
      shift: { expected: E.max(E.round(ctx.shift.expected - ctx.payout.quantity, 2, "half_even"), E.dec("0.00")) },
      payment: {
        provider: ctx.provider, receiver: ctx.receiver, resource: ctx.account, code: ctx.input.code, action: "transfer_ownership", incoming: false, method: "cash", occurred_at: ctx.now,
        quantity: ctx.payout.quantity, unit: null, currency: ctx.account.currency_code, currency_code: ctx.account.currency_code, is_refund: ctx.payout.reason === "refund", allocated: E.round(ctx.payout.quantity, 2, "half_even"), source_ref: ctx.input.code,
        shift_code: ctx.shift.code, confirmed_by: "", account_code: ctx.account.resource_code, card_code: "", shipment_code: "", paired_code: "", closed_code: "", is_fee: false, may_be_debt: false, order_code: "", claim_code: ctx.payout.pays_code, is_reversal: false, reverses_code: "", reversed: false, recorded_by: ctx.actor.id,
      },
    },
  }),
})

export const undoRefund = Norn.action(business, {
  id: "undo_refund",
  pins: { allocation: Allocation, payment: Payment, refund: Payment, account: CashAccount, provider: Party, receiver: Party },
  produces: { reversal: Payment },
  input: { code: Key, source_ref: T.text({ maxBytes: 160 }) },
  refusal: [BankConfirmed, MissingValue, Inactive, NotUsable, WrongParties, ShiftOpen, TooMuchMoney],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(ctx.refund.confirmed_by !== "", BankConfirmed),
      Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0 || E.len(E.trim(ctx.input.source_ref)) === 0, MissingValue),
      Norn.refuseIf(!ctx.account.active, Inactive),
      Norn.refuseIf(ctx.allocation.released || ctx.allocation.purpose !== "refund" || ctx.refund.incoming || ctx.refund.paired_code !== "" || ctx.refund.allocated !== ctx.allocation.amount, NotUsable),
      Norn.refuseIf(ctx.account.resource_code !== ctx.refund.account_code || ctx.refund.reversed || ctx.provider.code !== ctx.refund.provider.code || ctx.receiver.code !== ctx.refund.receiver.code, WrongParties),
      Norn.refuseIf(ctx.account.kind === "till", ShiftOpen),
      Norn.refuseIf(ctx.account.quantity + ctx.refund.quantity > E.dec("1000000000.000000"), TooMuchMoney),
    ],
    write: {
      allocation: { released: true, released_by: ctx.actor.id, released_at: ctx.now },
      payment: { allocated: E.max(E.round(ctx.payment.allocated - ctx.allocation.amount, 2, "half_even"), E.dec("0.00")) },
      refund: { allocated: E.dec("0.00"), reversed: true, closed_code: ctx.refund.code },
      account: { quantity: E.min(ctx.account.quantity + ctx.refund.quantity, E.dec("1000000000.000000")) },
      reversal: {
        provider: ctx.receiver, receiver: ctx.provider, resource: ctx.account, reverses: ctx.refund, code: ctx.input.code, action: "transfer_ownership", incoming: true, method: ctx.refund.method, occurred_at: ctx.now,
        quantity: ctx.refund.quantity, unit: null, currency: ctx.refund.currency, currency_code: ctx.refund.currency_code, is_refund: ctx.refund.is_refund, allocated: E.dec("0.00"), source_ref: ctx.input.source_ref,
        shift_code: "", confirmed_by: "", account_code: ctx.account.resource_code, card_code: "", shipment_code: "", paired_code: "", closed_code: "", is_fee: false, may_be_debt: false, order_code: "", claim_code: "", is_reversal: true, reverses_code: ctx.refund.code, reversed: false, recorded_by: ctx.actor.id,
      },
    },
  }),
})

export const undoRefundAtTill = Norn.action(business, {
  id: "undo_refund_at_till",
  pins: { allocation: Allocation, payment: Payment, refund: Payment, account: CashAccount, shift: TillShift, provider: Party, receiver: Party },
  produces: { reversal: Payment },
  input: { code: Key, source_ref: T.text({ maxBytes: 160 }) },
  refusal: [MissingValue, Inactive, NotUsable, WrongParties, ShiftNotOpen, TooMuchMoney],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0 || E.len(E.trim(ctx.input.source_ref)) === 0, MissingValue),
      Norn.refuseIf(!ctx.account.active, Inactive),
      Norn.refuseIf(ctx.allocation.released || ctx.allocation.purpose !== "refund" || ctx.refund.incoming || ctx.refund.paired_code !== "" || ctx.refund.allocated !== ctx.allocation.amount, NotUsable),
      Norn.refuseIf(ctx.account.resource_code !== ctx.refund.account_code || ctx.refund.reversed || ctx.provider.code !== ctx.refund.provider.code || ctx.receiver.code !== ctx.refund.receiver.code, WrongParties),
      Norn.refuseIf(ctx.shift.status !== "open" || ctx.shift.account_code !== ctx.refund.account_code, ShiftNotOpen),
      Norn.refuseIf(Norn.declassify(ctx.shift.expected + ctx.refund.quantity > E.dec("1000000000.00"), "business.blind_count", "till_limit"), TooMuchMoney),
    ],
    write: {
      allocation: { released: true, released_by: ctx.actor.id, released_at: ctx.now },
      payment: { allocated: E.max(E.round(ctx.payment.allocated - ctx.allocation.amount, 2, "half_even"), E.dec("0.00")) },
      refund: { allocated: E.dec("0.00"), reversed: true, closed_code: ctx.refund.code },
      shift: { expected: E.min(E.round(ctx.shift.expected + ctx.refund.quantity, 2, "half_even"), E.dec("10000000000.00")) },
      reversal: {
        provider: ctx.receiver, receiver: ctx.provider, resource: ctx.account, reverses: ctx.refund, code: ctx.input.code, action: "transfer_ownership", incoming: true, method: ctx.refund.method, occurred_at: ctx.now,
        quantity: ctx.refund.quantity, unit: null, currency: ctx.refund.currency, currency_code: ctx.refund.currency_code, is_refund: ctx.refund.is_refund, allocated: E.dec("0.00"), source_ref: ctx.input.source_ref,
        shift_code: ctx.shift.code, confirmed_by: "", account_code: ctx.account.resource_code, card_code: "", shipment_code: "", paired_code: "", closed_code: "", is_fee: false, may_be_debt: false, order_code: "", claim_code: "", is_reversal: true, reverses_code: ctx.refund.code, reversed: false, recorded_by: ctx.actor.id,
      },
    },
  }),
})

export const undoBillPayment = Norn.action(business, {
  id: "undo_bill_payment",
  pins: { allocation: Allocation, invoice: Invoice, payment: Payment, account: CashAccount, provider: Party, receiver: Party },
  produces: { reversal: Payment },
  input: { code: Key, source_ref: T.text({ maxBytes: 160 }) },
  refusal: [BankConfirmed, MissingValue, Inactive, NotUsable, CardsOut, WrongParties, ShiftOpen, TooMuchMoney],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(ctx.payment.confirmed_by !== "", BankConfirmed),
      Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0 || E.len(E.trim(ctx.input.source_ref)) === 0, MissingValue),
      Norn.refuseIf(!ctx.account.active, Inactive),
      Norn.refuseIf(ctx.allocation.released || ctx.allocation.purpose !== "settle" || ctx.allocation.payment_code !== ctx.payment.code || ctx.payment.incoming || ctx.payment.paired_code !== "" || ctx.payment.allocated !== ctx.allocation.amount || ctx.payment.method === "stored_value", NotUsable),
      Norn.refuseIf(ctx.invoice.settled_amount - ctx.allocation.amount < ctx.invoice.cards_value, CardsOut),
      Norn.refuseIf(ctx.account.resource_code !== ctx.payment.account_code || ctx.payment.reversed || ctx.provider.code !== ctx.payment.provider.code || ctx.receiver.code !== ctx.payment.receiver.code, WrongParties),
      Norn.refuseIf(ctx.account.kind === "till", ShiftOpen),
      Norn.refuseIf(ctx.account.quantity + ctx.payment.quantity > E.dec("1000000000.000000"), TooMuchMoney),
    ],
    write: {
      allocation: { released: true, released_by: ctx.actor.id, released_at: ctx.now },
      invoice: { settled_amount: E.max(E.round(ctx.invoice.settled_amount - ctx.allocation.amount, 2, "half_even"), E.dec("0.00")) },
      payment: { allocated: E.dec("0.00"), reversed: true, closed_code: ctx.payment.code },
      account: { quantity: E.min(ctx.account.quantity + ctx.payment.quantity, E.dec("1000000000.000000")) },
      reversal: {
        provider: ctx.receiver, receiver: ctx.provider, resource: ctx.account, reverses: ctx.payment, code: ctx.input.code, action: "transfer_ownership", incoming: true, method: ctx.payment.method, occurred_at: ctx.now,
        quantity: ctx.payment.quantity, unit: null, currency: ctx.payment.currency, currency_code: ctx.payment.currency_code, is_refund: ctx.payment.is_refund, allocated: E.dec("0.00"), source_ref: ctx.input.source_ref,
        shift_code: "", confirmed_by: "", account_code: ctx.account.resource_code, card_code: "", shipment_code: "", paired_code: "", closed_code: "", is_fee: false, may_be_debt: false, order_code: "", claim_code: "", is_reversal: true, reverses_code: ctx.payment.code, reversed: false, recorded_by: ctx.actor.id,
      },
    },
  }),
})

export const undoBillPaymentAtTill = Norn.action(business, {
  id: "undo_bill_payment_at_till",
  pins: { allocation: Allocation, invoice: Invoice, payment: Payment, account: CashAccount, shift: TillShift, provider: Party, receiver: Party },
  produces: { reversal: Payment },
  input: { code: Key, source_ref: T.text({ maxBytes: 160 }) },
  refusal: [MissingValue, Inactive, NotUsable, CardsOut, WrongParties, ShiftNotOpen, TooMuchMoney],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0 || E.len(E.trim(ctx.input.source_ref)) === 0, MissingValue),
      Norn.refuseIf(!ctx.account.active, Inactive),
      Norn.refuseIf(ctx.allocation.released || ctx.allocation.purpose !== "settle" || ctx.allocation.payment_code !== ctx.payment.code || ctx.payment.incoming || ctx.payment.paired_code !== "" || ctx.payment.allocated !== ctx.allocation.amount || ctx.payment.method === "stored_value", NotUsable),
      Norn.refuseIf(ctx.invoice.settled_amount - ctx.allocation.amount < ctx.invoice.cards_value, CardsOut),
      Norn.refuseIf(ctx.account.resource_code !== ctx.payment.account_code || ctx.payment.reversed || ctx.provider.code !== ctx.payment.provider.code || ctx.receiver.code !== ctx.payment.receiver.code, WrongParties),
      Norn.refuseIf(ctx.shift.status !== "open" || ctx.shift.account_code !== ctx.payment.account_code, ShiftNotOpen),
      Norn.refuseIf(Norn.declassify(ctx.shift.expected + ctx.payment.quantity > E.dec("1000000000.00"), "business.blind_count", "till_limit"), TooMuchMoney),
    ],
    write: {
      allocation: { released: true, released_by: ctx.actor.id, released_at: ctx.now },
      invoice: { settled_amount: E.max(E.round(ctx.invoice.settled_amount - ctx.allocation.amount, 2, "half_even"), E.dec("0.00")) },
      payment: { allocated: E.dec("0.00"), reversed: true, closed_code: ctx.payment.code },
      shift: { expected: E.min(E.round(ctx.shift.expected + ctx.payment.quantity, 2, "half_even"), E.dec("10000000000.00")) },
      reversal: {
        provider: ctx.receiver, receiver: ctx.provider, resource: ctx.account, reverses: ctx.payment, code: ctx.input.code, action: "transfer_ownership", incoming: true, method: ctx.payment.method, occurred_at: ctx.now,
        quantity: ctx.payment.quantity, unit: null, currency: ctx.payment.currency, currency_code: ctx.payment.currency_code, is_refund: ctx.payment.is_refund, allocated: E.dec("0.00"), source_ref: ctx.input.source_ref,
        shift_code: ctx.shift.code, confirmed_by: "", account_code: ctx.account.resource_code, card_code: "", shipment_code: "", paired_code: "", closed_code: "", is_fee: false, may_be_debt: false, order_code: "", claim_code: "", is_reversal: true, reverses_code: ctx.payment.code, reversed: false, recorded_by: ctx.actor.id,
      },
    },
  }),
})
