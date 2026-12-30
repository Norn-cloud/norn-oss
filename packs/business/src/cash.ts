import { E, Norn, T } from "@norn/authoring/v2"
import { Actor, blindCount, business, Code, Inactive, Key, Label, MissingValue, Moment, Money, Name, Quantity, Unit, Valuation } from "./base.ts"
import { maxQuantity } from "./stock.ts"
import { Party, Place } from "./parties.ts"

const noMoney = E.dec("0.00")
const most = E.dec("10000000000.00")
const Paid = T.decimal({ scale: 2, lo: "0.01", hi: "10000000000.00" })
const Difference = T.decimal({ scale: 2, lo: "-10000000000.00", hi: "10000000000.00" })
const CurrencyCode = T.named("core.code", T.currency())

/** Where money is: a till, a safe, a bank account, a wallet or a payment provider that still owes a payout.
 *  A till holds the last balance somebody accepted. What an open shift should hold is on the shift, hidden from its cashier. */
export const CashAccount = Norn.object(business, {
  name: "CashAccount",
  implements: ["core.Resource"],
  properties: {
    resource_code: Code,
    display_name: Label,
    kind: T.enum(["till", "safe", "bank", "wallet", "provider"]),
    quantity: Quantity,
    unit: T.option(Unit),
    currency: T.option(CurrencyCode),
    valuation_method: Valuation,
    current_shift: Key,
    active: T.bool(),
  },
  links: { owner: T.link(Party, "one"), place: T.link(Place, "optional") },
  unique: [["resource_code"]],
})

/** One cashier at one till, from opening to an accepted count. */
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

/** Money that changed hands. Which claims it settles is a separate record. */
export const Payment = Norn.object(business, {
  name: "Payment",
  implements: ["core.ReversibleEvent"],
  properties: {
    code: Code,
    action: T.enum(["transfer_ownership", "transfer_custody", "consume", "produce"]),
    incoming: T.bool(),
    method: T.enum(["cash", "card", "transfer", "wallet", "cheque"]),
    occurred_at: Moment,
    quantity: Quantity,
    unit: T.option(Unit),
    currency: T.option(CurrencyCode),
    allocated: T.decimal({ scale: 2, lo: "0.00", hi: "10000000000.00" }),
    source_ref: T.text({ maxBytes: 160 }),
    shift_code: Key,
    is_reversal: T.bool(),
    reversed: T.bool(),
    recorded_by: Actor,
  },
  links: {
    provider: T.link(Party, "one"), receiver: T.link(Party, "one"), resource: T.link(CashAccount, "one"),
    reverses: T.link("business.Payment", "optional"),
  },
  unique: [["code"]],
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
export const PaymentUsed = Norn.refusal(business, { code: "payment_used", status: "conflict", message: "This payment was reversed or still settles a claim." })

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
    write: { account: {
      owner: ctx.owner, resource_code: ctx.input.code, display_name: ctx.input.display_name, kind: ctx.input.kind, quantity: E.dec("0.000000"),
      unit: null, currency: ctx.input.currency, valuation_method: null, current_shift: "", active: true,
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

/** Money in or out at the till of an open shift. The cashier never learns what the till should hold. */
export const payAtTill = Norn.action(business, {
  id: "pay_at_till",
  pins: { shift: TillShift, account: CashAccount, provider: Party, receiver: Party },
  produces: { payment: Payment },
  input: { code: Key, amount: Paid, incoming: T.bool() },
  refusal: [Inactive, ShiftNotOpen, NotTheCashier, WrongParties, NotEnoughMoney, TooMuchMoney],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(!ctx.provider.active || !ctx.receiver.active, Inactive),
      Norn.refuseIf(ctx.shift.status !== "open", ShiftNotOpen),
      Norn.refuseIf(ctx.shift.cashier !== ctx.actor.id, NotTheCashier),
      Norn.refuseIf(ctx.provider.code === ctx.receiver.code || (ctx.input.incoming ? ctx.receiver.code : ctx.provider.code) !== ctx.account.owner.code, WrongParties),
      Norn.refuseIf(Norn.declassify(!ctx.input.incoming && ctx.shift.expected < ctx.input.amount, "business.blind_count", "till_has_enough"), NotEnoughMoney),
      Norn.refuseIf(Norn.declassify(ctx.input.incoming && ctx.shift.expected + ctx.input.amount > most, "business.blind_count", "till_limit"), TooMuchMoney),
    ],
    write: {
      shift: { expected: ctx.input.incoming ? E.min(ctx.shift.expected + ctx.input.amount, most) : E.max(ctx.shift.expected - ctx.input.amount, noMoney) },
      payment: {
        provider: ctx.provider, receiver: ctx.receiver, resource: ctx.account, code: ctx.input.code, action: "transfer_ownership", incoming: ctx.input.incoming,
        method: "cash", occurred_at: ctx.now, quantity: E.round(ctx.input.amount, 6, "half_even"), unit: null, currency: ctx.account.currency, allocated: noMoney,
        source_ref: "", shift_code: ctx.shift.code, is_reversal: false, reversed: false, recorded_by: ctx.actor.id,
      },
    },
  }),
})

/** Money in or out of a bank, wallet, provider or safe, with the reference of its statement line or receipt. */
export const recordPayment = Norn.action(business, {
  id: "record_payment",
  pins: { account: CashAccount, provider: Party, receiver: Party },
  produces: { payment: Payment },
  input: { code: Key, amount: Paid, incoming: T.bool(), method: T.enum(["cash", "card", "transfer", "wallet", "cheque"]), source_ref: T.text({ maxBytes: 160 }) },
  refusal: [Inactive, MissingValue, ShiftOpen, WrongParties, NotEnoughMoney, TooMuchMoney],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(!ctx.account.active || !ctx.provider.active || !ctx.receiver.active, Inactive),
      Norn.refuseIf(E.eq(E.len(E.trim(ctx.input.source_ref)), 0), MissingValue),
      Norn.refuseIf(ctx.account.kind === "till", ShiftOpen),
      Norn.refuseIf(ctx.provider.code === ctx.receiver.code || (ctx.input.incoming ? ctx.receiver.code : ctx.provider.code) !== ctx.account.owner.code, WrongParties),
      Norn.refuseIf(!ctx.input.incoming && ctx.account.quantity < ctx.input.amount, NotEnoughMoney),
      Norn.refuseIf(ctx.input.incoming && ctx.account.quantity + ctx.input.amount > maxQuantity, TooMuchMoney),
    ],
    write: {
      account: { quantity: ctx.input.incoming ? ctx.account.quantity + ctx.input.amount : ctx.account.quantity - ctx.input.amount },
      payment: {
        provider: ctx.provider, receiver: ctx.receiver, resource: ctx.account, code: ctx.input.code, action: "transfer_ownership", incoming: ctx.input.incoming,
        method: ctx.input.method, occurred_at: ctx.now, quantity: E.round(ctx.input.amount, 6, "half_even"), unit: null, currency: ctx.account.currency, allocated: noMoney,
        source_ref: ctx.input.source_ref, shift_code: "", is_reversal: false, reversed: false, recorded_by: ctx.actor.id,
      },
    },
  }),
})

/** Moves money between two accounts of the same owner: till to safe, safe to bank, provider payout to bank. */
export const moveMoney = Norn.action(business, {
  id: "move_money",
  pins: { from: CashAccount, to: CashAccount },
  input: { amount: Paid },
  refusal: [Inactive, ShiftOpen, AccountsDiffer, NotEnoughMoney, TooMuchMoney],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(!ctx.from.active || !ctx.to.active, Inactive),
      Norn.refuseIf(ctx.from.current_shift !== "" || ctx.to.current_shift !== "", ShiftOpen),
      Norn.refuseIf(ctx.from.resource_code === ctx.to.resource_code || ctx.from.owner.code !== ctx.to.owner.code ||
        ctx.from.currency !== ctx.to.currency, AccountsDiffer),
      Norn.refuseIf(ctx.from.quantity < ctx.input.amount, NotEnoughMoney),
      Norn.refuseIf(ctx.to.quantity + ctx.input.amount > maxQuantity, TooMuchMoney),
    ],
    write: {
      from: { quantity: ctx.from.quantity - ctx.input.amount },
      to: { quantity: ctx.to.quantity + ctx.input.amount },
    },
  }),
})

/** The cashier says what is in the till. Any amount is accepted here; the difference is for the person who reviews it. */
export const countTill = Norn.action(business, {
  id: "count_till",
  pins: { shift: TillShift },
  input: { counted: Money },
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

export const NotWhatWasCounted = Norn.refusal(business, { code: "not_what_was_counted", status: "conflict", message: "This is not the amount the cashier counted." })

/** Somebody other than the cashier accepts the counted amount by naming it. From then on the till holds it. */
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

/** Takes a payment back exactly. A till payment goes back through the open shift of the same till. */
export const reversePayment = Norn.action(business, {
  id: "reverse_payment",
  pins: { original: Payment, account: CashAccount, provider: Party, receiver: Party },
  produces: { reversal: Payment },
  input: { code: Key, source_ref: T.text({ maxBytes: 160 }) },
  refusal: [MissingValue, PaymentUsed, ShiftOpen, NotEnoughMoney, TooMuchMoney],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(E.or(E.eq(E.len(E.trim(ctx.input.source_ref)), 0), E.or(E.eq(E.len(ctx.provider.code), 0), E.eq(E.len(ctx.receiver.code), 0))), MissingValue),
      Norn.refuseIf(ctx.original.reversed || ctx.original.is_reversal || ctx.original.allocated > noMoney, PaymentUsed),
      Norn.refuseIf(ctx.account.kind === "till", ShiftOpen),
      Norn.refuseIf(ctx.original.incoming && ctx.account.quantity < ctx.original.quantity, NotEnoughMoney),
      Norn.refuseIf(!ctx.original.incoming && ctx.account.quantity + ctx.original.quantity > maxQuantity, TooMuchMoney),
    ],
    write: {
      original: { reversed: true },
      account: { quantity: ctx.original.incoming ? ctx.account.quantity - ctx.original.quantity : ctx.account.quantity + ctx.original.quantity },
      reversal: {
        provider: ctx.receiver, receiver: ctx.provider, resource: ctx.account, reverses: ctx.original, code: ctx.input.code, action: "transfer_ownership",
        incoming: !ctx.original.incoming, method: ctx.original.method, occurred_at: ctx.now, quantity: ctx.original.quantity, unit: null, currency: ctx.original.currency,
        allocated: noMoney, source_ref: ctx.input.source_ref, shift_code: "", is_reversal: true, reversed: false, recorded_by: ctx.actor.id,
      },
    },
  }),
})
