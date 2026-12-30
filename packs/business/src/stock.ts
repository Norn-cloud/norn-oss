import { E, Norn, T } from "@norn/authoring/v2"
import { Actor, business, Code, Cost, cost, Inactive, Key, MissingValue, Moment, Moved, Name, NotYet, Quantity, Unit, Valuation, When } from "./base.ts"
import { Party, Place } from "./parties.ts"

export const whole = E.dec("1.000000000000")
export const zero = E.dec("0.000000")
const farthest = E.dec("1000.000000000")
export const smallest = E.dec("0.000001")
export const maxQuantity = E.dec("1000000000.000000")
export const maxCost = E.dec("10000000000.000000")
const Amount = T.decimal({ scale: 6, lo: "0.000000", hi: "1000000000.000000" })
export const PlainCost = T.decimal({ scale: 6, lo: "0.000000", hi: "10000000000.000000" })
const UnitCode = T.text({ maxBytes: 32 })

export const Item = Norn.object(business, {
  name: "Item",
  implements: ["canon.Catalog"],
  properties: {
    id: T.text({ maxBytes: 64 }),
    code: T.text({ maxBytes: 64 }),
    label: T.text({ maxBytes: 160 }),
    kind: T.enum(["good", "material", "service"]),
    unit: Unit,
    recipe_parts: T.int({ lo: 0, hi: 1000 }),
    recipe_version: T.int({ lo: 0, hi: 1000000000 }),
    active: T.bool(),
  },
  links: { brand: T.link(Party, "optional") },
  unique: [["code"]],
})

export const Stock = Norn.object(business, {
  name: "Stock",
  implements: ["core.Resource"],
  properties: {
    resource_code: Code,
    lot: T.text({ maxBytes: 64 }),
    quantity: Quantity,
    held: Amount,
    unit: T.option(Unit),
    currency: T.option(T.named("core.code", T.text({ maxBytes: 3 }))),
    valuation_method: Valuation,
    stock_cost: T.protected(cost, Cost),
    cost_currency: T.currency(),
    blocked: T.bool(),
    open_count: Key,
    last_change: Key,
  },
  links: { item: T.link(Item, "one"), place: T.link(Place, "one"), owner: T.link(Party, "one"), custodian: T.link(Party, "one") },
  unique: [["resource_code"]],
  invariants: { holds_are_covered: row => row.held <= row.quantity },
})

export const Movement = Norn.object(business, {
  name: "Movement",
  implements: ["core.ReversibleEvent"],
  properties: {
    code: Code,
    action: T.enum(["transfer_ownership", "transfer_custody", "consume", "produce"]),
    reason: T.enum(["opening", "purchase", "sale", "customer_return", "supplier_return", "transfer", "conversion", "making", "count", "loss"]),
    incoming: T.bool(),
    occurred_at: Moment,
    quantity: Quantity,
    unit: T.option(Unit),
    currency: T.option(T.named("core.code", T.text({ maxBytes: 3 }))),
    moved_cost: T.protected(cost, Cost),
    cost_currency: T.currency(),
    is_reversal: T.bool(),
    reverses_code: Key,
    reversed: T.bool(),
    returned: Amount,
    returned_cost: T.protected(cost, Cost),
    production_code: Key,
    weight: Amount,
    order_code: Key,
    line_code: Key,
    shipment_code: Key,
    owner_code: Key,
    item_code: Key,
    recorded_by: Actor,
  },
  links: {
    provider: T.link(Party, "one"), receiver: T.link(Party, "one"), resource: T.link(Stock, "one"),
    fulfils: T.link("business.Order", "optional"), reverses: T.link("business.Movement", "optional"),
  },
  unique: [["code"]],
  invariants: { not_over_returned: row => row.returned <= row.quantity },
})

export const StockHold = Norn.object(business, {
  name: "StockHold",
  implements: ["core.Hold"],
  properties: {
    code: Code,
    quantity: Quantity,
    unit: T.option(Unit),
    currency: T.option(T.named("core.code", T.text({ maxBytes: 3 }))),
    expires_at: T.option(Moment),
  },
  links: { resource: T.link(Stock, "one"), holder: T.link(Party, "one") },
  unique: [["code"]],
  lifecycle: {
    states: ["open", "consumed", "released", "expired"], initial: "open",
    endings: { consumed: "completed", released: "compensated", expired: "cancelled" },
  },
})

export const Conversion = Norn.object(business, {
  name: "Conversion",
  implements: ["core.BalancedConversion"],
  properties: {
    code: Code,
    unit: Unit,
    input_quantity: Moved,
    output_content: Moved,
    loss_quantity: Amount,
    owner_code: Key,
    product_code: Key,
    work_cost: T.protected(cost, Cost),
    cost_currency: T.currency(),
    recorded_by: Actor,
    occurred_at: T.instant(),
  },
  links: { input_event: T.link(Movement, "one"), output_event: T.link(Movement, "one") },
  unique: [["code"]],
  invariants: { nothing_disappears: row => row.input_quantity === row.output_content + row.loss_quantity },
})

export const StockCount = Norn.object(business, {
  name: "StockCount",
  implements: ["core.Process"],
  properties: {
    code: Code,
    expected: Amount,
    counted: Amount,
    as_of: Key,
    counted_by: Actor,
    counted_at: T.instant(),
    accepted_by: T.option(Actor),
  },
  links: { stock: T.link(Stock, "one") },
  unique: [["code"]],
  lifecycle: { states: ["submitted", "accepted", "rejected"], initial: "submitted", endings: { accepted: "completed", rejected: "cancelled" } },
})

export const NotEnoughStock = Norn.refusal(business, { code: "not_enough_stock", status: "precondition", message: "There is less in stock than this takes out." })
export const StockBlocked = Norn.refusal(business, { code: "stock_blocked", status: "conflict", message: "This stock is blocked." })
export const StockFull = Norn.refusal(business, { code: "stock_full", status: "precondition", message: "This is more than one stock record can hold." })
export const CostTooHigh = Norn.refusal(business, { code: "cost_too_high", status: "precondition", message: "The cost is more than one stock record can hold." })
export const ItemsDiffer = Norn.refusal(business, { code: "items_differ", status: "precondition", message: "Both sides must be the same item, unit, owner and currency." })
export const ConversionUnbalanced = Norn.refusal(business, { code: "conversion_unbalanced", status: "precondition", message: "What came out is more than what went in." })
export const AlreadyReversed = Norn.refusal(business, { code: "already_reversed", status: "conflict", message: "This movement was already reversed, or its kind has another way back." })
export const CountClosed = Norn.refusal(business, { code: "count_closed", status: "conflict", message: "This count was already decided." })
export const CountedByYou = Norn.refusal(business, { code: "counted_by_you", status: "permission", message: "Someone else has to accept your count." })

export const addItem = Norn.action(business, {
  id: "add_item",
  produces: { item: Item },
  input: { code: Key, label: Name, kind: Item.properties.kind, unit: UnitCode },
  refusal: [MissingValue],
  decide: ctx => ({
    refuse: [Norn.refuseIf(E.or(E.eq(E.len(E.trim(ctx.input.code)), 0), E.or(E.eq(E.len(E.trim(ctx.input.label)), 0), E.eq(E.len(ctx.input.unit), 0))), MissingValue)],
    write: { item: { id: ctx.input.code, code: ctx.input.code, label: ctx.input.label, kind: ctx.input.kind, unit: ctx.input.unit, recipe_parts: 0, recipe_version: 0, active: true } },
  }),
})

export const openStock = Norn.action(business, {
  id: "open_stock",
  pins: { item: Item, place: Place, owner: Party, custodian: Party },
  produces: { stock: Stock },
  input: { code: Key, lot: Key, cost_currency: T.currency() },
  refusal: [MissingValue, Inactive],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(E.eq(E.len(E.trim(ctx.input.code)), 0), MissingValue),
      Norn.refuseIf(!ctx.item.active || !ctx.place.active || !ctx.owner.active || !ctx.custodian.active || ctx.item.kind === "service", Inactive),
    ],
    write: { stock: {
      item: ctx.item, place: ctx.place, owner: ctx.owner, custodian: ctx.custodian, resource_code: ctx.input.code, lot: ctx.input.lot,
      quantity: zero, held: zero, unit: ctx.item.unit, currency: null, valuation_method: "moving_average",
      stock_cost: E.dec("0.000000"), cost_currency: ctx.input.cost_currency, blocked: false, open_count: "", last_change: "",
    } },
  }),
})

const SlipReason = T.enum(["opening", "purchase", "customer_return", "sale", "supplier_return", "loss", "conversion"])
export const StockSlip = Norn.object(business, {
  name: "StockSlip",
  implements: ["core.Process"],
  distinctFrom: [{ target: "business.Movement", reason: "Permission to move goods without an order, not goods that moved." }],
  properties: {
    code: Code,
    stock_code: Key,
    reason: SlipReason,
    incoming: T.bool(),
    quantity: Moved,
    total_cost: T.protected(cost, Cost),
    cost_currency: T.currency(),
    happened_at: T.instant(),
    note: T.text({ maxBytes: 240 }),
    movement_code: Key,
    product_code: Key,
    made: Amount,
    content: Amount,
    requested_by: Actor,
    approved_by: T.option(Actor),
  },
  links: { stock: T.link(Stock, "one"), product: T.link(Stock, "optional"), provider: T.link(Party, "one"), receiver: T.link(Party, "one") },
  unique: [["code"]],
  lifecycle: { states: ["requested", "approved", "used", "cancelled"], initial: "requested", endings: { used: "completed", cancelled: "cancelled" } },
})

export const SlipNotOpen = Norn.refusal(business, { code: "slip_not_open", status: "conflict", message: "This stock slip is not in a state that allows this." })
export const SlipMismatch = Norn.refusal(business, { code: "slip_mismatch", status: "precondition", message: "The stock, parties, reason and cost of this slip do not belong together." })

export const UseASale = Norn.refusal(business, { code: "use_a_sale", status: "precondition", message: "Both companies keep their books here. Use one sales order between them, so the goods leave one and arrive at the other." })

export const requestSlip = Norn.action(business, {
  id: "request_slip",
  pins: { stock: Stock, provider: Party, receiver: Party },
  produces: { slip: StockSlip },
  input: { code: Key, reason: SlipReason, quantity: Moved, total_cost: PlainCost, happened_at: When, note: T.text({ maxBytes: 240 }) },
  refusal: [MissingValue, NotYet, Inactive, UseASale, SlipMismatch],
  decide: ctx => {
    const inward = ctx.input.reason === "opening" || ctx.input.reason === "purchase" || ctx.input.reason === "customer_return"
    return {
      refuse: [
        Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0 || (ctx.input.reason === "loss" && E.len(E.trim(ctx.input.note)) === 0), MissingValue),
        Norn.refuseIf(E.orElse(ctx.input.happened_at, ctx.now) > ctx.now, NotYet),
        Norn.refuseIf(!ctx.provider.active || !ctx.receiver.active, Inactive),
        Norn.refuseIf(ctx.provider.keeps_books && ctx.receiver.keeps_books && ctx.provider.code !== ctx.receiver.code, UseASale),
        Norn.refuseIf(ctx.stock.owner.code !== E.if(inward, ctx.receiver.code, ctx.provider.code) || ctx.input.reason === "conversion" || (ctx.provider.code === ctx.receiver.code) !== (ctx.input.reason === "opening" || ctx.input.reason === "loss") ||
          (!inward && ctx.input.total_cost !== zero), SlipMismatch),
      ],
      write: { slip: {
        stock: ctx.stock, provider: ctx.provider, receiver: ctx.receiver, code: ctx.input.code, stock_code: ctx.stock.resource_code, reason: ctx.input.reason, incoming: inward, quantity: ctx.input.quantity, total_cost: ctx.input.total_cost,
        cost_currency: ctx.stock.cost_currency, happened_at: E.orElse(ctx.input.happened_at, ctx.now), note: ctx.input.note, movement_code: "", product_code: "", made: zero, content: zero, requested_by: ctx.actor.id, approved_by: null, status: "requested",
      } },
    }
  },
})

export const approveSlip = Norn.action(business, {
  id: "approve_slip",
  pins: { slip: StockSlip },
  refusal: [SlipNotOpen],
  decide: ctx => ({
    refuse: [Norn.refuseIf(ctx.slip.status !== "requested", SlipNotOpen)],
    write: { slip: { status: "approved", approved_by: ctx.actor.id } },
  }),
})

export const cancelSlip = Norn.action(business, {
  id: "cancel_slip",
  pins: { slip: StockSlip },
  refusal: [SlipNotOpen],
  decide: ctx => ({
    refuse: [Norn.refuseIf(ctx.slip.status !== "requested" && ctx.slip.status !== "approved", SlipNotOpen)],
    write: { slip: { status: "cancelled" } },
  }),
})

export const receiveStock = Norn.action(business, {
  id: "receive_stock",
  pins: { slip: StockSlip, stock: Stock, provider: Party, owner: Party },
  produces: { movement: Movement },
  input: { code: Key },
  refusal: [MissingValue, SlipNotOpen, SlipMismatch, Inactive, StockBlocked, StockFull, CostTooHigh],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0, MissingValue),
      Norn.refuseIf(ctx.slip.status !== "approved", SlipNotOpen),
      Norn.refuseIf(!ctx.slip.incoming || ctx.slip.stock_code !== ctx.stock.resource_code || ctx.slip.provider.code !== ctx.provider.code || ctx.slip.receiver.code !== ctx.owner.code, SlipMismatch),
      Norn.refuseIf(!ctx.owner.active || !ctx.provider.active, Inactive),
      Norn.refuseIf(ctx.stock.blocked, StockBlocked),
      Norn.refuseIf(ctx.stock.quantity + ctx.slip.quantity > maxQuantity, StockFull),
      Norn.refuseIf(Norn.declassify(ctx.stock.stock_cost + ctx.slip.total_cost > maxCost, "business.cost", "stock_cost_limit"), CostTooHigh),
    ],
    write: {
      slip: { status: "used", movement_code: ctx.input.code },
      stock: { quantity: E.min(ctx.stock.quantity + ctx.slip.quantity, maxQuantity), stock_cost: E.min(ctx.stock.stock_cost + ctx.slip.total_cost, maxCost), last_change: ctx.input.code },
      movement: {
        provider: ctx.provider, receiver: ctx.owner, resource: ctx.stock, code: ctx.input.code, action: E.if(ctx.slip.reason === "opening", "produce", "transfer_ownership"), reason: E.if(ctx.slip.reason === "opening", "opening", E.if(ctx.slip.reason === "purchase", "purchase", "customer_return")),
        incoming: true, occurred_at: ctx.slip.happened_at, quantity: ctx.slip.quantity, unit: ctx.stock.unit, currency: null,
        moved_cost: ctx.slip.total_cost, cost_currency: ctx.stock.cost_currency, owner_code: ctx.stock.owner.code, item_code: ctx.stock.item.code, is_reversal: false, reverses_code: "", reversed: false, returned: zero, returned_cost: zero, production_code: "", weight: zero, order_code: "", line_code: "", shipment_code: "", recorded_by: ctx.actor.id,
      },
    },
  }),
})

export const issueStock = Norn.action(business, {
  id: "issue_stock",
  pins: { slip: StockSlip, stock: Stock, owner: Party, receiver: Party },
  produces: { movement: Movement },
  input: { code: Key },
  refusal: [MissingValue, SlipNotOpen, SlipMismatch, Inactive, StockBlocked, NotEnoughStock],
  decide: ctx => {
    const taken = E.if(ctx.slip.quantity >= ctx.stock.quantity, ctx.stock.stock_cost,
      E.min(ctx.stock.stock_cost, E.round(ctx.stock.stock_cost * E.min(E.div(ctx.slip.quantity, E.max(ctx.stock.quantity, smallest), { scale: 12, rounding: "half_even" }), whole), 6, "half_even")))
    return {
      refuse: [
        Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0, MissingValue),
        Norn.refuseIf(ctx.slip.status !== "approved", SlipNotOpen),
        Norn.refuseIf(ctx.slip.incoming || ctx.slip.reason === "conversion" || ctx.slip.stock_code !== ctx.stock.resource_code || ctx.slip.provider.code !== ctx.owner.code || ctx.slip.receiver.code !== ctx.receiver.code, SlipMismatch),
        Norn.refuseIf(!ctx.owner.active || !ctx.receiver.active, Inactive),
        Norn.refuseIf(ctx.stock.blocked && ctx.slip.reason !== "loss", StockBlocked),
        Norn.refuseIf(ctx.stock.quantity - ctx.stock.held < ctx.slip.quantity, NotEnoughStock),
      ],
      write: {
        slip: { status: "used", movement_code: ctx.input.code },
        stock: { quantity: E.max(ctx.stock.quantity - ctx.slip.quantity, zero), stock_cost: E.max(ctx.stock.stock_cost - taken, zero), last_change: ctx.input.code },
        movement: {
          provider: ctx.owner, receiver: ctx.receiver, resource: ctx.stock, code: ctx.input.code,
          action: E.if(ctx.slip.reason === "loss", "consume", "transfer_ownership"), reason: E.if(ctx.slip.reason === "loss", "loss", E.if(ctx.slip.reason === "sale", "sale", "supplier_return")),
          incoming: false, occurred_at: ctx.slip.happened_at, quantity: ctx.slip.quantity, unit: ctx.stock.unit, currency: null,
          moved_cost: taken, cost_currency: ctx.stock.cost_currency, owner_code: ctx.stock.owner.code, item_code: ctx.stock.item.code, is_reversal: false, reverses_code: "", reversed: false, returned: zero, returned_cost: zero, production_code: "", weight: zero, order_code: "", line_code: "", shipment_code: "", recorded_by: ctx.actor.id,
        },
      },
    }
  },
})

export const blockStock = Norn.action(business, {
  id: "block_stock",
  pins: { stock: Stock },
  input: { reason: T.text({ maxBytes: 240 }) },
  refusal: [MissingValue, StockBlocked],
  decide: ctx => ({
    refuse: [Norn.refuseIf(E.eq(E.len(E.trim(ctx.input.reason)), 0), MissingValue), Norn.refuseIf(ctx.stock.blocked, StockBlocked)],
    write: { stock: { blocked: true } },
  }),
})

export const NotBlocked = Norn.refusal(business, { code: "not_blocked", status: "conflict", message: "This stock is not blocked." })
export const unblockStock = Norn.action(business, {
  id: "unblock_stock",
  pins: { stock: Stock },
  input: { reason: T.text({ maxBytes: 240 }) },
  refusal: [MissingValue, NotBlocked],
  decide: ctx => ({
    refuse: [Norn.refuseIf(E.eq(E.len(E.trim(ctx.input.reason)), 0), MissingValue), Norn.refuseIf(!ctx.stock.blocked, NotBlocked)],
    write: { stock: { blocked: false } },
  }),
})

export const HoldTooMuch = Norn.refusal(business, { code: "hold_too_much", status: "precondition", message: "Not that much is free, or not that much is held." })

export const holdStock = Norn.action(business, {
  id: "hold_stock",
  pins: { stock: Stock, holder: Party },
  produces: { hold: StockHold },
  input: { code: Key, quantity: Moved, expires_at: T.instant() },
  refusal: [MissingValue, Inactive, StockBlocked, HoldTooMuch],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0, MissingValue),
      Norn.refuseIf(!ctx.holder.active || ctx.input.expires_at <= ctx.now, Inactive),
      Norn.refuseIf(ctx.stock.blocked, StockBlocked),
      Norn.refuseIf(ctx.stock.quantity - ctx.stock.held < ctx.input.quantity, HoldTooMuch),
    ],
    write: {
      stock: { held: E.min(ctx.stock.held + ctx.input.quantity, maxQuantity) },
      hold: { resource: ctx.stock, holder: ctx.holder, code: ctx.input.code, quantity: ctx.input.quantity, unit: ctx.stock.unit, currency: null,
        expires_at: ctx.input.expires_at, status: "open" },
    },
  }),
})

export const HoldClosed = Norn.refusal(business, { code: "hold_closed", status: "conflict", message: "This hold already ended, or has not expired yet." })

export const releaseHold = Norn.action(business, {
  id: "release_hold",
  pins: { hold: StockHold, stock: Stock },
  refusal: [HoldClosed],
  decide: ctx => ({
    refuse: [Norn.refuseIf(ctx.hold.status !== "open", HoldClosed)],
    write: {
      hold: { status: "released" },
      stock: { held: E.max(ctx.stock.held - ctx.hold.quantity, zero) },
    },
  }),
})

export const expireHold = Norn.action(business, {
  id: "expire_hold",
  pins: { hold: StockHold, stock: Stock },
  refusal: [HoldClosed],
  decide: ctx => ({
    refuse: [Norn.refuseIf(ctx.hold.status !== "open" || E.orElse(ctx.hold.expires_at, ctx.now) > ctx.now, HoldClosed)],
    write: {
      hold: { status: "expired" },
      stock: { held: E.max(ctx.stock.held - ctx.hold.quantity, zero) },
    },
  }),
})

export const transferStock = Norn.action(business, {
  id: "transfer_stock",
  pins: { from: Stock, to: Stock, sender: Party, receiver: Party },
  produces: { sent: Movement, received: Movement },
  input: { code: Key, received_code: Key, quantity: Moved },
  refusal: [MissingValue, StockBlocked, NotEnoughStock, ItemsDiffer, StockFull, CostTooHigh],
  decide: ctx => {
    const taken = E.if(ctx.input.quantity >= ctx.from.quantity, ctx.from.stock_cost,
      E.min(ctx.from.stock_cost, E.round(ctx.from.stock_cost * E.min(E.div(ctx.input.quantity, E.max(ctx.from.quantity, smallest), { scale: 12, rounding: "half_even" }), whole), 6, "half_even")))
    return {
      refuse: [
        Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0 || E.len(E.trim(ctx.input.received_code)) === 0, MissingValue),
        Norn.refuseIf(ctx.from.blocked || ctx.to.blocked, StockBlocked),
        Norn.refuseIf(ctx.from.quantity - ctx.from.held < ctx.input.quantity, NotEnoughStock),
        Norn.refuseIf(ctx.from.resource_code === ctx.to.resource_code || ctx.from.item.code !== ctx.to.item.code || ctx.from.owner.code !== ctx.to.owner.code ||
          ctx.from.lot !== ctx.to.lot || ctx.from.cost_currency !== ctx.to.cost_currency ||
          ctx.sender.code !== ctx.from.custodian.code || ctx.receiver.code !== ctx.to.custodian.code, ItemsDiffer),
        Norn.refuseIf(ctx.to.quantity + ctx.input.quantity > maxQuantity, StockFull),
        Norn.refuseIf(Norn.declassify(ctx.to.stock_cost + taken > maxCost, "business.cost", "stock_cost_limit"), CostTooHigh),
      ],
      write: {
        from: { quantity: E.max(ctx.from.quantity - ctx.input.quantity, zero), stock_cost: E.max(ctx.from.stock_cost - taken, zero), last_change: ctx.input.code },
        to: { quantity: E.min(ctx.to.quantity + ctx.input.quantity, maxQuantity), stock_cost: E.min(ctx.to.stock_cost + taken, maxCost), last_change: ctx.input.code },
        sent: {
          provider: ctx.sender, receiver: ctx.receiver, resource: ctx.from, code: ctx.input.code, action: "transfer_custody", reason: "transfer",
          incoming: false, occurred_at: ctx.now, quantity: ctx.input.quantity, unit: ctx.from.unit, currency: null,
          moved_cost: taken, cost_currency: ctx.from.cost_currency, owner_code: ctx.from.owner.code, item_code: ctx.from.item.code, is_reversal: false, reverses_code: "", reversed: false, returned: zero, returned_cost: zero, production_code: "", weight: zero, order_code: "", line_code: "", shipment_code: "", recorded_by: ctx.actor.id,
        },
        received: {
          provider: ctx.sender, receiver: ctx.receiver, resource: ctx.to, code: ctx.input.received_code, action: "transfer_custody", reason: "transfer",
          incoming: true, occurred_at: ctx.now, quantity: ctx.input.quantity, unit: ctx.to.unit, currency: null,
          moved_cost: taken, cost_currency: ctx.to.cost_currency, owner_code: ctx.to.owner.code, item_code: ctx.to.item.code, is_reversal: false, reverses_code: "", reversed: false, returned: zero, returned_cost: zero, production_code: "", weight: zero, order_code: "", line_code: "", shipment_code: "", recorded_by: ctx.actor.id,
        },
      },
    }
  },
})

export const requestConversion = Norn.action(business, {
  id: "request_conversion",
  pins: { stock: Stock, product: Stock, maker: Party },
  produces: { slip: StockSlip },
  input: { code: Key, input_quantity: Moved, output_quantity: Moved, output_content: Moved, work_cost: PlainCost, happened_at: When, note: T.text({ maxBytes: 240 }) },
  refusal: [MissingValue, NotYet, ItemsDiffer, ConversionUnbalanced],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0 || (ctx.input.output_content < ctx.input.input_quantity && E.len(E.trim(ctx.input.note)) === 0), MissingValue),
      Norn.refuseIf(E.orElse(ctx.input.happened_at, ctx.now) > ctx.now, NotYet),
      Norn.refuseIf(ctx.stock.resource_code === ctx.product.resource_code || ctx.stock.owner.code !== ctx.product.owner.code || ctx.stock.owner.code !== ctx.maker.code ||
        !ctx.maker.active || ctx.stock.cost_currency !== ctx.product.cost_currency, ItemsDiffer),
      Norn.refuseIf(ctx.input.output_content > ctx.input.input_quantity ||
        (ctx.stock.item.unit === ctx.product.item.unit && ctx.input.output_content !== ctx.input.output_quantity), ConversionUnbalanced),
    ],
    write: { slip: {
      stock: ctx.stock, product: ctx.product, provider: ctx.maker, receiver: ctx.maker, code: ctx.input.code, stock_code: ctx.stock.resource_code, reason: "conversion", incoming: false, quantity: ctx.input.input_quantity,
      total_cost: ctx.input.work_cost, cost_currency: ctx.stock.cost_currency, happened_at: E.orElse(ctx.input.happened_at, ctx.now), note: ctx.input.note, movement_code: "", product_code: ctx.product.resource_code,
      made: ctx.input.output_quantity, content: ctx.input.output_content, requested_by: ctx.actor.id, approved_by: null, status: "requested",
    } },
  }),
})

export const convertStock = Norn.action(business, {
  id: "convert_stock",
  pins: { slip: StockSlip, material: Stock, product: Stock, maker: Party },
  produces: { used: Movement, made: Movement, conversion: Conversion },
  input: { code: Key, used_code: Key, made_code: Key },
  refusal: [MissingValue, SlipNotOpen, SlipMismatch, StockBlocked, NotEnoughStock, StockFull, CostTooHigh],
  decide: ctx => {
    const taken = E.if(ctx.slip.quantity >= ctx.material.quantity, ctx.material.stock_cost,
      E.min(ctx.material.stock_cost, E.round(ctx.material.stock_cost * E.min(E.div(ctx.slip.quantity, E.max(ctx.material.quantity, smallest), { scale: 12, rounding: "half_even" }), whole), 6, "half_even")))
    const made = E.min(taken + ctx.slip.total_cost, maxCost)
    return {
      refuse: [
        Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0 || E.len(E.trim(ctx.input.used_code)) === 0 || E.len(E.trim(ctx.input.made_code)) === 0, MissingValue),
        Norn.refuseIf(ctx.slip.status !== "approved", SlipNotOpen),
        Norn.refuseIf(ctx.slip.reason !== "conversion" || ctx.material.resource_code !== ctx.slip.stock_code || ctx.product.resource_code !== ctx.slip.product_code || ctx.maker.code !== ctx.slip.provider.code, SlipMismatch),
        Norn.refuseIf(ctx.material.blocked || ctx.product.blocked, StockBlocked),
        Norn.refuseIf(ctx.material.quantity - ctx.material.held < ctx.slip.quantity, NotEnoughStock),
        Norn.refuseIf(ctx.product.quantity + ctx.slip.made > maxQuantity, StockFull),
        Norn.refuseIf(Norn.declassify(ctx.product.stock_cost + taken + ctx.slip.total_cost > maxCost, "business.cost", "stock_cost_limit"), CostTooHigh),
      ],
      write: {
        slip: { status: "used", movement_code: ctx.input.used_code },
        material: { quantity: E.max(ctx.material.quantity - ctx.slip.quantity, zero), stock_cost: E.max(ctx.material.stock_cost - taken, zero), last_change: ctx.input.used_code },
        product: { quantity: E.min(ctx.product.quantity + ctx.slip.made, maxQuantity), stock_cost: E.min(ctx.product.stock_cost + made, maxCost), last_change: ctx.input.made_code },
        used: {
          provider: ctx.maker, receiver: ctx.maker, resource: ctx.material, code: ctx.input.used_code, action: "consume", reason: "conversion",
          incoming: false, occurred_at: ctx.slip.happened_at, quantity: ctx.slip.quantity, unit: ctx.material.unit, currency: null,
          moved_cost: taken, cost_currency: ctx.material.cost_currency, owner_code: ctx.material.owner.code, item_code: ctx.material.item.code, is_reversal: false, reverses_code: "", reversed: false, returned: zero, returned_cost: zero, production_code: "", weight: zero, order_code: "", line_code: "", shipment_code: "", recorded_by: ctx.actor.id,
        },
        made: {
          provider: ctx.maker, receiver: ctx.maker, resource: ctx.product, code: ctx.input.made_code, action: "produce", reason: "conversion",
          incoming: true, occurred_at: ctx.slip.happened_at, quantity: E.max(ctx.slip.made, smallest), unit: ctx.product.unit, currency: null,
          moved_cost: made, cost_currency: ctx.product.cost_currency, owner_code: ctx.product.owner.code, item_code: ctx.product.item.code, is_reversal: false, reverses_code: "", reversed: false, returned: zero, returned_cost: zero, production_code: "", weight: zero, order_code: "", line_code: "", shipment_code: "", recorded_by: ctx.actor.id,
        },
        conversion: {
          input_event: ctx.used, output_event: ctx.made, code: ctx.input.code, unit: ctx.material.item.unit,
          input_quantity: ctx.slip.quantity, output_content: E.max(ctx.slip.content, smallest), owner_code: ctx.maker.code, product_code: ctx.product.item.code, work_cost: ctx.slip.total_cost, cost_currency: ctx.material.cost_currency,
          loss_quantity: E.max(ctx.slip.quantity - ctx.slip.content, zero), recorded_by: ctx.actor.id, occurred_at: ctx.slip.happened_at,
        },
      },
    }
  },
})

export const CostWouldRemain = Norn.refusal(business, { code: "cost_would_remain", status: "precondition", message: "Other goods already left at an average cost. Taking this receipt back would leave a cost without goods, or goods without a cost. Record a return to the supplier instead." })
export const reverseMovement = Norn.action(business, {
  id: "reverse_movement",
  pins: { original: Movement, stock: Stock, provider: Party, receiver: Party },
  produces: { reversal: Movement },
  input: { code: Key },
  refusal: [MissingValue, AlreadyReversed, BelongsToOrder, StockBlocked, NotEnoughStock, CostWouldRemain, StockFull, CostTooHigh],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0, MissingValue),
      Norn.refuseIf(E.or(E.eq(E.len(ctx.provider.code), 0), E.eq(E.len(ctx.receiver.code), 0)), MissingValue),
      Norn.refuseIf(ctx.original.reversed || ctx.original.is_reversal || ctx.original.reason === "conversion" || ctx.original.reason === "making" || ctx.original.reason === "transfer" || ctx.original.reason === "count", AlreadyReversed),
      Norn.refuseIf(ctx.original.order_code !== "" || ctx.original.shipment_code !== "", BelongsToOrder),
      Norn.refuseIf(ctx.stock.blocked, StockBlocked),
      Norn.refuseIf(ctx.original.incoming && ctx.stock.quantity - ctx.stock.held < ctx.original.quantity, NotEnoughStock),
      Norn.refuseIf(Norn.declassify(ctx.original.incoming && (ctx.stock.quantity === ctx.original.quantity ? ctx.stock.stock_cost !== ctx.original.moved_cost : ctx.original.moved_cost > zero && ctx.stock.stock_cost === ctx.original.moved_cost), "business.cost", "cost_would_remain"), CostWouldRemain),
      Norn.refuseIf(!ctx.original.incoming && ctx.stock.quantity + ctx.original.quantity > maxQuantity, StockFull),
      Norn.refuseIf(Norn.declassify(ctx.original.incoming ? ctx.stock.stock_cost < ctx.original.moved_cost :
        ctx.stock.stock_cost + ctx.original.moved_cost > maxCost, "business.cost", "stock_cost_limit"), CostTooHigh),
    ],
    write: {
      original: { reversed: true },
      stock: {
        quantity: ctx.original.incoming ? E.max(ctx.stock.quantity - ctx.original.quantity, zero) : E.min(ctx.stock.quantity + ctx.original.quantity, maxQuantity),
        stock_cost: ctx.original.incoming ? E.max(ctx.stock.stock_cost - ctx.original.moved_cost, zero) : E.min(ctx.stock.stock_cost + ctx.original.moved_cost, maxCost),
        last_change: ctx.input.code,
      },
      reversal: {
        provider: ctx.receiver, receiver: ctx.provider, resource: ctx.stock, reverses: ctx.original, code: ctx.input.code,
        action: ctx.original.action, reason: ctx.original.reason, incoming: !ctx.original.incoming, occurred_at: ctx.now,
        quantity: ctx.original.quantity, unit: ctx.original.unit, currency: null, moved_cost: ctx.original.moved_cost,
        cost_currency: ctx.original.cost_currency, owner_code: ctx.original.owner_code, item_code: ctx.original.item_code, is_reversal: true, reverses_code: ctx.original.code, reversed: false, returned: zero, returned_cost: zero, production_code: "", weight: zero, order_code: "", line_code: "", shipment_code: "", recorded_by: ctx.actor.id,
      },
    },
  }),
})

export const CountOpen = Norn.refusal(business, { code: "count_open", status: "conflict", message: "Another count of this stock is waiting for a decision." })
export const countStock = Norn.action(business, {
  id: "count_stock",
  pins: { stock: Stock },
  produces: { count: StockCount },
  input: { code: Key, counted: Amount },
  refusal: [MissingValue, CountOpen],
  decide: ctx => ({
    refuse: [Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0, MissingValue), Norn.refuseIf(ctx.stock.open_count !== "", CountOpen)],
    write: { stock: { open_count: ctx.input.code }, count: {
      stock: ctx.stock, code: ctx.input.code, expected: ctx.stock.quantity, counted: ctx.input.counted, as_of: ctx.stock.last_change,
      counted_by: ctx.actor.id, counted_at: ctx.now, accepted_by: null, status: "submitted",
    } },
  }),
})

export const BelongsToOrder = Norn.refusal(business, { code: "belongs_to_order", status: "conflict", message: "This movement delivers an order. Record a return instead." })
export const NothingToCorrect = Norn.refusal(business, { code: "nothing_to_correct", status: "conflict", message: "The count matches. Close it without a correction." })

export const CountTooFar = Norn.refusal(business, { code: "count_too_far", status: "precondition", message: "Far more was found than the record can price. Receive it as goods with their cost." })

export const StockMoved = Norn.refusal(business, { code: "stock_moved", status: "conflict", message: "Goods moved since this count. Reject it and count again." })

export const acceptCount = Norn.action(business, {
  id: "accept_count",
  pins: { count: StockCount, stock: Stock, owner: Party },
  produces: { movement: Movement },
  input: { code: Key },
  refusal: [MissingValue, CountClosed, CountedByYou, StockMoved, NothingToCorrect, ItemsDiffer, CountTooFar, NotEnoughStock, StockFull, CostTooHigh],
  decide: ctx => {
    const more = ctx.count.counted > ctx.count.expected
    const difference = E.max(E.max(ctx.count.counted, ctx.count.expected) - E.min(ctx.count.counted, ctx.count.expected), zero)
    const share = E.min(E.div(difference, E.max(ctx.stock.quantity, smallest), { scale: 9, rounding: "half_even" }), farthest)
    const rest = E.max(E.min(difference - share * ctx.stock.quantity, whole), E.dec("-1.000000000000"))
    const finer = E.max(E.min(E.div(rest, E.max(ctx.stock.quantity, smallest), { scale: 18, rounding: "half_even" }), E.dec("0.000000001")), E.dec("-0.000000001"))
    const value = E.if(!more && difference >= ctx.stock.quantity, ctx.stock.stock_cost,
      E.max(E.min(E.round(E.round(ctx.stock.stock_cost * share, 9, "half_even") + E.round(ctx.stock.stock_cost * finer, 9, "half_even"), 6, "half_even"), more ? maxCost : ctx.stock.stock_cost), zero))
    return {
      refuse: [
        Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0, MissingValue),
        Norn.refuseIf(ctx.count.status !== "submitted", CountClosed),
        Norn.refuseIf(ctx.count.counted_by === ctx.actor.id, CountedByYou),
        Norn.refuseIf(ctx.stock.last_change !== ctx.count.as_of, StockMoved),
        Norn.refuseIf(difference === zero, NothingToCorrect),
        Norn.refuseIf(ctx.owner.code !== ctx.stock.owner.code, ItemsDiffer),
        Norn.refuseIf(more && difference > ctx.stock.quantity * 1000, CountTooFar),
        Norn.refuseIf(!more && ctx.stock.quantity - ctx.stock.held < difference, NotEnoughStock),
        Norn.refuseIf(more && ctx.stock.quantity + difference > maxQuantity, StockFull),
        Norn.refuseIf(Norn.declassify(more && ctx.stock.stock_cost + value > maxCost, "business.cost", "stock_cost_limit"), CostTooHigh),
      ],
      write: {
        count: { status: "accepted", accepted_by: ctx.actor.id },
        stock: {
          open_count: "",
          quantity: more ? E.min(ctx.stock.quantity + difference, maxQuantity) : E.max(ctx.stock.quantity - difference, zero),
          stock_cost: more ? E.min(ctx.stock.stock_cost + value, maxCost) : E.max(ctx.stock.stock_cost - value, zero),
          last_change: ctx.input.code,
        },
        movement: {
          provider: ctx.owner, receiver: ctx.owner, resource: ctx.stock, code: ctx.input.code, action: more ? "produce" : "consume", reason: "count",
          incoming: more, occurred_at: ctx.now, quantity: E.max(difference, smallest), unit: ctx.stock.unit, currency: null,
          moved_cost: value, cost_currency: ctx.stock.cost_currency, owner_code: ctx.stock.owner.code, item_code: ctx.stock.item.code, is_reversal: false, reverses_code: "", reversed: false, returned: zero, returned_cost: zero, production_code: "", weight: zero, order_code: "", line_code: "", shipment_code: "", recorded_by: ctx.actor.id,
        },
      },
    }
  },
})

export const CountDiffers = Norn.refusal(business, { code: "count_differs", status: "conflict", message: "The count differs. Accept the correction or reject the count." })

export const confirmCount = Norn.action(business, {
  id: "confirm_count",
  pins: { count: StockCount, stock: Stock },
  refusal: [CountClosed, CountedByYou, StockMoved, CountDiffers],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(ctx.count.status !== "submitted" || ctx.stock.open_count !== ctx.count.code, CountClosed),
      Norn.refuseIf(ctx.count.counted_by === ctx.actor.id, CountedByYou),
      Norn.refuseIf(ctx.stock.last_change !== ctx.count.as_of, StockMoved),
      Norn.refuseIf(ctx.count.counted !== ctx.count.expected, CountDiffers),
    ],
    write: { count: { status: "accepted", accepted_by: ctx.actor.id }, stock: { open_count: "" } },
  }),
})

export const rejectCount = Norn.action(business, {
  id: "reject_count",
  pins: { count: StockCount, stock: Stock },
  refusal: [CountClosed, CountedByYou],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(ctx.count.status !== "submitted" || ctx.stock.open_count !== ctx.count.code, CountClosed),
      Norn.refuseIf(ctx.count.counted_by === ctx.actor.id, CountedByYou),
    ],
    write: { count: { status: "rejected", accepted_by: ctx.actor.id }, stock: { open_count: "" } },
  }),
})

export const retireItem = Norn.action(business, {
  id: "retire_item",
  pins: { item: Item },
  refusal: [Inactive],
  decide: ctx => ({
    refuse: [Norn.refuseIf(!ctx.item.active, Inactive)],
    write: { item: { active: false } },
  }),
})

export const brandItem = Norn.action(business, {
  id: "brand_item",
  pins: { brand_owner: Party, item: Item },
  refusal: [Inactive],
  decide: ctx => ({
    refuse: [Norn.refuseIf(!ctx.item.active || !ctx.brand_owner.active, Inactive)],
    write: { item: { brand: ctx.brand_owner } },
  }),
})
