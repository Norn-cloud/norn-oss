import { E, Norn, T } from "@norn/authoring/v2"
import { Actor, business, Code, Cost, cost, Inactive, Key, MissingValue, Moment, Moved, NotYet, When } from "./base.ts"
import { BookValue } from "./books.ts"
import { Party } from "./parties.ts"
import { AlreadyReversed, CostTooHigh, Item, maxCost, maxQuantity, Movement, NotEnoughStock, smallest, Stock, StockBlocked, StockFull, whole, zero } from "./stock.ts"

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
      Norn.refuseIf(ctx.product.recipe_parts >= 1000 || !ctx.product.active || !ctx.material.active, Inactive),
      Norn.refuseIf(ctx.product.code === ctx.material.code || ctx.material.kind === "service" || ctx.product.kind === "service", RecipeLoops),
    ],
    write: { product: { recipe_parts: E.min(ctx.product.recipe_parts + 1, 1000), recipe_version: E.min(ctx.product.recipe_version + 1, 1000000000) }, part: {
      product: ctx.product, material: ctx.material, id: ctx.input.code, code: ctx.input.code, label: ctx.material.label, product_code: ctx.product.code, material_code: ctx.material.code,
      quantity: ctx.input.quantity, unit: ctx.material.unit, waste_bps: ctx.input.waste_bps, active: true, closed_code: "",
    } },
  }),
})
export const retireRecipePart = Norn.action(business, {
  id: "retire_recipe_part",
  pins: { part: RecipePart, product: Item },
  refusal: [Inactive],
  decide: ctx => ({
    refuse: [Norn.refuseIf(!ctx.part.active, Inactive)],
    write: { product: { recipe_parts: E.max(ctx.product.recipe_parts - 1, 0), recipe_version: E.min(ctx.product.recipe_version + 1, 1000000000) }, part: { active: false, closed_code: ctx.part.code } },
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
    recipe_version: T.int({ lo: 0, hi: 1000000000 }),
    works: T.int({ lo: 0, hi: 100000 }),
    works_open: T.int({ lo: 0, hi: 100000 }),
    parts_needed: T.int({ lo: 0, hi: 1000 }),
    parts_planned: T.int({ lo: 0, hi: 1000 }),
    parts_open: T.int({ lo: 0, hi: 1000 }),
    opened_by: Actor,
  },
  links: { product: T.link(Item, "one"), maker: T.link(Party, "one") },
  unique: [["code"]],
  invariants: { weight_adds_up: row => row.weight_out + row.weight_lost <= row.weight_in },
  lifecycle: { states: ["open", "finished", "scrapped", "cancelled"], initial: "open", endings: { finished: "completed", scrapped: "breached_visible", cancelled: "cancelled" } },
})
export const WorkOpen = Norn.refusal(business, { code: "work_open", status: "precondition", message: "Confirm or drop the stated work costs first." })
export const ProductionClosed = Norn.refusal(business, { code: "production_closed", status: "conflict", message: "This production is not in a state that allows this." })
export const NotThisProduct = Norn.refusal(business, { code: "not_this_product", status: "precondition", message: "This stock has another item, owner or currency." })
export const WeightGained = Norn.refusal(business, { code: "weight_gained", status: "precondition", message: "The weights do not fit the quantities, more weight came out than went in, or a loss or another amount than planned has no reason." })

export const NotTheRecipe = Norn.refusal(business, { code: "not_the_recipe", status: "precondition", message: "The recipe does not call for this, or part of it was not used. More or less than the recipe needs a reason." })

export const NotTheMaker = Norn.refusal(business, { code: "not_the_maker", status: "permission", message: "Only the person who opened this production books its materials." })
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
      cost_currency: ctx.input.cost_currency, weight_unit: ctx.input.weight_unit, weight_in: zero, weight_out: zero, weight_lost: zero, loss_reason: "", materials: 0, works_open: 0, recipe_version: ctx.product.recipe_version, works: 0, parts_needed: ctx.product.recipe_parts, parts_planned: 0, parts_open: 0, opened_by: ctx.actor.id, status: "open",
    } },
  }),
})

export const MaterialNeed = Norn.object(business, {
  name: "MaterialNeed",
  implements: ["core.Process"],
  distinctFrom: [{ target: "business.RecipePart", reason: "What one production still needs, not what the recipe says." }],
  properties: {
    code: Code,
    production_code: Key,
    material_code: Key,
    unit: T.text({ maxBytes: 32 }),
    needed: Weight,
    most: Weight,
    used: Weight,
  },
  links: { production: T.link(Production, "one"), part: T.link(RecipePart, "one") },
  unique: [["code"], ["production_code", "material_code"]],
})
export const RecipeChanged = Norn.refusal(business, { code: "recipe_changed", status: "conflict", message: "The recipe changed since this production was opened. Give its materials back, cancel it and open a new one, or finish it with a reason." })

export const planMaterial = Norn.action(business, {
  id: "plan_material",
  pins: { part: RecipePart, production: Production },
  produces: { need: MaterialNeed },
  input: { code: Key },
  refusal: [MissingValue, ProductionClosed, NotTheMaker, NotTheRecipe, RecipeChanged, StockFull],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0, MissingValue),
      Norn.refuseIf(ctx.production.status !== "open" || ctx.production.parts_planned >= 1000 || ctx.production.parts_open >= 1000, ProductionClosed),
      Norn.refuseIf(ctx.production.opened_by !== ctx.actor.id, NotTheMaker),
      Norn.refuseIf(!ctx.part.active || ctx.part.product_code !== ctx.production.product_code, NotTheRecipe),
      Norn.refuseIf(ctx.part.product.recipe_version !== ctx.production.recipe_version, RecipeChanged),
      Norn.refuseIf(E.div(ctx.part.quantity * ctx.production.planned * (ctx.part.waste_bps + 10000), 10000, { scale: 6, rounding: "half_even" }) > maxQuantity, StockFull),
    ],
    write: {
      production: { parts_planned: E.min(ctx.production.parts_planned + 1, 1000), parts_open: E.min(ctx.production.parts_open + 1, 1000) },
      need: {
        production: ctx.production, part: ctx.part, code: ctx.input.code, production_code: ctx.production.code, material_code: ctx.part.material_code, unit: ctx.part.unit,
        needed: E.max(E.min(E.round(ctx.part.quantity * ctx.production.planned, 6, "half_even"), maxQuantity), smallest), used: zero,
        most: E.max(E.min(E.div(ctx.part.quantity * ctx.production.planned * (ctx.part.waste_bps + 10000), 10000, { scale: 6, rounding: "half_even" }), maxQuantity), smallest),
      },
    },
  }),
})

export const useMaterial = Norn.action(business, {
  id: "use_material",
  pins: { need: MaterialNeed, production: Production, stock: Stock, maker: Party },
  produces: { movement: Movement },
  input: { code: Key, quantity: Moved, weight: Weight, reason: T.text({ maxBytes: 240 }), happened_at: When },
  refusal: [MissingValue, NotYet, ProductionClosed, NotTheMaker, NotThisProduct, NotTheRecipe, WeightGained, StockBlocked, NotEnoughStock, StockFull, CostTooHigh],
  decide: ctx => {
    const taken = E.if(ctx.input.quantity >= ctx.stock.quantity, ctx.stock.stock_cost,
      E.min(ctx.stock.stock_cost, E.round(ctx.stock.stock_cost * E.min(E.div(ctx.input.quantity, E.max(ctx.stock.quantity, smallest), { scale: 12, rounding: "half_even" }), whole), 6, "half_even")))
    return {
      refuse: [
        Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0, MissingValue),
        Norn.refuseIf(E.orElse(ctx.input.happened_at, ctx.now) > ctx.now, NotYet),
        Norn.refuseIf(ctx.production.status !== "open", ProductionClosed),
        Norn.refuseIf(ctx.production.materials >= 100000, ProductionClosed),
        Norn.refuseIf(ctx.production.opened_by !== ctx.actor.id, NotTheMaker),
        Norn.refuseIf(ctx.maker.code !== ctx.production.maker_code || ctx.stock.owner.code !== ctx.maker.code || ctx.stock.item.code === ctx.production.product_code || ctx.stock.cost_currency !== ctx.production.cost_currency, NotThisProduct),
        Norn.refuseIf(ctx.need.production_code !== ctx.production.code || ctx.need.material_code !== ctx.stock.item.code || (E.len(E.trim(ctx.input.reason)) === 0 && ctx.need.used + ctx.input.quantity > ctx.need.most), NotTheRecipe),
        Norn.refuseIf(ctx.stock.item.unit === ctx.production.weight_unit && ctx.input.weight !== ctx.input.quantity, WeightGained),
        Norn.refuseIf(ctx.stock.blocked, StockBlocked),
        Norn.refuseIf(ctx.stock.quantity - ctx.stock.held < ctx.input.quantity, NotEnoughStock),
        Norn.refuseIf(ctx.production.weight_in + ctx.input.weight > maxQuantity || ctx.need.used + ctx.input.quantity > maxQuantity, StockFull),
        Norn.refuseIf(Norn.declassify(ctx.production.cost_so_far + taken > maxCost, "business.cost", "stock_cost_limit"), CostTooHigh),
      ],
      write: {
        production: { cost_so_far: E.min(ctx.production.cost_so_far + taken, maxCost), weight_in: E.min(ctx.production.weight_in + ctx.input.weight, maxQuantity), materials: E.min(ctx.production.materials + 1, 100000), parts_open: ctx.need.used < ctx.need.needed && ctx.need.used + ctx.input.quantity >= ctx.need.needed ? E.max(ctx.production.parts_open - 1, 0) : ctx.production.parts_open },
        need: { used: E.min(ctx.need.used + ctx.input.quantity, maxQuantity) },
        stock: { quantity: E.max(ctx.stock.quantity - ctx.input.quantity, zero), stock_cost: E.max(ctx.stock.stock_cost - taken, zero), last_change: ctx.input.code },
        movement: {
          provider: ctx.maker, receiver: ctx.maker, resource: ctx.stock, code: ctx.input.code, action: "consume", reason: "making", incoming: false, occurred_at: E.orElse(ctx.input.happened_at, ctx.now), quantity: ctx.input.quantity, unit: ctx.stock.unit,
          currency: null, moved_cost: taken, cost_currency: ctx.stock.cost_currency, owner_code: ctx.stock.owner.code, item_code: ctx.stock.item.code, is_reversal: false, reverses_code: "", reversed: false, returned: zero, returned_cost: zero, production_code: ctx.production.code, weight: ctx.input.weight, order_code: "", line_code: "", shipment_code: "", recorded_by: ctx.actor.id,
        },
      },
    }
  },
})

export const finishProduction = Norn.action(business, {
  id: "finish_production",
  pins: { production: Production, stock: Stock, maker: Party },
  produces: { movement: Movement },
  input: { code: Key, made: Moved, weight_out: Weight, loss_reason: Production.properties.loss_reason, happened_at: When },
  refusal: [MissingValue, NotYet, ProductionClosed, WorkOpen, NotThisProduct, NotTheRecipe, WeightGained, StockBlocked, StockFull, CostTooHigh],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0, MissingValue),
      Norn.refuseIf(E.orElse(ctx.input.happened_at, ctx.now) > ctx.now, NotYet),
      Norn.refuseIf(ctx.production.status !== "open", ProductionClosed),
      Norn.refuseIf(ctx.production.works_open > 0, WorkOpen),
      Norn.refuseIf(ctx.production.materials === 0, ProductionClosed),
      Norn.refuseIf(ctx.maker.code !== ctx.production.maker_code || ctx.stock.owner.code !== ctx.maker.code || ctx.stock.item.code !== ctx.production.product_code || ctx.stock.cost_currency !== ctx.production.cost_currency, NotThisProduct),
      Norn.refuseIf((ctx.production.parts_planned < ctx.production.parts_needed || ctx.production.parts_open > 0) && E.len(E.trim(ctx.input.loss_reason)) === 0, NotTheRecipe),
      Norn.refuseIf(ctx.input.weight_out > ctx.production.weight_in || ((ctx.input.weight_out < ctx.production.weight_in || ctx.input.made !== ctx.production.planned) && E.len(E.trim(ctx.input.loss_reason)) === 0), WeightGained),
      Norn.refuseIf(ctx.production.product_unit === ctx.production.weight_unit && ctx.input.weight_out !== ctx.input.made, WeightGained),
      Norn.refuseIf(ctx.stock.blocked, StockBlocked),
      Norn.refuseIf(ctx.stock.quantity + ctx.input.made > maxQuantity, StockFull),
      Norn.refuseIf(Norn.declassify(ctx.stock.stock_cost + ctx.production.cost_so_far > maxCost, "business.cost", "stock_cost_limit"), CostTooHigh),
    ],
    write: {
      production: { status: "finished", made: ctx.input.made, weight_out: ctx.input.weight_out, weight_lost: E.max(ctx.production.weight_in - ctx.input.weight_out, zero), loss_reason: ctx.input.loss_reason },
      stock: { quantity: E.min(ctx.stock.quantity + ctx.input.made, maxQuantity), stock_cost: E.min(ctx.stock.stock_cost + ctx.production.cost_so_far, maxCost), last_change: ctx.input.code },
      movement: {
        provider: ctx.maker, receiver: ctx.maker, resource: ctx.stock, code: ctx.input.code, action: "produce", reason: "making", incoming: true, occurred_at: E.orElse(ctx.input.happened_at, ctx.now), quantity: ctx.input.made, unit: ctx.stock.unit,
        currency: null, moved_cost: ctx.production.cost_so_far, cost_currency: ctx.stock.cost_currency, owner_code: ctx.stock.owner.code, item_code: ctx.stock.item.code, is_reversal: false, reverses_code: "", reversed: false, returned: zero, returned_cost: zero, production_code: ctx.production.code, weight: ctx.input.weight_out, order_code: "", line_code: "", shipment_code: "", recorded_by: ctx.actor.id,
      },
    },
  }),
})

export const cancelProduction = Norn.action(business, {
  id: "cancel_production",
  pins: { production: Production },
  refusal: [ProductionClosed],
  decide: ctx => ({
    refuse: [Norn.refuseIf(ctx.production.status !== "open", ProductionClosed), Norn.refuseIf(ctx.production.materials > 0 || ctx.production.works > 0, ProductionClosed)],
    write: { production: { status: "cancelled" } },
  }),
})

export const returnMaterial = Norn.action(business, {
  id: "return_material",
  pins: { original: Movement, need: MaterialNeed, production: Production, stock: Stock, maker: Party },
  produces: { reversal: Movement },
  input: { code: Key },
  refusal: [MissingValue, ProductionClosed, NotTheMaker, NotThisProduct, AlreadyReversed, StockBlocked, StockFull, CostTooHigh],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0, MissingValue),
      Norn.refuseIf(ctx.production.status !== "open", ProductionClosed),
      Norn.refuseIf(ctx.production.opened_by !== ctx.actor.id, NotTheMaker),
      Norn.refuseIf(ctx.original.reversed || ctx.original.is_reversal || ctx.original.incoming, AlreadyReversed),
      Norn.refuseIf(ctx.need.production_code !== ctx.production.code || ctx.need.material_code !== ctx.original.item_code || ctx.original.production_code !== ctx.production.code || ctx.stock.resource_code !== ctx.original.resource.resource_code || ctx.maker.code !== ctx.production.maker_code, NotThisProduct),
      Norn.refuseIf(ctx.stock.blocked, StockBlocked),
      Norn.refuseIf(ctx.stock.quantity + ctx.original.quantity > maxQuantity, StockFull),
      Norn.refuseIf(Norn.declassify(ctx.stock.stock_cost + ctx.original.moved_cost > maxCost, "business.cost", "stock_cost_limit"), CostTooHigh),
    ],
    write: {
      original: { reversed: true },
      production: { cost_so_far: E.max(ctx.production.cost_so_far - ctx.original.moved_cost, zero), weight_in: E.max(ctx.production.weight_in - ctx.original.weight, zero), materials: E.max(ctx.production.materials - 1, 0), parts_open: ctx.need.used >= ctx.need.needed && ctx.need.used - ctx.original.quantity < ctx.need.needed ? E.min(ctx.production.parts_open + 1, 1000) : ctx.production.parts_open },
      need: { used: E.max(ctx.need.used - ctx.original.quantity, zero) },
      stock: { quantity: E.min(ctx.stock.quantity + ctx.original.quantity, maxQuantity), stock_cost: E.min(ctx.stock.stock_cost + ctx.original.moved_cost, maxCost), last_change: ctx.input.code },
      reversal: {
        provider: ctx.maker, receiver: ctx.maker, resource: ctx.stock, reverses: ctx.original, code: ctx.input.code, action: "consume", reason: "making", incoming: true, occurred_at: ctx.now, quantity: ctx.original.quantity, unit: ctx.original.unit,
        currency: null, moved_cost: ctx.original.moved_cost, cost_currency: ctx.original.cost_currency, owner_code: ctx.original.owner_code, item_code: ctx.original.item_code, is_reversal: true, reverses_code: ctx.original.code, reversed: false, returned: zero, returned_cost: zero, production_code: ctx.production.code, weight: ctx.original.weight, order_code: "", line_code: "", shipment_code: "", recorded_by: ctx.actor.id,
      },
    },
  }),
})

export const NotTheSpent = Norn.refusal(business, { code: "not_the_spent", status: "conflict", message: "This is not what this production, or this work on it, cost." })
export const scrapProduction = Norn.action(business, {
  id: "scrap_production",
  pins: { production: Production },
  produces: { value: BookValue },
  input: { amount: T.decimal({ scale: 6, lo: "0.000000", hi: "10000000000.000000" }), reason: Production.properties.loss_reason },
  refusal: [MissingValue, ProductionClosed, WorkOpen, NotTheSpent],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(E.len(E.trim(ctx.input.reason)) === 0, MissingValue),
      Norn.refuseIf(ctx.production.status !== "open", ProductionClosed),
      Norn.refuseIf(ctx.production.works_open > 0, WorkOpen),
      Norn.refuseIf(ctx.production.materials === 0 && ctx.production.works === 0, ProductionClosed),
      Norn.refuseIf(Norn.declassify(ctx.input.amount !== ctx.production.cost_so_far, "business.cost", "stated_is_spent"), NotTheSpent),
    ],
    write: {
      production: { status: "scrapped", weight_lost: ctx.production.weight_in, loss_reason: ctx.input.reason },
      value: {
        observation_id: ctx.production.code, source_system: "making", source_record: ctx.production.code, occurred_at: ctx.now, observed_at: ctx.now, observable_property: "scrapped", payload_digest: ctx.production.code,
        amount: ctx.input.amount, currency_code: ctx.production.cost_currency, stated_by: ctx.actor.id, owner_code: ctx.production.maker_code, item_code: ctx.production.product_code,
        provider_code: ctx.production.maker_code, receiver_code: ctx.production.maker_code, action: "consume", is_reversal: false, reverses_code: "", event: "production_scrapped",
      },
    },
  }),
})

export const WorkCost = Norn.object(business, {
  name: "WorkCost",
  implements: ["core.Process"],
  distinctFrom: [{ target: "business.MaterialNeed", reason: "Labour or outside work on one production, not a material." }],
  properties: {
    code: Code,
    production_code: Key,
    amount: T.protected(cost, Cost),
    cost_currency: T.currency(),
    evidence: Key,
    happened_at: Moment,
    recorded_by: Actor,
    confirmed_by: T.option(Actor),
  },
  links: { production: T.link(Production, "one") },
  unique: [["code"]],
  lifecycle: { states: ["stated", "confirmed", "undone", "dropped"], initial: "stated", endings: { undone: "breached_visible", dropped: "cancelled" } },
})
const WorkPaid = T.decimal({ scale: 6, lo: "0.000001", hi: "10000000000.000000" })
export const WorkDecided = Norn.refusal(business, { code: "work_decided", status: "conflict", message: "This work cost is not in a state that allows this." })
export const addWorkCost = Norn.action(business, {
  id: "add_work_cost",
  pins: { production: Production },
  produces: { work: WorkCost },
  input: { code: Key, amount: WorkPaid, evidence: Key, happened_at: When },
  refusal: [MissingValue, NotYet, ProductionClosed, NotTheMaker],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0 || E.len(E.trim(ctx.input.evidence)) === 0, MissingValue),
      Norn.refuseIf(E.orElse(ctx.input.happened_at, ctx.now) > ctx.now, NotYet),
      Norn.refuseIf(ctx.production.status !== "open" || ctx.production.works >= 100000, ProductionClosed),
      Norn.refuseIf(ctx.production.opened_by !== ctx.actor.id, NotTheMaker),
    ],
    write: {
      production: { works: E.min(ctx.production.works + 1, 100000), works_open: E.min(ctx.production.works_open + 1, 100000) },
      work: { production: ctx.production, code: ctx.input.code, production_code: ctx.production.code, amount: ctx.input.amount, cost_currency: ctx.production.cost_currency, evidence: ctx.input.evidence, happened_at: E.orElse(ctx.input.happened_at, ctx.now), recorded_by: ctx.actor.id, confirmed_by: null, status: "stated" },
    },
  }),
})
export const confirmWorkCost = Norn.action(business, {
  id: "confirm_work_cost",
  pins: { work: WorkCost, production: Production },
  produces: { value: BookValue },
  input: { amount: WorkPaid },
  refusal: [ProductionClosed, WorkDecided, NotTheSpent, CostTooHigh],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(ctx.production.status !== "open", ProductionClosed),
      Norn.refuseIf(ctx.work.status !== "stated" || ctx.work.production_code !== ctx.production.code, WorkDecided),
      Norn.refuseIf(Norn.declassify(ctx.input.amount !== ctx.work.amount, "business.cost", "stated_is_spent"), NotTheSpent),
      Norn.refuseIf(Norn.declassify(ctx.production.cost_so_far + ctx.input.amount > maxCost, "business.cost", "stock_cost_limit"), CostTooHigh),
    ],
    write: {
      work: { status: "confirmed", confirmed_by: ctx.actor.id },
      production: { works_open: E.max(ctx.production.works_open - 1, 0), cost_so_far: E.min(ctx.production.cost_so_far + ctx.input.amount, maxCost) },
      value: {
        observation_id: ctx.work.code, source_system: "making", source_record: ctx.work.code, occurred_at: ctx.work.happened_at, observed_at: ctx.now, observable_property: "work_cost", payload_digest: ctx.work.evidence,
        amount: ctx.input.amount, currency_code: ctx.production.cost_currency, stated_by: ctx.actor.id, owner_code: ctx.production.maker_code, item_code: ctx.production.product_code,
        provider_code: ctx.production.maker_code, receiver_code: ctx.production.maker_code, action: "consume", is_reversal: false, reverses_code: "", event: "production_work",
      },
    },
  }),
})
export const dropWorkCost = Norn.action(business, {
  id: "drop_work_cost",
  pins: { work: WorkCost, production: Production },
  refusal: [ProductionClosed, WorkDecided],
  decide: ctx => ({
    refuse: [Norn.refuseIf(ctx.production.status !== "open", ProductionClosed), Norn.refuseIf(ctx.work.status !== "stated" || ctx.work.production_code !== ctx.production.code, WorkDecided)],
    write: { work: { status: "dropped" }, production: { works: E.max(ctx.production.works - 1, 0), works_open: E.max(ctx.production.works_open - 1, 0) } },
  }),
})
export const undoWorkCost = Norn.action(business, {
  id: "undo_work_cost",
  pins: { work: WorkCost, production: Production },
  produces: { value: BookValue },
  input: { code: Key, amount: WorkPaid },
  refusal: [MissingValue, ProductionClosed, WorkDecided, NotTheSpent],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0, MissingValue),
      Norn.refuseIf(ctx.production.status !== "open", ProductionClosed),
      Norn.refuseIf(ctx.work.status !== "confirmed" || ctx.work.production_code !== ctx.production.code, WorkDecided),
      Norn.refuseIf(Norn.declassify(ctx.input.amount !== ctx.work.amount, "business.cost", "stated_is_spent"), NotTheSpent),
    ],
    write: {
      work: { status: "undone" },
      production: { works: E.max(ctx.production.works - 1, 0), cost_so_far: E.max(ctx.production.cost_so_far - ctx.input.amount, zero) },
      value: {
        observation_id: ctx.input.code, source_system: "making", source_record: ctx.input.code, occurred_at: ctx.now, observed_at: ctx.now, observable_property: "work_cost", payload_digest: ctx.work.evidence,
        amount: ctx.input.amount, currency_code: ctx.production.cost_currency, stated_by: ctx.actor.id, owner_code: ctx.production.maker_code, item_code: ctx.production.product_code,
        provider_code: ctx.production.maker_code, receiver_code: ctx.production.maker_code, action: "consume", is_reversal: true, reverses_code: ctx.work.code, event: "production_work",
      },
    },
  }),
})
