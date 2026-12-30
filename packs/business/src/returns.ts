import { E, Norn, T } from "@norn/authoring/v2"
import { Actor, business, Code, Key, MissingValue, Moment, Moved, Quantity, Unit } from "./base.ts"
import { Invoice, InvoiceLine, MoreThanAgreed, NotADraft, OwnInvoice, WrongDocument } from "./invoices.ts"
import { LineMismatch, Order, OrderLine, OrderStarted } from "./orders.ts"
import { Party } from "./parties.ts"
import { CostTooHigh, maxCost, maxQuantity, Movement, NotEnoughStock, smallest, Stock, StockFull, whole, zero } from "./stock.ts"

const ReturnMoney = T.decimal({
  scale: 2, lo: "0.00", hi: "10000000000.00",
  currencySource: { property: "currency_code" }, additivity: { kind: "additive" },
})
const Why = T.enum(["unwanted", "damaged", "faulty", "wrong_item", "late", "not_delivered"])
const Wanted = T.enum(["refund", "credit", "replacement"])
const Condition = T.enum(["unseen", "good", "damaged"])

export const Return = Norn.object(business, {
  name: "Return",
  implements: ["core.Commitment"],
  distinctFrom: [{ target: "business.Order", reason: "Goods that go back on an order already delivered." }],
  properties: {
    code: Code,
    kind: T.enum(["sale", "purchase"]),
    order_code: Key,
    line_code: Key,
    item_code: Key,
    reason: Why,
    wanted: Wanted,
    condition: Condition,
    due_at: Moment,
    quantity: Quantity,
    accepted: T.decimal({ scale: 6, lo: "0.000000", hi: "1000000000.000000" }),
    unit: T.option(Unit),
    currency: T.named("core.code", T.currency()),
    currency_code: T.currency(),
    amount: ReturnMoney,
    buyer_holds: T.bool(),
    settled_by: Key,
    requested_by: Actor,
    approved_by: T.option(Actor),
    closing_reason: T.text({ maxBytes: 240 }),
  },
  links: { provider: T.link(Party, "one"), receiver: T.link(Party, "one"), order: T.link(Order, "one"), line: T.link(OrderLine, "one") },
  unique: [["code"]],
  invariants: {
    same_currency: row => row.currency === row.currency_code,
    not_over_accepted: row => row.accepted <= row.quantity,
  },
  lifecycle: {
    states: ["requested", "promised", "fulfilled", "cancelled", "breached"], initial: "requested",
    endings: { fulfilled: "completed", cancelled: "cancelled", breached: "breached_visible" },
  },
})

export const NotReturnable = Norn.refusal(business, { code: "not_returnable", status: "precondition", message: "This is more than was delivered and not yet returned." })
export const ReturnNotOpen = Norn.refusal(business, { code: "return_not_open", status: "conflict", message: "This return is not in a state that allows this." })
export const OwnReturn = Norn.refusal(business, { code: "own_return", status: "permission", message: "Someone else has to approve the return you entered." })
export const BuyerHolds = Norn.refusal(business, { code: "buyer_holds", status: "precondition", message: "The goods are still in the buyer's stock. The buyer has to give them back first." })
export const WrongShelf = Norn.refusal(business, { code: "wrong_shelf", status: "precondition", message: "Damaged goods go to blocked stock, good ones to stock that is not blocked." })

export const requestReturn = Norn.action(business, {
  id: "request_return",
  pins: { line: OrderLine, order: Order, provider: Party, receiver: Party },
  produces: { goods_return: Return },
  input: { code: Key, quantity: Moved, reason: Why, wanted: Wanted, amount: T.decimal({ scale: 2, lo: "0.00", hi: "10000000000.00" }), due_at: T.instant() },
  refusal: [MissingValue, LineMismatch, NotReturnable],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(E.eq(E.len(E.trim(ctx.input.code)), 0) || ctx.input.due_at <= ctx.now, MissingValue),
      Norn.refuseIf(ctx.line.document.code !== ctx.order.code || ctx.provider.code !== ctx.order.receiver.code || ctx.receiver.code !== ctx.order.provider.code, LineMismatch),
      Norn.refuseIf(ctx.line.returned + ctx.input.quantity > ctx.line.delivered ||
        ctx.input.amount > E.min(E.round(ctx.line.unit_price * ctx.input.quantity, 2, "half_even"), ctx.line.amount) - E.div(E.min(E.round(ctx.line.unit_price * ctx.input.quantity, 2, "half_even"), ctx.line.amount) * ctx.order.discount_bps, 10000, { scale: 2, rounding: "half_even" }), NotReturnable),
    ],
    write: {
      line: { returned: ctx.line.returned + ctx.input.quantity },
      goods_return: {
        provider: ctx.provider, receiver: ctx.receiver, order: ctx.order, line: ctx.line, code: ctx.input.code, kind: ctx.order.kind, order_code: ctx.order.code,
        line_code: ctx.line.row_id, item_code: ctx.line.item_code, reason: ctx.input.reason, wanted: ctx.input.wanted, condition: "unseen", due_at: ctx.input.due_at,
        quantity: ctx.input.quantity, accepted: zero, unit: null, currency: ctx.order.currency_code, currency_code: ctx.order.currency_code, amount: ctx.input.amount,
        buyer_holds: ctx.line.arrived > zero && ctx.line.returned + ctx.input.quantity > ctx.line.delivered - ctx.line.arrived, settled_by: "", requested_by: ctx.actor.id, approved_by: null, closing_reason: "", status: "requested",
      },
    },
  }),
})

export const approveReturn = Norn.action(business, {
  id: "approve_return",
  pins: { goods_return: Return },
  refusal: [ReturnNotOpen, OwnReturn],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(ctx.goods_return.status !== "requested", ReturnNotOpen),
      Norn.refuseIf(ctx.goods_return.requested_by === ctx.actor.id, OwnReturn),
    ],
    write: { goods_return: { status: "promised", approved_by: ctx.actor.id } },
  }),
})

export const receiveReturn = Norn.action(business, {
  id: "receive_return",
  pins: { goods_return: Return, line: OrderLine, original: Movement, stock: Stock, provider: Party, receiver: Party },
  produces: { movement: Movement },
  input: { code: Key, quantity: Moved, condition: T.enum(["good", "damaged"]) },
  refusal: [MissingValue, ReturnNotOpen, BuyerHolds, LineMismatch, NotReturnable, WrongShelf, StockFull, CostTooHigh],
  decide: ctx => {
    const back = E.if(ctx.original.returned + ctx.input.quantity === ctx.original.quantity, E.max(ctx.original.moved_cost - ctx.original.returned_cost, zero), E.min(E.max(ctx.original.moved_cost - ctx.original.returned_cost, zero), E.round(ctx.original.moved_cost * E.min(E.div(ctx.input.quantity, E.max(ctx.original.quantity, smallest), { scale: 12, rounding: "half_even" }), whole), 6, "half_even")))
    return {
      refuse: [
        Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0, MissingValue),
        Norn.refuseIf(ctx.goods_return.status !== "promised" || ctx.goods_return.kind !== "sale", ReturnNotOpen),
        Norn.refuseIf(ctx.goods_return.buyer_holds, BuyerHolds),
        Norn.refuseIf(ctx.line.row_id !== ctx.goods_return.line_code || ctx.original.line_code !== ctx.line.row_id || ctx.original.order_code !== ctx.goods_return.order_code || ctx.original.is_reversal || ctx.original.item_code !== ctx.goods_return.item_code ||
          ctx.original.incoming || ctx.original.reversed || ctx.stock.item.code !== ctx.goods_return.item_code || ctx.stock.owner.code !== ctx.receiver.code ||
          ctx.stock.cost_currency !== ctx.original.cost_currency || ctx.provider.code !== ctx.goods_return.provider.code || ctx.receiver.code !== ctx.goods_return.receiver.code, LineMismatch),
        Norn.refuseIf(ctx.input.quantity > ctx.goods_return.quantity || ctx.original.returned + ctx.input.quantity > ctx.original.quantity, NotReturnable),
        Norn.refuseIf(ctx.stock.blocked !== (ctx.input.condition === "damaged"), WrongShelf),
        Norn.refuseIf(ctx.stock.quantity + ctx.input.quantity > maxQuantity, StockFull),
        Norn.refuseIf(Norn.declassify(ctx.stock.stock_cost + back > maxCost, "business.cost", "stock_cost_limit"), CostTooHigh),
      ],
      write: {
        goods_return: { status: "fulfilled", accepted: ctx.input.quantity, condition: ctx.input.condition },
        original: { returned: E.min(ctx.original.returned + ctx.input.quantity, ctx.original.quantity), returned_cost: E.min(ctx.original.returned_cost + back, maxCost) },
        line: { returned: E.max(ctx.line.returned - (ctx.goods_return.quantity - ctx.input.quantity), zero) },
        stock: { quantity: E.min(ctx.stock.quantity + ctx.input.quantity, maxQuantity), stock_cost: E.min(ctx.stock.stock_cost + back, maxCost) },
        movement: {
          provider: ctx.provider, receiver: ctx.receiver, resource: ctx.stock, code: ctx.input.code, action: "transfer_ownership", reason: "customer_return",
          incoming: true, occurred_at: ctx.now, quantity: ctx.input.quantity, unit: ctx.stock.unit, currency: null, moved_cost: back, cost_currency: ctx.stock.cost_currency,
          owner_code: ctx.stock.owner.code, item_code: ctx.stock.item.code, is_reversal: false, reverses_code: "", reversed: false, returned: zero, returned_cost: zero, production_code: "", weight: zero, order_code: ctx.goods_return.order_code, line_code: ctx.goods_return.line_code, shipment_code: "", recorded_by: ctx.actor.id,
        },
      },
    }
  },
})

export const giveBackSale = Norn.action(business, {
  id: "give_back_sale",
  pins: { goods_return: Return, line: OrderLine, stock: Stock, provider: Party, receiver: Party },
  produces: { movement: Movement },
  input: { code: Key },
  refusal: [MissingValue, ReturnNotOpen, LineMismatch, NotEnoughStock],
  decide: ctx => {
    const back = E.min(ctx.goods_return.quantity, ctx.line.arrived)
    const taken = E.if(back >= ctx.stock.quantity, ctx.stock.stock_cost,
      E.min(ctx.stock.stock_cost, E.round(ctx.stock.stock_cost * E.min(E.div(back, E.max(ctx.stock.quantity, smallest), { scale: 12, rounding: "half_even" }), whole), 6, "half_even")))
    return {
      refuse: [
        Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0, MissingValue),
        Norn.refuseIf(ctx.goods_return.status !== "promised" || !ctx.goods_return.buyer_holds, ReturnNotOpen),
        Norn.refuseIf(ctx.line.row_id !== ctx.goods_return.line_code || ctx.stock.item.code !== ctx.goods_return.item_code || ctx.stock.owner.code !== ctx.provider.code ||
          ctx.provider.code !== ctx.goods_return.provider.code || ctx.receiver.code !== ctx.goods_return.receiver.code, LineMismatch),
        Norn.refuseIf(back === zero || ctx.stock.quantity - ctx.stock.held < back, NotEnoughStock),
      ],
      write: {
        goods_return: { buyer_holds: false },
        line: { arrived: E.max(ctx.line.arrived - back, zero) },
        stock: { quantity: E.max(ctx.stock.quantity - back, zero), stock_cost: E.max(ctx.stock.stock_cost - taken, zero) },
        movement: {
          provider: ctx.provider, receiver: ctx.receiver, resource: ctx.stock, code: ctx.input.code, action: "transfer_ownership", reason: "supplier_return",
          incoming: false, occurred_at: ctx.now, quantity: E.max(back, smallest), unit: ctx.stock.unit, currency: null, moved_cost: taken, cost_currency: ctx.stock.cost_currency,
          owner_code: ctx.stock.owner.code, item_code: ctx.stock.item.code, is_reversal: false, reverses_code: "", reversed: false, returned: zero, returned_cost: zero, production_code: "", weight: zero, order_code: ctx.goods_return.order_code, line_code: ctx.goods_return.line_code, shipment_code: "", recorded_by: ctx.actor.id,
        },
      },
    }
  },
})

export const sendReturn = Norn.action(business, {
  id: "send_return",
  pins: { goods_return: Return, line: OrderLine, stock: Stock, provider: Party, receiver: Party },
  produces: { movement: Movement },
  input: { code: Key, quantity: Moved },
  refusal: [MissingValue, ReturnNotOpen, LineMismatch, NotReturnable, NotEnoughStock],
  decide: ctx => {
    const taken = E.if(ctx.input.quantity >= ctx.stock.quantity, ctx.stock.stock_cost,
      E.min(ctx.stock.stock_cost, E.round(ctx.stock.stock_cost * E.min(E.div(ctx.input.quantity, E.max(ctx.stock.quantity, smallest), { scale: 12, rounding: "half_even" }), whole), 6, "half_even")))
    return {
      refuse: [
        Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0, MissingValue),
        Norn.refuseIf(ctx.goods_return.status !== "promised" || ctx.goods_return.kind !== "purchase", ReturnNotOpen),
        Norn.refuseIf(ctx.line.row_id !== ctx.goods_return.line_code || ctx.stock.item.code !== ctx.goods_return.item_code || ctx.stock.owner.code !== ctx.provider.code ||
          ctx.provider.code !== ctx.goods_return.provider.code || ctx.receiver.code !== ctx.goods_return.receiver.code, LineMismatch),
        Norn.refuseIf(ctx.input.quantity > ctx.goods_return.quantity, NotReturnable),
        Norn.refuseIf(ctx.stock.quantity - ctx.stock.held < ctx.input.quantity, NotEnoughStock),
      ],
      write: {
        goods_return: { status: "fulfilled", accepted: ctx.input.quantity, condition: ctx.stock.blocked ? "damaged" : "good" },
        line: { returned: E.max(ctx.line.returned - (ctx.goods_return.quantity - ctx.input.quantity), zero) },
        stock: { quantity: E.max(ctx.stock.quantity - ctx.input.quantity, zero), stock_cost: E.max(ctx.stock.stock_cost - taken, zero) },
        movement: {
          provider: ctx.provider, receiver: ctx.receiver, resource: ctx.stock, code: ctx.input.code, action: "transfer_ownership", reason: "supplier_return",
          incoming: false, occurred_at: ctx.now, quantity: ctx.input.quantity, unit: ctx.stock.unit, currency: null, moved_cost: taken, cost_currency: ctx.stock.cost_currency,
          owner_code: ctx.stock.owner.code, item_code: ctx.stock.item.code, is_reversal: false, reverses_code: "", reversed: false, returned: zero, returned_cost: zero, production_code: "", weight: zero, order_code: ctx.goods_return.order_code, line_code: ctx.goods_return.line_code, shipment_code: "", recorded_by: ctx.actor.id,
        },
      },
    }
  },
})

export const cancelReturn = Norn.action(business, {
  id: "cancel_return",
  pins: { goods_return: Return, line: OrderLine },
  input: { reason: T.text({ maxBytes: 240 }) },
  refusal: [MissingValue, ReturnNotOpen, OwnReturn, LineMismatch],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(E.eq(E.len(E.trim(ctx.input.reason)), 0), MissingValue),
      Norn.refuseIf(ctx.goods_return.status !== "requested" && ctx.goods_return.status !== "promised", ReturnNotOpen),
      Norn.refuseIf(ctx.goods_return.requested_by === ctx.actor.id, OwnReturn),
      Norn.refuseIf(ctx.line.row_id !== ctx.goods_return.line_code, LineMismatch),
    ],
    write: {
      goods_return: { status: "cancelled", closing_reason: ctx.input.reason },
      line: { returned: E.max(ctx.line.returned - ctx.goods_return.quantity, zero) },
    },
  }),
})

export const NotOverdue = Norn.refusal(business, { code: "not_overdue", status: "precondition", message: "The goods can still come back in time." })
export const expireReturn = Norn.action(business, {
  id: "expire_return",
  pins: { goods_return: Return, line: OrderLine },
  refusal: [ReturnNotOpen, LineMismatch, NotOverdue],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(ctx.goods_return.status !== "promised", ReturnNotOpen),
      Norn.refuseIf(ctx.line.row_id !== ctx.goods_return.line_code, LineMismatch),
      Norn.refuseIf(ctx.now <= ctx.goods_return.due_at, NotOverdue),
    ],
    write: {
      goods_return: { status: "breached", closing_reason: "The goods never came back." },
      line: { returned: E.max(ctx.line.returned - ctx.goods_return.quantity, zero) },
    },
  }),
})

export const AlreadySettled = Norn.refusal(business, { code: "already_settled", status: "conflict", message: "This return was already settled, or nothing came back yet." })
export const issueReturnCredit = Norn.action(business, {
  id: "issue_return_credit",
  pins: { billed_line: InvoiceLine, goods_return: Return, invoice: Invoice, original: Invoice },
  refusal: [NotADraft, OwnInvoice, WrongDocument, AlreadySettled, LineMismatch, NotReturnable, MoreThanAgreed],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(ctx.invoice.status !== "draft", NotADraft),
      Norn.refuseIf(ctx.invoice.prepared_by === ctx.actor.id, OwnInvoice),
      Norn.refuseIf(ctx.original.status !== "issued", WrongDocument),
      Norn.refuseIf(ctx.invoice.kind !== "credit_note" || ctx.original.kind !== "invoice" ||
        ctx.invoice.corrects_code !== ctx.original.code || ctx.invoice.issuer_code !== ctx.original.issuer_code || ctx.invoice.currency_code !== ctx.original.currency_code ||
        ctx.invoice.creditor.code !== ctx.original.debtor.code || ctx.invoice.debtor.code !== ctx.original.creditor.code, WrongDocument),
      Norn.refuseIf(ctx.goods_return.status !== "fulfilled" || ctx.goods_return.settled_by !== "" || ctx.goods_return.wanted === "replacement", AlreadySettled),
      Norn.refuseIf(ctx.invoice.creditor.code !== ctx.goods_return.provider.code || ctx.invoice.debtor.code !== ctx.goods_return.receiver.code || ctx.invoice.currency_code !== ctx.goods_return.currency_code ||
        ctx.invoice.returns_code !== ctx.goods_return.code || ctx.original.order_code !== ctx.goods_return.order_code || ctx.billed_line.document.code !== ctx.original.code || ctx.billed_line.document.issuer_code !== ctx.original.issuer_code ||
        ctx.billed_line.kind !== "item" || ctx.billed_line.item_code !== ctx.goods_return.item_code || ctx.invoice.tax_total !== E.div(ctx.invoice.net_total * ctx.billed_line.tax_rate_bps, 10000, { scale: 2, rounding: "half_even" }), LineMismatch),
      Norn.refuseIf(ctx.invoice.net_total * ctx.goods_return.quantity > ctx.goods_return.amount * ctx.goods_return.accepted || ctx.invoice.net_total > ctx.billed_line.amount || ctx.billed_line.returned + ctx.goods_return.accepted > ctx.billed_line.quantity, NotReturnable),
      Norn.refuseIf(ctx.original.credited_amount + ctx.original.cards_value + ctx.invoice.amount > ctx.original.amount || ctx.original.credited_tax + ctx.invoice.tax_total > ctx.original.tax_total || ctx.original.credited_amount + ctx.invoice.net_total > ctx.original.net_total + ctx.original.credited_tax, MoreThanAgreed),
    ],
    write: {
      billed_line: { returned: E.min(ctx.billed_line.returned + ctx.goods_return.accepted, maxQuantity) },
      invoice: { status: "issued", draft_code: "", issued_by: ctx.actor.id, corrects: ctx.original, tax_date: ctx.original.tax_date },
      original: { credited_amount: E.round(ctx.original.credited_amount + ctx.invoice.amount, 2, "half_even"), credited_tax: ctx.original.credited_tax + ctx.invoice.tax_total },
      goods_return: { settled_by: ctx.invoice.code },
    },
  }),
})

export const settleWithOrder = Norn.action(business, {
  id: "settle_with_order",
  pins: { replacement: Order, goods_return: Return },
  refusal: [AlreadySettled, LineMismatch, MoreThanAgreed],
  decide: ctx => {
    const value = E.div(ctx.goods_return.amount * ctx.goods_return.accepted, E.max(ctx.goods_return.quantity, smallest), { scale: 2, rounding: "half_even" })
    return {
    refuse: [
      Norn.refuseIf(ctx.goods_return.status !== "fulfilled" || ctx.goods_return.settled_by !== "" || ctx.goods_return.wanted !== "replacement" || ctx.replacement.settles_code !== "", AlreadySettled),
      Norn.refuseIf(ctx.replacement.kind !== ctx.goods_return.kind || ctx.replacement.code === ctx.goods_return.order_code || ctx.replacement.provider.code !== ctx.goods_return.receiver.code ||
        ctx.replacement.receiver.code !== ctx.goods_return.provider.code || ctx.replacement.currency_code !== ctx.goods_return.currency_code || (ctx.replacement.status !== "promised" && ctx.replacement.status !== "fulfilled"), LineMismatch),
      Norn.refuseIf(ctx.replacement.billed + value + E.div((ctx.replacement.total - ctx.replacement.cancelled_amount) * ctx.replacement.discount_bps, 10000, { scale: 2, rounding: "half_even" }) > ctx.replacement.total - ctx.replacement.cancelled_amount, MoreThanAgreed),
    ],
    write: { goods_return: { settled_by: ctx.replacement.code }, replacement: { settles_code: ctx.goods_return.code, covered: value } },
    }
  },
})

export const releaseReplacement = Norn.action(business, {
  id: "release_replacement",
  pins: { replacement: Order, goods_return: Return },
  refusal: [LineMismatch, OrderStarted],
  decide: ctx => ({
    refuse: [Norn.refuseIf(ctx.replacement.settles_code !== ctx.goods_return.code || ctx.goods_return.settled_by !== ctx.replacement.code, LineMismatch), Norn.refuseIf(ctx.replacement.started, OrderStarted)],
    write: { goods_return: { settled_by: "" }, replacement: { settles_code: "", covered: E.dec("0.00") } },
  }),
})
