import { E, Norn, T } from "@norn/authoring/v2"
import { Actor, business, Code, Inactive, Key, MissingValue, Moment, Moved, NotYet, Quantity, Unit, When } from "./base.ts"
import { Party } from "./parties.ts"
import { CostTooHigh, CostWouldRemain, HoldClosed, Item, maxCost, maxQuantity, Movement, NotEnoughStock, PlainCost, smallest, Stock, StockBlocked, StockFull, StockHold, UseASale, whole, zero } from "./stock.ts"

const OrderMoney = T.decimal({
  scale: 2, lo: "0.00", hi: "10000000000.00",
  currencySource: { property: "currency" }, additivity: { kind: "additive" },
})
const OrderTotal = T.decimal({
  scale: 2, lo: "0.00", hi: "10000000000.00",
  currencySource: { property: "currency_code" }, additivity: { kind: "additive" },
})
const UnitPrice = T.decimal({
  scale: 6, lo: "0.000000", hi: "10000000.000000",
  currencySource: { property: "currency" }, additivity: { kind: "non_additive" },
})
const LineQuantity = T.decimal({ scale: 6, lo: "0.000001", hi: "1000000000.000000" })
const ExchangeRate = T.decimal({ scale: 8, lo: "0.00000001", hi: "10000.00000000" })
const LineProgress = T.decimal({ scale: 6, lo: "0.000000", hi: "1000000000.000000" })

export const OrderLine = Norn.object(business, {
  name: "OrderLine",
  implements: ["canon.LineItem"],
  properties: {
    row_id: Key,
    position: T.int({ lo: 1, hi: 100 }),
    item_code: Key,
    quantity: LineQuantity,
    unit: T.text({ maxBytes: 32 }),
    unit_price: UnitPrice,
    currency: T.currency(),
    amount: OrderMoney,
    delivered: LineProgress,
    refused: LineProgress,
    cancelled: LineProgress,
    returned: LineProgress,
    arrived: LineProgress,
  },
  links: { document: T.link("business.Order", "one") },
  invariants: {
    amount_is_price_times_quantity: line => line.amount === E.round(line.unit_price * line.quantity, 2, "half_even"),
    not_over_delivered: line => line.delivered + line.cancelled <= line.quantity,
    not_over_returned: line => line.returned <= line.delivered,
    not_over_arrived: line => line.arrived <= line.delivered,
  },
})

export const Order = Norn.object(business, {
  name: "Order",
  implements: ["core.Commitment"],
  ownedRows: { lines: { of: OrderLine, max: 100 } },
  properties: {
    code: Code,
    kind: T.enum(["sale", "purchase"]),
    due_at: Moment,
    quantity: Quantity,
    unit: T.option(Unit),
    currency: T.named("core.code", T.currency()),
    currency_code: T.currency(),
    total: OrderTotal,
    billed: OrderTotal,
    cancelled_amount: OrderTotal,
    open_lines: T.int({ lo: 0, hi: 100 }),
    deliveries: T.int({ lo: 0, hi: 1000000000 }),
    promotion_code: Key,
    settles_code: Key,
    covered: OrderTotal,
    discount_bps: T.int({ lo: 0, hi: 10000 }),
    requested_by: Actor,
    promised_by: T.option(Actor),
    closing_reason: T.text({ maxBytes: 240 }),
  },
  links: { provider: T.link(Party, "one"), receiver: T.link(Party, "one") },
  unique: [["code"]],
  invariants: {
    one_currency: order => order.currency === order.currency_code,
    not_overbilled: order => order.billed + order.cancelled_amount <= order.total,
  },
  lifecycle: {
    states: ["requested", "promised", "fulfilled", "cancelled", "breached"], initial: "requested",
    endings: { fulfilled: "completed", cancelled: "cancelled", breached: "breached_visible" },
  },
})

export const LinesWrong = Norn.refusal(business, { code: "lines_wrong", status: "invalid", message: "The lines must share the order's currency, start undelivered and add up to its total." })
export const OrderNotOpen = Norn.refusal(business, { code: "order_not_open", status: "conflict", message: "This order is not in a state that allows this." })
export const OwnOrder = Norn.refusal(business, { code: "own_order", status: "permission", message: "Someone else has to approve or cancel the order you entered." })

export const requestOrder = Norn.action(business, {
  id: "request_order",
  pins: { provider: Party, receiver: Party },
  produces: { order: Order },
  ownedRows: { order: { lines: "lines" } },
  input: { code: Key, kind: Order.properties.kind, due_at: T.instant(), currency: T.currency(), total: T.decimal({ scale: 2, lo: "0.01", hi: "10000000000.00" }) },
  refusal: [MissingValue, Inactive, UseASale, LinesWrong],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(E.eq(E.len(E.trim(ctx.input.code)), 0), MissingValue),
      Norn.refuseIf(!ctx.provider.active || !ctx.receiver.active || ctx.provider.code === ctx.receiver.code, Inactive),
      Norn.refuseIf(ctx.input.kind === "purchase" && ctx.provider.keeps_books && ctx.receiver.keeps_books, UseASale),
      Norn.refuseIf(E.len(ctx.input.lines) === 0 ||
        E.fold(ctx.input.lines, false, (bad, line) => bad || line.currency !== ctx.input.currency || line.delivered + line.refused + line.cancelled + line.returned + line.arrived !== E.dec("0.000000")), LinesWrong),
      Norn.refuseIf(ctx.input.total !== E.fold(ctx.input.lines, E.dec("0.00"), (sum, line) => sum + line.amount), LinesWrong),
    ],
    write: { order: {
      provider: ctx.provider, receiver: ctx.receiver, code: ctx.input.code, kind: ctx.input.kind, due_at: ctx.input.due_at,
      quantity: E.round(ctx.input.total, 6, "half_even"), unit: null, currency: ctx.input.currency, currency_code: ctx.input.currency, total: ctx.input.total, billed: E.dec("0.00"), cancelled_amount: E.dec("0.00"), open_lines: E.len(ctx.input.lines), deliveries: 0, promotion_code: "", settles_code: "", covered: E.dec("0.00"), discount_bps: 0,
      requested_by: ctx.actor.id, promised_by: null, closing_reason: "", status: "requested",
    } },
  }),
})

export const promiseOrder = Norn.action(business, {
  id: "promise_order",
  pins: { order: Order },
  refusal: [OrderNotOpen, OwnOrder],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(ctx.order.status !== "requested", OrderNotOpen),
      Norn.refuseIf(ctx.order.requested_by === ctx.actor.id, OwnOrder),
    ],
    write: { order: { status: "promised", promised_by: ctx.actor.id } },
  }),
})

export const LineMismatch = Norn.refusal(business, { code: "line_mismatch", status: "precondition", message: "This line, stock and order do not belong together." })
export const AlreadyBilled = Norn.refusal(business, { code: "already_billed", status: "precondition", message: "This part was already billed. Issue a credit note first." })
export const MoreThanOrdered = Norn.refusal(business, { code: "more_than_ordered", status: "precondition", message: "This is more than is still open on the line." })

export const deliverSale = Norn.action(business, {
  id: "deliver_sale",
  pins: { line: OrderLine, order: Order, stock: Stock, provider: Party, receiver: Party },
  produces: { movement: Movement },
  input: { code: Key, quantity: Moved, happened_at: When },
  refusal: [MissingValue, NotYet, OrderNotOpen, LineMismatch, MoreThanOrdered, StockBlocked, NotEnoughStock],
  decide: ctx => {
    const taken = E.if(ctx.input.quantity >= ctx.stock.quantity, ctx.stock.stock_cost,
      E.min(ctx.stock.stock_cost, E.round(ctx.stock.stock_cost * E.min(E.div(ctx.input.quantity, E.max(ctx.stock.quantity, smallest), { scale: 12, rounding: "half_even" }), whole), 6, "half_even")))
    return {
      refuse: [
        Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0, MissingValue),
        Norn.refuseIf(E.orElse(ctx.input.happened_at, ctx.now) > ctx.now, NotYet),
        Norn.refuseIf(ctx.order.status !== "promised" || ctx.order.kind !== "sale", OrderNotOpen),
        Norn.refuseIf(ctx.line.document.code !== ctx.order.code || ctx.line.item_code !== ctx.stock.item.code || ctx.line.unit !== ctx.stock.item.unit ||
          ctx.provider.code !== ctx.order.provider.code || ctx.receiver.code !== ctx.order.receiver.code || ctx.stock.owner.code !== ctx.provider.code, LineMismatch),
        Norn.refuseIf(ctx.line.delivered + ctx.line.cancelled + ctx.input.quantity > ctx.line.quantity, MoreThanOrdered),
        Norn.refuseIf(ctx.stock.blocked, StockBlocked),
        Norn.refuseIf(ctx.stock.quantity - ctx.stock.held < ctx.input.quantity, NotEnoughStock),
      ],
      write: {
        line: { delivered: ctx.line.delivered + ctx.input.quantity },
        order: { deliveries: E.min(ctx.order.deliveries + 1, 1000000000), open_lines: ctx.line.delivered + ctx.line.cancelled + ctx.input.quantity === ctx.line.quantity ? E.max(ctx.order.open_lines - 1, 0) : ctx.order.open_lines },
        stock: { quantity: E.max(ctx.stock.quantity - ctx.input.quantity, zero), stock_cost: E.max(ctx.stock.stock_cost - taken, zero), last_change: ctx.input.code },
        movement: {
          provider: ctx.provider, receiver: ctx.receiver, resource: ctx.stock, fulfils: ctx.order, code: ctx.input.code, action: "transfer_ownership", reason: "sale",
          incoming: false, occurred_at: E.orElse(ctx.input.happened_at, ctx.now), quantity: ctx.input.quantity, unit: ctx.stock.unit, currency: null, moved_cost: taken,
          cost_currency: ctx.stock.cost_currency, owner_code: ctx.stock.owner.code, item_code: ctx.stock.item.code, is_reversal: false, reverses_code: "", reversed: false, returned: zero, returned_cost: zero, production_code: "", weight: zero, order_code: ctx.order.code, line_code: ctx.line.row_id, shipment_code: "", recorded_by: ctx.actor.id,
        },
      },
    }
  },
})

export const deliverHeld = Norn.action(business, {
  id: "deliver_held",
  pins: { hold: StockHold, line: OrderLine, order: Order, stock: Stock, provider: Party, receiver: Party },
  produces: { movement: Movement },
  input: { code: Key, happened_at: When },
  refusal: [MissingValue, NotYet, OrderNotOpen, LineMismatch, MoreThanOrdered, StockBlocked, HoldClosed, NotEnoughStock],
  decide: ctx => {
    const taken = E.if(ctx.hold.quantity >= ctx.stock.quantity, ctx.stock.stock_cost,
      E.min(ctx.stock.stock_cost, E.round(ctx.stock.stock_cost * E.min(E.div(ctx.hold.quantity, E.max(ctx.stock.quantity, smallest), { scale: 12, rounding: "half_even" }), whole), 6, "half_even")))
    return {
      refuse: [
        Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0, MissingValue),
        Norn.refuseIf(E.orElse(ctx.input.happened_at, ctx.now) > ctx.now, NotYet),
        Norn.refuseIf(ctx.order.status !== "promised" || ctx.order.kind !== "sale", OrderNotOpen),
        Norn.refuseIf(ctx.line.document.code !== ctx.order.code || ctx.line.item_code !== ctx.stock.item.code || ctx.line.unit !== ctx.stock.item.unit ||
          ctx.provider.code !== ctx.order.provider.code || ctx.receiver.code !== ctx.order.receiver.code || ctx.stock.owner.code !== ctx.provider.code || ctx.hold.holder.code !== ctx.receiver.code, LineMismatch),
        Norn.refuseIf(ctx.line.delivered + ctx.line.cancelled + ctx.hold.quantity > ctx.line.quantity, MoreThanOrdered),
        Norn.refuseIf(ctx.stock.blocked, StockBlocked),
        Norn.refuseIf(ctx.hold.status !== "open", HoldClosed),
        Norn.refuseIf(ctx.stock.held < ctx.hold.quantity || ctx.stock.quantity < ctx.hold.quantity, NotEnoughStock),
      ],
      write: {
        line: { delivered: ctx.line.delivered + ctx.hold.quantity },
        order: { deliveries: E.min(ctx.order.deliveries + 1, 1000000000), open_lines: ctx.line.delivered + ctx.line.cancelled + ctx.hold.quantity === ctx.line.quantity ? E.max(ctx.order.open_lines - 1, 0) : ctx.order.open_lines },
        hold: { status: "consumed" },
        stock: { held: E.max(ctx.stock.held - ctx.hold.quantity, zero), quantity: E.max(ctx.stock.quantity - ctx.hold.quantity, zero), stock_cost: E.max(ctx.stock.stock_cost - taken, zero), last_change: ctx.input.code },
        movement: {
          provider: ctx.provider, receiver: ctx.receiver, resource: ctx.stock, fulfils: ctx.order, code: ctx.input.code, action: "transfer_ownership", reason: "sale",
          incoming: false, occurred_at: E.orElse(ctx.input.happened_at, ctx.now), quantity: ctx.hold.quantity, unit: ctx.stock.unit, currency: null, moved_cost: taken,
          cost_currency: ctx.stock.cost_currency, owner_code: ctx.stock.owner.code, item_code: ctx.stock.item.code, is_reversal: false, reverses_code: "", reversed: false, returned: zero, returned_cost: zero, production_code: "", weight: zero, order_code: ctx.order.code, line_code: ctx.line.row_id, shipment_code: "", recorded_by: ctx.actor.id,
        },
      },
    }
  },
})

export const receivePurchase = Norn.action(business, {
  id: "receive_purchase",
  pins: { line: OrderLine, order: Order, stock: Stock, provider: Party, receiver: Party },
  produces: { movement: Movement },
  input: { code: Key, quantity: Moved, landed_cost: PlainCost, exchange_rate: ExchangeRate, happened_at: When },
  refusal: [MissingValue, NotYet, OrderNotOpen, UseASale, LineMismatch, MoreThanOrdered, StockBlocked, StockFull, CostTooHigh],
  decide: ctx => {
    const added = E.round(E.min(E.round(ctx.line.unit_price * ctx.input.quantity, 6, "half_even"), maxCost) * ctx.input.exchange_rate, 6, "half_even") + ctx.input.landed_cost
    return {
      refuse: [
        Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0, MissingValue),
        Norn.refuseIf(E.orElse(ctx.input.happened_at, ctx.now) > ctx.now, NotYet),
        Norn.refuseIf(ctx.order.status !== "promised" || ctx.order.kind !== "purchase", OrderNotOpen),
        Norn.refuseIf(ctx.provider.keeps_books && ctx.receiver.keeps_books, UseASale),
        Norn.refuseIf(ctx.line.document.code !== ctx.order.code || ctx.line.item_code !== ctx.stock.item.code || ctx.line.unit !== ctx.stock.item.unit ||
          (ctx.line.currency === ctx.stock.cost_currency && ctx.input.exchange_rate !== E.dec("1.00000000")) || ctx.provider.code !== ctx.order.provider.code || ctx.receiver.code !== ctx.order.receiver.code ||
          ctx.stock.owner.code !== ctx.receiver.code, LineMismatch),
        Norn.refuseIf(ctx.line.delivered + ctx.line.cancelled + ctx.input.quantity > ctx.line.quantity, MoreThanOrdered),
        Norn.refuseIf(ctx.stock.blocked, StockBlocked),
        Norn.refuseIf(ctx.stock.quantity + ctx.input.quantity > maxQuantity, StockFull),
        Norn.refuseIf(Norn.declassify(ctx.line.unit_price * ctx.input.quantity > maxCost || ctx.stock.stock_cost + added > maxCost, "business.cost", "stock_cost_limit"), CostTooHigh),
      ],
      write: {
        line: { delivered: ctx.line.delivered + ctx.input.quantity },
        order: { deliveries: E.min(ctx.order.deliveries + 1, 1000000000), open_lines: ctx.line.delivered + ctx.line.cancelled + ctx.input.quantity === ctx.line.quantity ? E.max(ctx.order.open_lines - 1, 0) : ctx.order.open_lines },
        stock: { quantity: E.min(ctx.stock.quantity + ctx.input.quantity, maxQuantity), stock_cost: E.min(ctx.stock.stock_cost + added, maxCost), last_change: ctx.input.code },
        movement: {
          provider: ctx.provider, receiver: ctx.receiver, resource: ctx.stock, fulfils: ctx.order, code: ctx.input.code, action: "transfer_ownership", reason: "purchase",
          incoming: true, occurred_at: E.orElse(ctx.input.happened_at, ctx.now), quantity: ctx.input.quantity, unit: ctx.stock.unit, currency: null, moved_cost: E.min(added, maxCost),
          cost_currency: ctx.stock.cost_currency, owner_code: ctx.stock.owner.code, item_code: ctx.stock.item.code, is_reversal: false, reverses_code: "", reversed: false, returned: zero, returned_cost: zero, production_code: "", weight: zero, order_code: ctx.order.code, line_code: ctx.line.row_id, shipment_code: "", recorded_by: ctx.actor.id,
        },
      },
    }
  },
})

export const confirmService = Norn.action(business, {
  id: "confirm_service",
  pins: { line: OrderLine, order: Order, item: Item },
  input: { quantity: Moved },
  refusal: [OrderNotOpen, LineMismatch, MoreThanOrdered],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(ctx.order.status !== "promised", OrderNotOpen),
      Norn.refuseIf(ctx.line.document.code !== ctx.order.code || ctx.line.item_code !== ctx.item.code || ctx.item.kind !== "service", LineMismatch),
      Norn.refuseIf(ctx.line.delivered + ctx.line.cancelled + ctx.input.quantity > ctx.line.quantity, MoreThanOrdered),
    ],
    write: {
      line: { delivered: ctx.line.delivered + ctx.input.quantity },
      order: { deliveries: E.min(ctx.order.deliveries + 1, 1000000000), open_lines: ctx.line.delivered + ctx.line.cancelled + ctx.input.quantity === ctx.line.quantity ? E.max(ctx.order.open_lines - 1, 0) : ctx.order.open_lines },
    },
  }),
})

export const refuseDelivery = Norn.action(business, {
  id: "refuse_delivery",
  pins: { line: OrderLine, order: Order },
  input: { quantity: Moved, reason: T.text({ maxBytes: 240 }) },
  refusal: [MissingValue, OrderNotOpen, LineMismatch, MoreThanOrdered],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(E.eq(E.len(E.trim(ctx.input.reason)), 0), MissingValue),
      Norn.refuseIf(ctx.order.status !== "promised", OrderNotOpen),
      Norn.refuseIf(ctx.line.document.code !== ctx.order.code, LineMismatch),
      Norn.refuseIf(ctx.line.refused + ctx.input.quantity > maxQuantity || ctx.line.delivered + ctx.line.cancelled + ctx.input.quantity > ctx.line.quantity, MoreThanOrdered),
    ],
    write: { line: { refused: ctx.line.refused + ctx.input.quantity } },
  }),
})

export const SettlesReturn = Norn.refusal(business, { code: "settles_return", status: "conflict", message: "This order replaces returned goods. Release the return from it first." })

export const cancelLine = Norn.action(business, {
  id: "cancel_line",
  pins: { line: OrderLine, order: Order },
  input: { quantity: Moved, reason: T.text({ maxBytes: 240 }) },
  refusal: [MissingValue, OrderNotOpen, OwnOrder, LineMismatch, MoreThanOrdered, AlreadyBilled, SettlesReturn],
  decide: ctx => {
    const value = E.max(E.round(ctx.line.unit_price * E.max(ctx.line.quantity - ctx.line.cancelled, zero), 2, "half_even") - E.round(ctx.line.unit_price * E.max(ctx.line.quantity - ctx.line.cancelled - ctx.input.quantity, zero), 2, "half_even"), E.dec("0.00"))
    return {
      refuse: [
        Norn.refuseIf(E.eq(E.len(E.trim(ctx.input.reason)), 0), MissingValue),
        Norn.refuseIf(ctx.order.status !== "promised", OrderNotOpen),
        Norn.refuseIf(ctx.order.requested_by === ctx.actor.id, OwnOrder),
        Norn.refuseIf(ctx.line.document.code !== ctx.order.code, LineMismatch),
        Norn.refuseIf(ctx.line.delivered + ctx.line.cancelled + ctx.input.quantity > ctx.line.quantity, MoreThanOrdered),
        Norn.refuseIf(ctx.order.billed + E.div((ctx.order.total - ctx.order.cancelled_amount - value) * ctx.order.discount_bps, 10000, { scale: 2, rounding: "half_even" }) > ctx.order.total - ctx.order.cancelled_amount - value, AlreadyBilled),
        Norn.refuseIf(ctx.order.covered > E.dec("0.00") && ctx.order.billed + ctx.order.covered + E.div((ctx.order.total - ctx.order.cancelled_amount - value) * ctx.order.discount_bps, 10000, { scale: 2, rounding: "half_even" }) > ctx.order.total - ctx.order.cancelled_amount - value, SettlesReturn),
      ],
      write: {
        line: { cancelled: ctx.line.cancelled + ctx.input.quantity },
        order: {
          cancelled_amount: ctx.order.cancelled_amount + value,
          open_lines: ctx.line.delivered + ctx.line.cancelled + ctx.input.quantity === ctx.line.quantity ? E.max(ctx.order.open_lines - 1, 0) : ctx.order.open_lines,
        },
      },
    }
  },
})

export const NotAllDelivered = Norn.refusal(business, { code: "not_all_delivered", status: "precondition", message: "Not every line is delivered yet, or nothing was. Cancel an order that never started." })
export const completeOrder = Norn.action(business, {
  id: "complete_order",
  pins: { order: Order },
  refusal: [OrderNotOpen, NotAllDelivered],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(ctx.order.status !== "promised", OrderNotOpen),
      Norn.refuseIf(ctx.order.open_lines > 0 || ctx.order.deliveries === 0, NotAllDelivered),
    ],
    write: { order: { status: "fulfilled" } },
  }),
})

export const OrderStarted = Norn.refusal(business, { code: "order_started", status: "conflict", message: "Part of this order was delivered or billed. Cancel the lines that are still open." })
export const cancelOrder = Norn.action(business, {
  id: "cancel_order",
  pins: { order: Order },
  input: { reason: T.text({ maxBytes: 240 }) },
  refusal: [MissingValue, OrderNotOpen, OwnOrder, OrderStarted, SettlesReturn],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(E.eq(E.len(E.trim(ctx.input.reason)), 0), MissingValue),
      Norn.refuseIf(ctx.order.status !== "requested" && ctx.order.status !== "promised", OrderNotOpen),
      Norn.refuseIf(ctx.order.requested_by === ctx.actor.id, OwnOrder),
      Norn.refuseIf(ctx.order.settles_code !== "", SettlesReturn),
      Norn.refuseIf(ctx.order.deliveries > 0 || ctx.order.billed > E.dec("0.00"), OrderStarted),
    ],
    write: { order: { status: "cancelled", closing_reason: ctx.input.reason } },
  }),
})

export const breachOrder = Norn.action(business, {
  id: "breach_order",
  pins: { order: Order },
  input: { reason: T.text({ maxBytes: 240 }) },
  refusal: [MissingValue, OrderNotOpen, SettlesReturn],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(E.eq(E.len(E.trim(ctx.input.reason)), 0), MissingValue),
      Norn.refuseIf(ctx.order.status !== "promised", OrderNotOpen),
      Norn.refuseIf(ctx.order.settles_code !== "", SettlesReturn),
    ],
    write: { order: { status: "breached", closing_reason: ctx.input.reason } },
  }),
})

export const receiveSale = Norn.action(business, {
  id: "receive_sale",
  pins: { line: OrderLine, order: Order, stock: Stock, provider: Party, receiver: Party },
  produces: { movement: Movement },
  input: { code: Key, quantity: Moved, landed_cost: PlainCost, exchange_rate: ExchangeRate, happened_at: When },
  refusal: [NotYet, MissingValue, OrderNotOpen, LineMismatch, MoreThanOrdered, StockBlocked, StockFull, CostTooHigh],
  decide: ctx => {
    const arriving = E.round(E.div(E.min(E.round(ctx.line.unit_price * ctx.input.quantity, 6, "half_even"), maxCost) * E.max(10000 - ctx.order.discount_bps, 0), 10000, { scale: 6, rounding: "half_even" }) * ctx.input.exchange_rate, 6, "half_even") + ctx.input.landed_cost
    return {
      refuse: [
        Norn.refuseIf(E.orElse(ctx.input.happened_at, ctx.now) > ctx.now, NotYet),
        Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0, MissingValue),
        Norn.refuseIf((ctx.order.status !== "promised" && ctx.order.status !== "fulfilled") || ctx.order.kind !== "sale", OrderNotOpen),
        Norn.refuseIf(!ctx.receiver.keeps_books || ctx.line.document.code !== ctx.order.code || ctx.line.item_code !== ctx.stock.item.code || ctx.line.unit !== ctx.stock.item.unit || (ctx.line.currency === ctx.stock.cost_currency && ctx.input.exchange_rate !== E.dec("1.00000000")) ||
          ctx.provider.code !== ctx.order.provider.code || ctx.receiver.code !== ctx.order.receiver.code || ctx.stock.owner.code !== ctx.receiver.code, LineMismatch),
        Norn.refuseIf(ctx.line.arrived + ctx.line.returned + ctx.input.quantity > ctx.line.delivered, MoreThanOrdered),
        Norn.refuseIf(ctx.stock.blocked, StockBlocked),
        Norn.refuseIf(ctx.stock.quantity + ctx.input.quantity > maxQuantity, StockFull),
        Norn.refuseIf(Norn.declassify(ctx.line.unit_price * ctx.input.quantity > maxCost || ctx.stock.stock_cost + arriving > maxCost, "business.cost", "stock_cost_limit"), CostTooHigh),
      ],
      write: {
        line: { arrived: ctx.line.arrived + ctx.input.quantity },
        stock: { quantity: E.min(ctx.stock.quantity + ctx.input.quantity, maxQuantity), stock_cost: E.min(ctx.stock.stock_cost + arriving, maxCost), last_change: ctx.input.code },
        movement: {
          provider: ctx.provider, receiver: ctx.receiver, resource: ctx.stock, fulfils: ctx.order, code: ctx.input.code, action: "transfer_ownership", reason: "purchase",
          incoming: true, occurred_at: E.orElse(ctx.input.happened_at, ctx.now), quantity: ctx.input.quantity, unit: ctx.stock.unit, currency: null, moved_cost: E.min(arriving, maxCost),
          cost_currency: ctx.stock.cost_currency, owner_code: ctx.stock.owner.code, item_code: ctx.stock.item.code, is_reversal: false, reverses_code: "", reversed: false, returned: zero, returned_cost: zero, production_code: "", weight: zero, order_code: ctx.order.code, line_code: ctx.line.row_id, shipment_code: "", recorded_by: ctx.actor.id,
        },
      },
    }
  },
})

export const GoodsMovedOn = Norn.refusal(business, { code: "goods_moved_on", status: "conflict", message: "These goods were packed, taken in by the buyer or partly returned. Undo that first, or record a return." })
export const undoOrderMovement = Norn.action(business, {
  id: "undo_order_movement",
  pins: { line: OrderLine, original: Movement, order: Order, stock: Stock, provider: Party, receiver: Party },
  produces: { reversal: Movement },
  input: { code: Key },
  refusal: [MissingValue, OrderNotOpen, LineMismatch, GoodsMovedOn, StockBlocked, NotEnoughStock, CostWouldRemain, StockFull, CostTooHigh],
  decide: ctx => {
    const arrival = ctx.original.incoming && ctx.order.kind === "sale"
    return {
      refuse: [
        Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0, MissingValue),
        Norn.refuseIf(ctx.order.status !== "promised" && !(arrival && ctx.order.status === "fulfilled"), OrderNotOpen),
        Norn.refuseIf(ctx.original.line_code !== ctx.line.row_id || ctx.original.order_code !== ctx.order.code || ctx.original.reversed || ctx.original.is_reversal || ctx.stock.resource_code !== ctx.original.resource.resource_code || (ctx.original.reason !== "sale" && ctx.original.reason !== "purchase") ||
          ctx.provider.code !== ctx.original.provider.code || ctx.receiver.code !== ctx.original.receiver.code, LineMismatch),
        Norn.refuseIf(ctx.original.shipment_code !== "" || ctx.original.returned > zero || (arrival ? ctx.line.arrived < ctx.original.quantity || ctx.line.returned > ctx.line.delivered - ctx.line.arrived : ctx.line.delivered < ctx.line.arrived + ctx.line.returned + ctx.original.quantity), GoodsMovedOn),
        Norn.refuseIf(ctx.stock.blocked, StockBlocked),
        Norn.refuseIf(ctx.original.incoming && ctx.stock.quantity - ctx.stock.held < ctx.original.quantity, NotEnoughStock),
        Norn.refuseIf(Norn.declassify(ctx.original.incoming && (ctx.stock.quantity === ctx.original.quantity ? ctx.stock.stock_cost !== ctx.original.moved_cost : ctx.original.moved_cost > zero && ctx.stock.stock_cost === ctx.original.moved_cost), "business.cost", "cost_would_remain"), CostWouldRemain),
        Norn.refuseIf(!ctx.original.incoming && ctx.stock.quantity + ctx.original.quantity > maxQuantity, StockFull),
        Norn.refuseIf(Norn.declassify(ctx.original.incoming ? ctx.stock.stock_cost < ctx.original.moved_cost : ctx.stock.stock_cost + ctx.original.moved_cost > maxCost, "business.cost", "stock_cost_limit"), CostTooHigh),
      ],
      write: {
        original: { reversed: true },
        line: { arrived: arrival ? E.max(ctx.line.arrived - ctx.original.quantity, zero) : ctx.line.arrived, delivered: arrival ? ctx.line.delivered : E.max(ctx.line.delivered - ctx.original.quantity, zero) },
        order: { deliveries: arrival ? ctx.order.deliveries : E.max(ctx.order.deliveries - 1, 0), open_lines: !arrival && ctx.line.delivered + ctx.line.cancelled === ctx.line.quantity ? E.min(ctx.order.open_lines + 1, 100) : ctx.order.open_lines },
        stock: {
          quantity: ctx.original.incoming ? E.max(ctx.stock.quantity - ctx.original.quantity, zero) : E.min(ctx.stock.quantity + ctx.original.quantity, maxQuantity),
          stock_cost: ctx.original.incoming ? E.max(ctx.stock.stock_cost - ctx.original.moved_cost, zero) : E.min(ctx.stock.stock_cost + ctx.original.moved_cost, maxCost),
          last_change: ctx.input.code,
        },
        reversal: {
          provider: ctx.receiver, receiver: ctx.provider, resource: ctx.stock, reverses: ctx.original, code: ctx.input.code, action: ctx.original.action, reason: ctx.original.reason, incoming: !ctx.original.incoming, occurred_at: ctx.now,
          quantity: ctx.original.quantity, unit: ctx.original.unit, currency: null, moved_cost: ctx.original.moved_cost, cost_currency: ctx.original.cost_currency, owner_code: ctx.original.owner_code, item_code: ctx.original.item_code,
          is_reversal: true, reverses_code: ctx.original.code, reversed: false, returned: zero, returned_cost: zero, production_code: "", weight: zero, order_code: "", line_code: "", shipment_code: "", recorded_by: ctx.actor.id,
        },
      },
    }
  },
})
