import { E, Norn, T } from "@norn/authoring/v2"
import { Actor, business, Code, cost, Cost, Inactive, Key, MissingValue, Moved } from "./base.ts"
import { Party } from "./parties.ts"
import { CostTooHigh, Item, maxCost, maxQuantity, Movement, NotEnoughStock, smallest, Stock, StockBlocked, StockFull, whole, zero } from "./stock.ts"

const Weight = T.decimal({ scale: 6, lo: "0.000000", hi: "1000000000.000000" })

export const RecipePart = Norn.object(business, {
  name: "RecipePart",
  implements: ["canon.Catalog"],
  properties: {
    id: T.text({ maxBytes: 64 }),
    code: T.text({ maxBytes: 64 }),
    label: T.text({ maxBytes: 160 }),
    product_code: Key,
    material_code: Key,
    quantity: Moved,
    unit: T.text({ maxBytes: 32 }),
    waste_bps: T.int({ lo: 0, hi: 10000 }),
    active: T.bool(),
    closed_code: Key,
  },
  links: { product: T.link(Item, "one"), material: T.link(Item, "one") },
  unique: [["code"], ["product_code", "material_code", "closed_code"]],
})
export const RecipeLoops = Norn.refusal(business, { code: "recipe_loops", status: "invalid", message: "A product cannot be made of itself or of a service." })
export const addRecipePart = Norn.action(business, {
  id: "add_recipe_part",
  pins: { product: Item, material: Item },
  produces: { part: RecipePart },
  input: { code: Key, quantity: Moved, waste_bps: RecipePart.properties.waste_bps },
  refusal: [MissingValue, Inactive, RecipeLoops],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0, MissingValue),
      Norn.refuseIf(!ctx.product.active || !ctx.material.active, Inactive),
      Norn.refuseIf(ctx.product.code === ctx.material.code || ctx.material.kind === "service" || ctx.product.kind === "service", RecipeLoops),
    ],
    write: { part: {
      product: ctx.product, material: ctx.material, id: ctx.input.code, code: ctx.input.code, label: ctx.material.label, product_code: ctx.product.code, material_code: ctx.material.code,
      quantity: ctx.input.quantity, unit: ctx.material.unit, waste_bps: ctx.input.waste_bps, active: true, closed_code: "",
    } },
  }),
})
export const retireRecipePart = Norn.action(business, {
  id: "retire_recipe_part",
  pins: { part: RecipePart },
  refusal: [Inactive],
  decide: ctx => ({
    refuse: [Norn.refuseIf(!ctx.part.active, Inactive)],
    write: { part: { active: false, closed_code: ctx.part.code } },
  }),
})

export const Production = Norn.object(business, {
  name: "Production",
  implements: ["core.Process"],
  distinctFrom: [{ target: "business.Conversion", reason: "Several materials become one product over time." }],
  properties: {
    code: Code,
    product_code: Key,
    product_unit: T.text({ maxBytes: 32 }),
    maker_code: Key,
    planned: Moved,
    made: Weight,
    cost_so_far: T.protected(cost, Cost),
    cost_currency: T.currency(),
    weight_unit: T.text({ maxBytes: 32 }),
    weight_in: Weight,
    weight_out: Weight,
    weight_lost: Weight,
    loss_reason: T.text({ maxBytes: 240 }),
    materials: T.int({ lo: 0, hi: 100000 }),
    opened_by: Actor,
  },
  links: { product: T.link(Item, "one"), maker: T.link(Party, "one") },
  unique: [["code"]],
  invariants: { weight_adds_up: row => row.weight_out + row.weight_lost <= row.weight_in },
  lifecycle: { states: ["open", "finished", "cancelled"], initial: "open", endings: { finished: "completed", cancelled: "cancelled" } },
})
export const ProductionClosed = Norn.refusal(business, { code: "production_closed", status: "conflict", message: "This production is not in a state that allows this." })
export const NotThisProduct = Norn.refusal(business, { code: "not_this_product", status: "precondition", message: "This stock has another item, owner or currency." })
export const WeightGained = Norn.refusal(business, { code: "weight_gained", status: "precondition", message: "The weights do not fit the quantities, more came out than went in or was planned, or a loss has no reason." })

export const NotTheRecipe = Norn.refusal(business, { code: "not_the_recipe", status: "precondition", message: "The recipe does not call for this, or not for that much. More than the recipe needs a reason." })

export const openProduction = Norn.action(business, {
  id: "open_production",
  pins: { maker: Party, product: Item },
  produces: { production: Production },
  input: { code: Key, planned: Moved, cost_currency: T.currency(), weight_unit: Production.properties.weight_unit },
  refusal: [MissingValue, Inactive],
  decide: ctx => ({
    refuse: [Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0, MissingValue), Norn.refuseIf(!ctx.product.active || !ctx.maker.active || ctx.product.kind === "service", Inactive)],
    write: { production: {
      product: ctx.product, maker: ctx.maker, code: ctx.input.code, product_code: ctx.product.code, product_unit: ctx.product.unit, maker_code: ctx.maker.code, planned: ctx.input.planned, made: zero, cost_so_far: zero,
      cost_currency: ctx.input.cost_currency, weight_unit: ctx.input.weight_unit, weight_in: zero, weight_out: zero, weight_lost: zero, loss_reason: "", materials: 0, opened_by: ctx.actor.id, status: "open",
    } },
  }),
})

export const useMaterial = Norn.action(business, {
  id: "use_material",
  pins: { production: Production, part: RecipePart, stock: Stock, maker: Party },
  produces: { movement: Movement },
  input: { code: Key, quantity: Moved, weight: Weight, reason: T.text({ maxBytes: 240 }) },
  refusal: [ProductionClosed, NotThisProduct, NotTheRecipe, WeightGained, StockBlocked, NotEnoughStock, StockFull, CostTooHigh],
  decide: ctx => {
    const taken = E.if(ctx.input.quantity >= ctx.stock.quantity, ctx.stock.stock_cost,
      E.min(ctx.stock.stock_cost, E.round(ctx.stock.stock_cost * E.min(E.div(ctx.input.quantity, E.max(ctx.stock.quantity, smallest), { scale: 12, rounding: "half_even" }), whole), 6, "half_even")))
    return {
      refuse: [
        Norn.refuseIf(ctx.production.status !== "open", ProductionClosed),
        Norn.refuseIf(ctx.production.materials >= 100000, ProductionClosed),
        Norn.refuseIf(ctx.maker.code !== ctx.production.maker_code || ctx.stock.owner.code !== ctx.maker.code || ctx.stock.item.code === ctx.production.product_code || ctx.stock.cost_currency !== ctx.production.cost_currency, NotThisProduct),
        Norn.refuseIf(!ctx.part.active || ctx.part.product_code !== ctx.production.product_code || ctx.part.material_code !== ctx.stock.item.code || (E.len(E.trim(ctx.input.reason)) === 0 &&
          ctx.input.quantity > E.div(ctx.part.quantity * ctx.production.planned * (ctx.part.waste_bps + 10000), 10000, { scale: 6, rounding: "half_even" })), NotTheRecipe),
        Norn.refuseIf(ctx.stock.item.unit === ctx.production.weight_unit && ctx.input.weight !== ctx.input.quantity, WeightGained),
        Norn.refuseIf(ctx.stock.blocked, StockBlocked),
        Norn.refuseIf(ctx.stock.quantity - ctx.stock.held < ctx.input.quantity, NotEnoughStock),
        Norn.refuseIf(ctx.production.weight_in + ctx.input.weight > maxQuantity, StockFull),
        Norn.refuseIf(Norn.declassify(ctx.production.cost_so_far + taken > maxCost, "business.cost", "stock_cost_limit"), CostTooHigh),
      ],
      write: {
        production: { cost_so_far: E.min(ctx.production.cost_so_far + taken, maxCost), weight_in: E.min(ctx.production.weight_in + ctx.input.weight, maxQuantity), materials: E.min(ctx.production.materials + 1, 100000) },
        stock: { quantity: E.max(ctx.stock.quantity - ctx.input.quantity, zero), stock_cost: E.max(ctx.stock.stock_cost - taken, zero) },
        movement: {
          provider: ctx.maker, receiver: ctx.maker, resource: ctx.stock, code: ctx.input.code, action: "consume", reason: "making", incoming: false, occurred_at: ctx.now, quantity: ctx.input.quantity, unit: ctx.stock.unit,
          currency: null, moved_cost: taken, cost_currency: ctx.stock.cost_currency, owner_code: ctx.stock.owner.code, item_code: ctx.stock.item.code, is_reversal: false, reverses_code: "", reversed: false, returned: zero, returned_cost: zero, order_code: "", shipment_code: "", recorded_by: ctx.actor.id,
        },
      },
    }
  },
})

export const finishProduction = Norn.action(business, {
  id: "finish_production",
  pins: { production: Production, stock: Stock, maker: Party },
  produces: { movement: Movement },
  input: { code: Key, made: Moved, weight_out: Weight, loss_reason: Production.properties.loss_reason },
  refusal: [ProductionClosed, NotThisProduct, WeightGained, StockBlocked, StockFull, CostTooHigh],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(ctx.production.status !== "open", ProductionClosed),
      Norn.refuseIf(ctx.production.materials === 0, ProductionClosed),
      Norn.refuseIf(ctx.maker.code !== ctx.production.maker_code || ctx.stock.owner.code !== ctx.maker.code || ctx.stock.item.code !== ctx.production.product_code || ctx.stock.cost_currency !== ctx.production.cost_currency, NotThisProduct),
      Norn.refuseIf(ctx.input.weight_out > ctx.production.weight_in || ((ctx.input.weight_out < ctx.production.weight_in || ctx.input.made < ctx.production.planned) && E.len(E.trim(ctx.input.loss_reason)) === 0), WeightGained),
      Norn.refuseIf(ctx.input.made > ctx.production.planned || (ctx.production.product_unit === ctx.production.weight_unit && ctx.input.weight_out !== ctx.input.made), WeightGained),
      Norn.refuseIf(ctx.stock.blocked, StockBlocked),
      Norn.refuseIf(ctx.stock.quantity + ctx.input.made > maxQuantity, StockFull),
      Norn.refuseIf(Norn.declassify(ctx.stock.stock_cost + ctx.production.cost_so_far > maxCost, "business.cost", "stock_cost_limit"), CostTooHigh),
    ],
    write: {
      production: { status: "finished", made: ctx.input.made, weight_out: ctx.input.weight_out, weight_lost: E.max(ctx.production.weight_in - ctx.input.weight_out, zero), loss_reason: ctx.input.loss_reason },
      stock: { quantity: E.min(ctx.stock.quantity + ctx.input.made, maxQuantity), stock_cost: E.min(ctx.stock.stock_cost + ctx.production.cost_so_far, maxCost) },
      movement: {
        provider: ctx.maker, receiver: ctx.maker, resource: ctx.stock, code: ctx.input.code, action: "produce", reason: "making", incoming: true, occurred_at: ctx.now, quantity: ctx.input.made, unit: ctx.stock.unit,
        currency: null, moved_cost: ctx.production.cost_so_far, cost_currency: ctx.stock.cost_currency, owner_code: ctx.stock.owner.code, item_code: ctx.stock.item.code, is_reversal: false, reverses_code: "", reversed: false, returned: zero, returned_cost: zero, order_code: "", shipment_code: "", recorded_by: ctx.actor.id,
      },
    },
  }),
})

export const cancelProduction = Norn.action(business, {
  id: "cancel_production",
  pins: { production: Production },
  refusal: [ProductionClosed],
  decide: ctx => ({
    refuse: [Norn.refuseIf(ctx.production.status !== "open", ProductionClosed), Norn.refuseIf(ctx.production.materials > 0, ProductionClosed)],
    write: { production: { status: "cancelled" } },
  }),
})
