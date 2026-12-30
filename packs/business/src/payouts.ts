import { E, Norn, T } from "@norn/authoring/v2"
import { Actor, business, Code, Inactive, Key, MissingValue, Moment, Quantity, Unit } from "./base.ts"
import { CashAccount, NotEnoughMoney, Payment } from "./cash.ts"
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
      Norn.refuseIf(!ctx.receiver.active || !ctx.account.active, Inactive),
      Norn.refuseIf(ctx.account.owner.code !== ctx.provider.code || ctx.provider.code === ctx.receiver.code || ctx.account.kind === "till" || ctx.account.kind === "stored_value", PayoutMismatch),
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
  input: { code: Key, method: T.enum(["cash", "transfer", "wallet", "cheque"]), source_ref: T.text({ maxBytes: 160 }) },
  refusal: [MissingValue, PayoutNotOpen, PayoutMismatch, NotEnoughMoney],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0 || E.len(E.trim(ctx.input.source_ref)) === 0, MissingValue),
      Norn.refuseIf(ctx.payout.status !== "promised", PayoutNotOpen),
      Norn.refuseIf(ctx.account.resource_code !== ctx.payout.account_code || !ctx.account.active || !ctx.receiver.active || ctx.provider.code !== ctx.payout.provider.code || ctx.receiver.code !== ctx.payout.receiver.code, PayoutMismatch),
      Norn.refuseIf(ctx.account.quantity < ctx.payout.quantity, NotEnoughMoney),
    ],
    write: {
      payout: { status: "fulfilled", payment_code: ctx.input.code },
      account: { quantity: E.max(ctx.account.quantity - ctx.payout.quantity, E.dec("0.000000")) },
      payment: {
        provider: ctx.provider, receiver: ctx.receiver, resource: ctx.account, code: ctx.input.code, action: "transfer_ownership", incoming: false, method: ctx.input.method, occurred_at: ctx.now,
        quantity: ctx.payout.quantity, unit: null, currency: ctx.account.currency_code, currency_code: ctx.account.currency_code, is_refund: ctx.payout.reason === "refund", allocated: E.dec("0.00"), source_ref: ctx.input.source_ref,
        shift_code: "", confirmed_by: "", account_code: ctx.account.resource_code, card_code: "", shipment_code: "", is_reversal: false, reverses_code: "", reversed: false, recorded_by: ctx.actor.id,
      },
    },
  }),
})
