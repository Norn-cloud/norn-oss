import { E, Norn, T } from "@norn/authoring/v2"
import { Actor, blindCount, business, Code, Inactive, Key, Label, MissingValue, Moment, Money, Name, NotYet, Quantity, Unit, Valuation, When } from "./base.ts"
import { Party, Place } from "./parties.ts"
import { maxQuantity } from "./stock.ts"

const noMoney = E.dec("0.00")
const most = E.dec("10000000000.00")
const till = E.dec("1000000000.00")
const Paid = T.decimal({ scale: 2, lo: "0.01", hi: "1000000000.00" })
const Difference = T.decimal({ scale: 2, lo: "-10000000000.00", hi: "10000000000.00" })
const CurrencyCode = T.named("core.code", T.currency())

export const CashAccount = Norn.object(business, {
  name: "CashAccount",
  implements: ["core.Resource"],
  properties: {
    resource_code: Code,
    display_name: Label,
    kind: T.enum(["till", "safe", "bank", "wallet", "provider", "stored_value"]),
    quantity: Quantity,
    unit: T.option(Unit),
    currency: T.option(CurrencyCode),
    currency_code: T.currency(),
    valuation_method: Valuation,
    current_shift: Key,
    active: T.bool(),
  },
  links: { owner: T.link(Party, "one"), place: T.link(Place, "optional") },
  unique: [["resource_code"]],
})

export const TillShift = Norn.object(business, {
  name: "TillShift",
  implements: ["core.Process"],
  properties: {
    code: Code,
    account_code: Key,
    cashier: Actor,
    opened_at: T.instant(),
    expected: T.protected(blindCount, Money),
    counted: T.protected(blindCount, Money),
    difference: T.protected(blindCount, Difference),
    accepted_by: T.option(Actor),
  },
  links: { account: T.link(CashAccount, "one") },
  unique: [["code"]],
  lifecycle: { states: ["open", "counted", "accepted"], initial: "open", endings: { accepted: "completed" } },
})

export const Payment = Norn.object(business, {
  name: "Payment",
  implements: ["core.ReversibleEvent"],
  properties: {
    code: Code,
    action: T.enum(["transfer_ownership", "transfer_custody", "consume", "produce"]),
    incoming: T.bool(),
    method: T.enum(["cash", "card", "transfer", "wallet", "cheque", "stored_value"]),
    occurred_at: Moment,
    quantity: Quantity,
    unit: T.option(Unit),
    currency: T.option(CurrencyCode),
    currency_code: T.currency(),
    is_refund: T.bool(),
    allocated: T.decimal({ scale: 2, lo: "0.00", hi: "10000000000.00" }),
    account_code: Key,
    source_ref: T.text({ maxBytes: 160 }),
    card_code: Key,
    shipment_code: Key,
    paired_code: Key,
    closed_code: Key,
    is_fee: T.bool(),
    may_be_debt: T.bool(),
    order_code: Key,
    claim_code: Key,
    shift_code: Key,
    confirmed_by: Key,
    is_reversal: T.bool(),
    reverses_code: Key,
    reversed: T.bool(),
    recorded_by: Actor,
  },
  links: {
    provider: T.link(Party, "one"), receiver: T.link(Party, "one"), resource: T.link(CashAccount, "one"),
    reverses: T.link("business.Payment", "optional"),
  },
  unique: [["code"], ["account_code", "source_ref", "closed_code"]],
  invariants: { not_overused: row => row.allocated <= row.quantity },
})

export const ShiftOpen = Norn.refusal(business, { code: "shift_open", status: "conflict", message: "A shift is open on this till. Record it on the shift." })
export const ShiftNotOpen = Norn.refusal(business, { code: "shift_not_open", status: "conflict", message: "This shift is not open." })
export const ShiftNotCounted = Norn.refusal(business, { code: "shift_not_counted", status: "conflict", message: "This shift has not been counted yet." })
export const NotTheCashier = Norn.refusal(business, { code: "not_the_cashier", status: "permission", message: "Only the cashier of this shift can do this." })
export const OwnShift = Norn.refusal(business, { code: "own_shift", status: "permission", message: "Someone else has to accept your count." })
export const NotATill = Norn.refusal(business, { code: "not_a_till", status: "precondition", message: "Only a till has shifts." })
export const NotEnoughMoney = Norn.refusal(business, { code: "not_enough_money", status: "precondition", message: "There is not enough money in this account." })
export const TooMuchMoney = Norn.refusal(business, { code: "too_much_money", status: "precondition", message: "This is more than one account can hold." })
export const AccountsDiffer = Norn.refusal(business, { code: "accounts_differ", status: "precondition", message: "Both accounts need the same owner and currency, and cannot be the same account." })
export const WrongParties = Norn.refusal(business, { code: "wrong_parties", status: "precondition", message: "One side of the payment has to own the account, and the other side has to be someone else." })
export const CardAccount = Norn.refusal(business, { code: "card_account", status: "precondition", message: "This account only tracks gift cards and store credit. No other money goes in or out." })
export const PaymentUsed = Norn.refusal(business, { code: "payment_used", status: "conflict", message: "This payment was reversed, still settles a claim, or is matched to a bank line, a shipment or the other company's payment." })

export const NotAPair = Norn.refusal(business, { code: "not_a_pair", status: "precondition", message: "These are not the two sides of one payment between two companies." })
export const NotPaired = Norn.refusal(business, { code: "not_paired", status: "precondition", message: "Both companies keep their books here. Pair the payment sent with the payment received, and use the received one." })

export const openCashAccount = Norn.action(business, {
  id: "open_cash_account",
  pins: { owner: Party },
  produces: { account: CashAccount },
  input: { code: Key, display_name: Name, kind: CashAccount.properties.kind, currency: T.currency() },
  refusal: [MissingValue, Inactive],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(E.or(E.eq(E.len(E.trim(ctx.input.code)), 0), E.eq(E.len(E.trim(ctx.input.display_name)), 0)), MissingValue),
      Norn.refuseIf(!ctx.owner.active, Inactive),
    ],
    write: { owner: { keeps_books: true }, account: {
      owner: ctx.owner, resource_code: ctx.input.code, display_name: ctx.input.display_name, kind: ctx.input.kind, quantity: E.dec("0.000000"),
      unit: null, currency: ctx.input.currency, currency_code: ctx.input.currency, valuation_method: null, current_shift: "", active: true,
    } },
  }),
})

export const openShift = Norn.action(business, {
  id: "open_shift",
  pins: { account: CashAccount },
  produces: { shift: TillShift },
  input: { code: Key },
  refusal: [MissingValue, Inactive, NotATill, ShiftOpen],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(E.eq(E.len(E.trim(ctx.input.code)), 0), MissingValue),
      Norn.refuseIf(!ctx.account.active, Inactive),
      Norn.refuseIf(ctx.account.kind !== "till", NotATill),
      Norn.refuseIf(ctx.account.current_shift !== "", ShiftOpen),
    ],
    write: {
      account: { current_shift: ctx.input.code },
      shift: {
        account: ctx.account, code: ctx.input.code, account_code: ctx.account.resource_code, cashier: ctx.actor.id, opened_at: ctx.now,
        expected: E.round(ctx.account.quantity, 2, "half_even"), counted: noMoney, difference: noMoney, accepted_by: null, status: "open",
      },
    },
  }),
})

export const payAtTill = Norn.action(business, {
  id: "pay_at_till",
  pins: { shift: TillShift, account: CashAccount, provider: Party, receiver: Party },
  produces: { payment: Payment },
  input: { code: Key, amount: Paid, is_refund: T.bool() },
  refusal: [MissingValue, Inactive, ShiftNotOpen, NotTheCashier, WrongParties, TooMuchMoney],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0, MissingValue),
      Norn.refuseIf(!ctx.provider.active || !ctx.receiver.active, Inactive),
      Norn.refuseIf(ctx.shift.status !== "open", ShiftNotOpen),
      Norn.refuseIf(ctx.shift.cashier !== ctx.actor.id, NotTheCashier),
      Norn.refuseIf(ctx.provider.code === ctx.receiver.code || ctx.receiver.code !== ctx.account.owner.code, WrongParties),
      Norn.refuseIf(Norn.declassify(ctx.shift.expected + ctx.input.amount > till, "business.blind_count", "till_limit"), TooMuchMoney),
    ],
    write: {
      shift: { expected: E.min(ctx.shift.expected + ctx.input.amount, most) },
      payment: {
        provider: ctx.provider, receiver: ctx.receiver, resource: ctx.account, code: ctx.input.code, action: "transfer_ownership", incoming: true,
        method: "cash", occurred_at: ctx.now, quantity: E.round(ctx.input.amount, 6, "half_even"), unit: null, currency: ctx.account.currency, currency_code: ctx.account.currency_code, is_refund: ctx.input.is_refund, allocated: noMoney,
        source_ref: ctx.input.code, shift_code: ctx.shift.code, confirmed_by: "", account_code: ctx.account.resource_code, card_code: "", shipment_code: "", paired_code: "", closed_code: "", is_fee: false, may_be_debt: true, order_code: "", claim_code: "", is_reversal: false, reverses_code: "", reversed: false, recorded_by: ctx.actor.id,
      },
    },
  }),
})

export const recordPayment = Norn.action(business, {
  id: "record_payment",
  pins: { account: CashAccount, provider: Party, receiver: Party },
  produces: { payment: Payment },
  input: { code: Key, amount: Paid, is_refund: T.bool(), method: T.enum(["cash", "card", "transfer", "wallet", "cheque"]), source_ref: T.text({ maxBytes: 160 }), occurred_at: When },
  refusal: [NotYet, Inactive, MissingValue, ShiftOpen, CardAccount, WrongParties, TooMuchMoney],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0, MissingValue),
      Norn.refuseIf(E.orElse(ctx.input.occurred_at, ctx.now) > ctx.now, NotYet),
      Norn.refuseIf(!ctx.account.active || !ctx.provider.active || !ctx.receiver.active, Inactive),
      Norn.refuseIf(E.eq(E.len(E.trim(ctx.input.source_ref)), 0), MissingValue),
      Norn.refuseIf(ctx.account.kind === "till", ShiftOpen),
      Norn.refuseIf(ctx.account.kind === "stored_value", CardAccount),
      Norn.refuseIf(ctx.provider.code === ctx.receiver.code || ctx.receiver.code !== ctx.account.owner.code, WrongParties),
      Norn.refuseIf(ctx.account.quantity + ctx.input.amount > maxQuantity, TooMuchMoney),
    ],
    write: {
      account: { quantity: E.min(ctx.account.quantity + ctx.input.amount, maxQuantity) },
      payment: {
        provider: ctx.provider, receiver: ctx.receiver, resource: ctx.account, code: ctx.input.code, action: "transfer_ownership", incoming: true,
        method: ctx.input.method, occurred_at: E.orElse(ctx.input.occurred_at, ctx.now), quantity: E.round(ctx.input.amount, 6, "half_even"), unit: null, currency: ctx.account.currency, currency_code: ctx.account.currency_code, is_refund: ctx.input.is_refund, allocated: noMoney,
        source_ref: ctx.input.source_ref, shift_code: "", confirmed_by: "", account_code: ctx.account.resource_code, card_code: "", shipment_code: "", paired_code: "", closed_code: "", is_fee: false, may_be_debt: true, order_code: "", claim_code: "", is_reversal: false, reverses_code: "", reversed: false, recorded_by: ctx.actor.id,
      },
    },
  }),
})

export const moveMoney = Norn.action(business, {
  id: "move_money",
  pins: { from: CashAccount, to: CashAccount, owner: Party },
  produces: { sent: Payment, received: Payment },
  input: { code: Key, received_code: Key, amount: Paid, source_ref: T.text({ maxBytes: 160 }), occurred_at: When },
  refusal: [NotYet, Inactive, MissingValue, ShiftOpen, CardAccount, AccountsDiffer, NotEnoughMoney, TooMuchMoney],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0 || E.len(E.trim(ctx.input.received_code)) === 0, MissingValue),
      Norn.refuseIf(E.orElse(ctx.input.occurred_at, ctx.now) > ctx.now, NotYet),
      Norn.refuseIf(!ctx.from.active || !ctx.to.active, Inactive),
      Norn.refuseIf(E.len(E.trim(ctx.input.source_ref)) === 0, MissingValue),
      Norn.refuseIf(ctx.from.current_shift !== "" || ctx.to.current_shift !== "", ShiftOpen),
      Norn.refuseIf(ctx.from.kind === "stored_value" || ctx.to.kind === "stored_value", CardAccount),
      Norn.refuseIf(ctx.from.resource_code === ctx.to.resource_code || ctx.from.owner.code !== ctx.owner.code || ctx.to.owner.code !== ctx.owner.code ||
        ctx.from.currency_code !== ctx.to.currency_code, AccountsDiffer),
      Norn.refuseIf(ctx.from.quantity < ctx.input.amount, NotEnoughMoney),
      Norn.refuseIf(ctx.to.quantity + ctx.input.amount > maxQuantity, TooMuchMoney),
    ],
    write: {
      from: { quantity: ctx.from.quantity - ctx.input.amount },
      to: { quantity: ctx.to.quantity + ctx.input.amount },
      sent: {
        provider: ctx.owner, receiver: ctx.owner, resource: ctx.from, code: ctx.input.code, action: "transfer_custody", incoming: false,
        method: "transfer", occurred_at: E.orElse(ctx.input.occurred_at, ctx.now), quantity: E.round(ctx.input.amount, 6, "half_even"), unit: null, currency: ctx.from.currency, currency_code: ctx.from.currency_code, is_refund: false, allocated: noMoney,
        account_code: ctx.from.resource_code, source_ref: ctx.input.source_ref, card_code: "", shipment_code: "", paired_code: "", closed_code: "", is_fee: false, may_be_debt: false, order_code: "", claim_code: "", shift_code: "", confirmed_by: "", is_reversal: false, reverses_code: "", reversed: false, recorded_by: ctx.actor.id,
      },
      received: {
        provider: ctx.owner, receiver: ctx.owner, resource: ctx.to, code: ctx.input.received_code, action: "transfer_custody", incoming: true,
        method: "transfer", occurred_at: E.orElse(ctx.input.occurred_at, ctx.now), quantity: E.round(ctx.input.amount, 6, "half_even"), unit: null, currency: ctx.to.currency, currency_code: ctx.to.currency_code, is_refund: false, allocated: noMoney,
        account_code: ctx.to.resource_code, source_ref: ctx.input.source_ref, card_code: "", shipment_code: "", paired_code: "", closed_code: "", is_fee: false, may_be_debt: false, order_code: "", claim_code: "", shift_code: "", confirmed_by: "", is_reversal: false, reverses_code: "", reversed: false, recorded_by: ctx.actor.id,
      },
    },
  }),
})

export const countTill = Norn.action(business, {
  id: "count_till",
  pins: { shift: TillShift },
  input: { counted: T.decimal({ scale: 2, lo: "0.00", hi: "1000000000.00" }) },
  refusal: [ShiftNotOpen, NotTheCashier],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(ctx.shift.status !== "open", ShiftNotOpen),
      Norn.refuseIf(ctx.shift.cashier !== ctx.actor.id, NotTheCashier),
    ],
    write: { shift: {
      status: "counted", counted: ctx.input.counted,
      difference: E.max(E.min(ctx.input.counted - ctx.shift.expected, most), E.dec("-10000000000.00")),
    } },
  }),
})

export const recountTill = Norn.action(business, {
  id: "recount_till",
  pins: { shift: TillShift },
  refusal: [ShiftNotCounted, OwnShift],
  decide: ctx => ({
    refuse: [Norn.refuseIf(ctx.shift.status !== "counted", ShiftNotCounted), Norn.refuseIf(ctx.shift.cashier === ctx.actor.id, OwnShift)],
    write: { shift: { status: "open", counted: noMoney, difference: noMoney } },
  }),
})

export const NotWhatWasCounted = Norn.refusal(business, { code: "not_what_was_counted", status: "conflict", message: "This is not the amount the cashier counted." })

export const acceptShift = Norn.action(business, {
  id: "accept_shift",
  pins: { shift: TillShift, account: CashAccount },
  input: { accepted: Money },
  refusal: [ShiftNotCounted, OwnShift, AccountsDiffer, NotWhatWasCounted],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(ctx.shift.status !== "counted", ShiftNotCounted),
      Norn.refuseIf(ctx.shift.cashier === ctx.actor.id, OwnShift),
      Norn.refuseIf(ctx.account.current_shift !== ctx.shift.code, AccountsDiffer),
      Norn.refuseIf(Norn.declassify(ctx.input.accepted !== ctx.shift.counted, "business.blind_count", "accepted_is_counted"), NotWhatWasCounted),
    ],
    write: {
      shift: { status: "accepted", accepted_by: ctx.actor.id },
      account: { quantity: E.round(ctx.input.accepted, 6, "half_even"), current_shift: "" },
    },
  }),
})

export const BankConfirmed = Norn.refusal(business, { code: "bank_confirmed", status: "conflict", message: "The bank has confirmed this payment. Take that match off first." })

export const reversePayment = Norn.action(business, {
  id: "reverse_payment",
  pins: { original: Payment, account: CashAccount, provider: Party, receiver: Party },
  produces: { reversal: Payment },
  input: { code: Key, source_ref: T.text({ maxBytes: 160 }) },
  refusal: [MissingValue, Inactive, PaymentUsed, ShiftOpen, CardAccount, NotEnoughMoney, TooMuchMoney],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(!ctx.account.active, Inactive),
      Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0, MissingValue),
      Norn.refuseIf(E.or(E.eq(E.len(E.trim(ctx.input.source_ref)), 0), E.or(E.eq(E.len(ctx.provider.code), 0), E.eq(E.len(ctx.receiver.code), 0))), MissingValue),
      Norn.refuseIf(ctx.original.reversed || ctx.original.is_reversal || ctx.original.allocated > noMoney || ctx.original.confirmed_by !== "" || ctx.original.shipment_code !== "" || ctx.original.paired_code !== "" || ctx.original.action !== "transfer_ownership", PaymentUsed),
      Norn.refuseIf(ctx.account.kind === "till", ShiftOpen),
      Norn.refuseIf(ctx.account.kind === "stored_value", CardAccount),
      Norn.refuseIf(ctx.original.incoming && ctx.account.quantity < ctx.original.quantity, NotEnoughMoney),
      Norn.refuseIf(!ctx.original.incoming && ctx.account.quantity + ctx.original.quantity > maxQuantity, TooMuchMoney),
    ],
    write: {
      original: { reversed: true, closed_code: ctx.original.code },
      account: { quantity: ctx.original.incoming ? ctx.account.quantity - ctx.original.quantity : ctx.account.quantity + ctx.original.quantity },
      reversal: {
        provider: ctx.receiver, receiver: ctx.provider, resource: ctx.account, reverses: ctx.original, code: ctx.input.code, action: "transfer_ownership",
        incoming: !ctx.original.incoming, method: ctx.original.method, occurred_at: ctx.now, quantity: ctx.original.quantity, unit: null, currency: ctx.original.currency, currency_code: ctx.original.currency_code,
        is_refund: ctx.original.is_refund, allocated: noMoney, source_ref: ctx.input.source_ref, shift_code: "", confirmed_by: "", account_code: ctx.account.resource_code, card_code: "", shipment_code: "", paired_code: "", closed_code: "", is_fee: false, may_be_debt: false, order_code: "", claim_code: "", is_reversal: true, reverses_code: ctx.original.code, reversed: false, recorded_by: ctx.actor.id,
      },
    },
  }),
})

export const MoneyLeft = Norn.refusal(business, { code: "money_left", status: "precondition", message: "Only an empty account without an open shift can be closed." })
export const closeCashAccount = Norn.action(business, {
  id: "close_cash_account",
  pins: { account: CashAccount },
  refusal: [Inactive, MoneyLeft],
  decide: ctx => ({
    refuse: [Norn.refuseIf(!ctx.account.active, Inactive), Norn.refuseIf(ctx.account.quantity > E.dec("0.000000") || ctx.account.current_shift !== "", MoneyLeft)],
    write: { account: { active: false } },
  }),
})

export const placeAccount = Norn.action(business, {
  id: "place_account",
  pins: { located_at: Place, account: CashAccount },
  refusal: [Inactive],
  decide: ctx => ({
    refuse: [Norn.refuseIf(!ctx.account.active || !ctx.located_at.active, Inactive)],
    write: { account: { place: ctx.located_at } },
  }),
})

export const pairPayments = Norn.action(business, {
  id: "pair_payments",
  pins: { sent: Payment, received: Payment },
  refusal: [PaymentUsed, NotAPair],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(ctx.sent.reversed || ctx.sent.is_reversal || ctx.received.reversed || ctx.received.is_reversal || (ctx.sent.claim_code === "" ? ctx.sent.allocated > noMoney : ctx.sent.allocated !== ctx.sent.quantity) || ctx.received.allocated > noMoney || ctx.sent.paired_code !== "" || ctx.received.paired_code !== "", PaymentUsed),
      Norn.refuseIf(ctx.sent.incoming || !ctx.received.incoming || ctx.sent.action !== "transfer_ownership" || ctx.received.action !== "transfer_ownership" || ctx.sent.provider.code !== ctx.received.provider.code || ctx.sent.receiver.code !== ctx.received.receiver.code ||
        ctx.sent.currency_code !== ctx.received.currency_code || ctx.sent.quantity !== ctx.received.quantity || ctx.sent.is_refund !== ctx.received.is_refund || ctx.sent.method === "stored_value" || ctx.received.method === "stored_value" ||
        (ctx.sent.claim_code !== "" && ctx.received.order_code !== "" && ctx.received.order_code !== ctx.sent.order_code), NotAPair),
    ],
    write: { sent: { paired_code: ctx.received.code, allocated: E.round(ctx.sent.quantity, 2, "half_even") }, received: { paired_code: ctx.sent.code, claim_code: ctx.sent.claim_code, may_be_debt: ctx.sent.may_be_debt, allocated: ctx.sent.claim_code === "" ? noMoney : E.round(ctx.sent.quantity, 2, "half_even") } },
  }),
})

export const unpairPayments = Norn.action(business, {
  id: "unpair_payments",
  pins: { sent: Payment, received: Payment },
  refusal: [PaymentUsed, NotAPair],
  decide: ctx => ({
    refuse: [Norn.refuseIf(ctx.sent.incoming || ctx.sent.paired_code !== ctx.received.code || ctx.received.paired_code !== ctx.sent.code, NotAPair), Norn.refuseIf(ctx.sent.claim_code === "" && ctx.received.allocated > noMoney, PaymentUsed)],
    write: { sent: { paired_code: "", allocated: ctx.sent.claim_code === "" ? noMoney : ctx.sent.allocated }, received: { paired_code: "", claim_code: "", allocated: noMoney } },
  }),
})
