import { E, Norn, T } from "@norn/authoring/v2"
import { Actor, business, Code, contact, Inactive, Key, MissingValue } from "./base.ts"
import { Payment, PaymentUsed } from "./cash.ts"
import { Order } from "./orders.ts"
import { Party } from "./parties.ts"
import { Movement } from "./stock.ts"

const Collected = T.decimal({
  scale: 2, lo: "0.00", hi: "10000000000.00",
  currencySource: { property: "currency" }, additivity: { kind: "additive" },
})

export const Shipment = Norn.object(business, {
  name: "Shipment",
  implements: ["core.Process"],
  properties: {
    code: Code,
    order_code: Key,
    carrier_code: Key,
    ship_to: T.protected(contact, T.text({ maxBytes: 480 })),
    tracking_code: Key,
    packages: T.int({ lo: 1, hi: 1000 }),
    weight: T.decimal({ scale: 6, lo: "0.000000", hi: "1000000000.000000" }),
    weight_unit: T.text({ maxBytes: 32 }),
    contents: T.int({ lo: 0, hi: 10000 }),
    collect_amount: Collected,
    currency: T.currency(),
    collected_by: Key,
    shipped_at: T.option(T.instant()),
    ended_at: T.option(T.instant()),
    closing_reason: T.text({ maxBytes: 240 }),
    packed_by: Actor,
  },
  links: { order: T.link(Order, "one"), carrier: T.link(Party, "one") },
  unique: [["code"]],
  lifecycle: {
    states: ["packing", "shipped", "delivered", "failed", "cancelled"], initial: "packing",
    endings: { delivered: "completed", failed: "breached_visible", cancelled: "cancelled" },
  },
})

export const ShipmentClosed = Norn.refusal(business, { code: "shipment_closed", status: "conflict", message: "The state of this shipment does not allow this." })
export const NotThisOrder = Norn.refusal(business, { code: "not_this_order", status: "precondition", message: "These goods or this money do not belong to the shipment's order." })
export const AlreadyPacked = Norn.refusal(business, { code: "already_packed", status: "conflict", message: "These goods are already in a shipment." })
export const ShipmentEmpty = Norn.refusal(business, { code: "shipment_empty", status: "precondition", message: "There is nothing in this shipment." })
export const NotEmpty = Norn.refusal(business, { code: "not_empty", status: "precondition", message: "Take everything out of the shipment first." })
export const AlreadyCollected = Norn.refusal(business, { code: "already_collected", status: "conflict", message: "There is nothing left to collect for this shipment." })

export const openShipment = Norn.action(business, {
  id: "open_shipment",
  pins: { order: Order, carrier: Party },
  produces: { shipment: Shipment },
  input: { code: Key, ship_to: T.text({ maxBytes: 480 }), packages: Shipment.properties.packages, weight: Shipment.properties.weight, weight_unit: Shipment.properties.weight_unit, collect_amount: T.decimal({ scale: 2, lo: "0.00", hi: "10000000000.00" }) },
  refusal: [MissingValue, Inactive, NotThisOrder],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(E.eq(E.len(E.trim(ctx.input.code)), 0) || E.eq(E.len(E.trim(ctx.input.ship_to)), 0) || (ctx.input.weight > E.dec("0.000000") && E.len(E.trim(ctx.input.weight_unit)) === 0), MissingValue),
      Norn.refuseIf(!ctx.carrier.active, Inactive),
      Norn.refuseIf(ctx.order.kind !== "sale" || (ctx.order.status !== "promised" && ctx.order.status !== "fulfilled"), NotThisOrder),
    ],
    write: { shipment: {
      order: ctx.order, carrier: ctx.carrier, code: ctx.input.code, order_code: ctx.order.code, carrier_code: ctx.carrier.code, ship_to: ctx.input.ship_to, tracking_code: "",
      packages: ctx.input.packages, weight: ctx.input.weight, weight_unit: ctx.input.weight_unit, contents: 0, collect_amount: ctx.input.collect_amount, currency: ctx.order.currency_code, collected_by: "",
      closing_reason: "", packed_by: ctx.actor.id, status: "packing",
    } },
  }),
})

export const NotThePacker = Norn.refusal(business, { code: "not_the_packer", status: "permission", message: "Only the person who opened this shipment packs it." })
export const packGoods = Norn.action(business, {
  id: "pack_goods",
  pins: { shipment: Shipment, movement: Movement },
  refusal: [ShipmentClosed, NotThePacker, NotThisOrder, AlreadyPacked],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(ctx.shipment.status !== "packing", ShipmentClosed),
      Norn.refuseIf(ctx.shipment.contents >= 10000, ShipmentClosed),
      Norn.refuseIf(ctx.shipment.packed_by !== ctx.actor.id, NotThePacker),
      Norn.refuseIf(E.orElse(ctx.movement.order_code, "") !== ctx.shipment.order_code || ctx.movement.reason !== "sale" || ctx.movement.reversed || ctx.movement.is_reversal || ctx.movement.returned > E.dec("0.000000"), NotThisOrder),
      Norn.refuseIf(E.orElse(ctx.movement.shipment_code, "") !== "", AlreadyPacked),
    ],
    write: { shipment: { contents: E.min(ctx.shipment.contents + 1, 10000) }, movement: { shipment_code: ctx.shipment.code } },
  }),
})

export const unpackGoods = Norn.action(business, {
  id: "unpack_goods",
  pins: { shipment: Shipment, movement: Movement },
  refusal: [ShipmentClosed, NotThePacker, NotThisOrder],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(ctx.shipment.status !== "packing" && ctx.shipment.status !== "failed", ShipmentClosed),
      Norn.refuseIf(ctx.shipment.status === "packing" && ctx.shipment.packed_by !== ctx.actor.id, NotThePacker),
      Norn.refuseIf(E.orElse(ctx.movement.shipment_code, "") !== ctx.shipment.code, NotThisOrder),
    ],
    write: { shipment: { contents: E.max(ctx.shipment.contents - 1, 0) }, movement: { shipment_code: "" } },
  }),
})

export const shipOut = Norn.action(business, {
  id: "ship_out",
  pins: { shipment: Shipment },
  input: { tracking_code: Key },
  refusal: [ShipmentClosed, ShipmentEmpty],
  decide: ctx => ({
    refuse: [Norn.refuseIf(ctx.shipment.status !== "packing", ShipmentClosed), Norn.refuseIf(ctx.shipment.contents === 0, ShipmentEmpty)],
    write: { shipment: { status: "shipped", tracking_code: ctx.input.tracking_code, shipped_at: ctx.now } },
  }),
})

export const confirmDelivery = Norn.action(business, {
  id: "confirm_delivery",
  pins: { shipment: Shipment },
  refusal: [ShipmentClosed],
  decide: ctx => ({
    refuse: [Norn.refuseIf(ctx.shipment.status !== "shipped", ShipmentClosed)],
    write: { shipment: { status: "delivered", ended_at: ctx.now } },
  }),
})

export const failDelivery = Norn.action(business, {
  id: "fail_delivery",
  pins: { shipment: Shipment },
  input: { reason: T.text({ maxBytes: 240 }) },
  refusal: [MissingValue, ShipmentClosed],
  decide: ctx => ({
    refuse: [Norn.refuseIf(E.eq(E.len(E.trim(ctx.input.reason)), 0), MissingValue), Norn.refuseIf(ctx.shipment.status !== "shipped", ShipmentClosed)],
    write: { shipment: { status: "failed", ended_at: ctx.now, closing_reason: ctx.input.reason } },
  }),
})

export const cancelShipment = Norn.action(business, {
  id: "cancel_shipment",
  pins: { shipment: Shipment },
  refusal: [ShipmentClosed, NotEmpty],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(ctx.shipment.status !== "packing", ShipmentClosed),
      Norn.refuseIf(ctx.shipment.contents > 0, NotEmpty),
    ],
    write: { shipment: { status: "cancelled" } },
  }),
})

export const matchCollection = Norn.action(business, {
  id: "match_collection",
  pins: { shipment: Shipment, order: Order, payment: Payment },
  refusal: [ShipmentClosed, AlreadyCollected, NotThisOrder],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(ctx.shipment.status !== "delivered", ShipmentClosed),
      Norn.refuseIf(ctx.shipment.collected_by !== "" || ctx.shipment.collect_amount === E.dec("0.00") || E.orElse(ctx.payment.shipment_code, "") !== "" || ctx.payment.allocated > E.dec("0.00"), AlreadyCollected),
      Norn.refuseIf(ctx.order.code !== ctx.shipment.order_code || !ctx.payment.incoming || ctx.payment.is_refund || ctx.payment.reversed || ctx.payment.is_reversal || ctx.payment.provider.code !== ctx.order.receiver.code ||
        ctx.payment.receiver.code !== ctx.order.provider.code || ctx.payment.quantity !== ctx.shipment.collect_amount || ctx.payment.currency_code !== ctx.shipment.currency, NotThisOrder),
    ],
    write: { shipment: { collected_by: ctx.payment.code }, payment: { shipment_code: ctx.shipment.code, order_code: ctx.order.code } },
  }),
})

export const unmatchCollection = Norn.action(business, {
  id: "unmatch_collection",
  pins: { shipment: Shipment, payment: Payment },
  refusal: [NotThisOrder, PaymentUsed],
  decide: ctx => ({
    refuse: [Norn.refuseIf(ctx.shipment.collected_by === "" || ctx.shipment.collected_by !== ctx.payment.code || E.orElse(ctx.payment.shipment_code, "") !== ctx.shipment.code, NotThisOrder), Norn.refuseIf(ctx.payment.allocated > E.dec("0.00"), PaymentUsed)],
    write: { shipment: { collected_by: "" }, payment: { shipment_code: "", order_code: "" } },
  }),
})
