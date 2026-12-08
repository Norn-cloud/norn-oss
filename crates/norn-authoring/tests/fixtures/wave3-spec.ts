import { Schema } from "effect"
import { Ledger, Norn } from "@norn/authoring"

export const Tag = Norn.type({
  name: "shop.Tag",
  title: "Tag",
  version: "1.0.0",
  properties: Schema.Struct({ id: Schema.String, label: Schema.String }),
  identity: [{ name: "primary", properties: ["id"] }],
})

export const Order = Norn.type({
  name: "shop.Order",
  title: "Order",
  version: "1.0.0",
  properties: Schema.Struct({
    id: Schema.String,
    status: Schema.Literals(["draft", "tagged"]),
    amount: Norn.decimal(2),
    weight_g: Norn.decimal(3, { unit: { system: "ucum", code: "g" } }),
  }),
  identity: [{ name: "primary", properties: ["id"] }],
  links: [
    { id: "tags", target: Tag, cardinality: { from: "many", to: "many" } },
  ],
  lifecycles: [
    {
      property: "status",
      initial: ["draft"],
      transitions: [{ id: "mark_tagged", from: ["draft"], to: "tagged" }],
    },
  ],
})

export const OrderAccess = Norn.access({
  id: "shop.order_access",
  title: "Order Access",
  version: "1.0.0",
  rules: [{
    ruleId: "allow_ops",
    actions: ["norn.read"],
    resourceType: Order,
    allOf: [{ role: { anyOf: ["Staff"] } }],
    scope: { dimensions: ["org", "environment"] },
  }],
})

export const TagOrder = Norn.action({
  id: "shop.order.tag",
  title: "Tag Order",
  version: "1.0.0",
  scopeRequired: ["orgId", "environmentId"],
  idempotent: true,
  ledgered: true,
  input: Schema.Struct({
    order_id: Schema.String,
    tag_ids: Schema.Array(Schema.String),
  }),
  output: Schema.Struct({ order_id: Schema.String }),
  access: OrderAccess,
  slice: [
    { name: "order", type: Order, key: { property: { from: "input", property: "order_id" } } },
    { name: "tags", type: Tag, key: { predicate: { maxItems: 16 } } },
  ],
  effect: { kind: "fire_transition", type: Order, objectIdField: "order_id", lifecycle: "status", transition: "mark_tagged" },
  createLinks: [{ link: "tags", targetType: Tag, targetIdsField: "tag_ids" }],
})

export const OrderPricing = Norn.decision({
  id: "shop.order.pricing",
  title: "Order Pricing",
  version: "1.0.0",
  contract: "decide",
  scopeRequired: ["orgId", "environmentId"],
  triggers: [{ on: "transitioned", type: Order, transition: "mark_tagged" }],
  slice: [
    { name: "order", type: Order, key: { property: { from: "event", property: "id" } } },
    { name: "optional_tag", type: Tag, optional: true, key: { property: { from: "event", property: "tag_id" } } },
  ],
  input: Schema.Struct({
    event: Schema.Struct({ id: Schema.String, tag_id: Schema.String }),
  }),
  output: Schema.Struct({
    facts: Schema.Array(Schema.Struct({ op: Schema.Literal("set") })),
    commands: Schema.Array(Schema.Struct({ actionId: Schema.String })),
    timers: Schema.Array(Schema.Struct({ id: Schema.String })),
  }),
}, [
  { when: (i) => i.slice.order.amount > 0, then: () => ({ facts: [], commands: [], timers: [] }) },
])

export const SliceHelperRule = Norn.decision({
  id: "shop.order.helper",
  title: "Helper Rule",
  version: "1.0.0",
  contract: "sub_decision",
  scopeRequired: ["orgId", "environmentId"],
  input: Schema.Struct({
    order: Norn.recordOf(Order),
    bundle: Norn.sliceOf({ order: Order, tag: Tag }),
  }),
  output: Schema.Struct({ total: Norn.decimal(2) }),
}, [
  { when: (i) => i.order.amount > 0, then: (i) => ({ total: i.order.amount + 1 }) },
])

export const RateCap = Norn.setting({
  id: "fin.setting.rate_cap",
  title: "Rate Cap",
  version: "1.0.0",
  settingKey: "fin.rate_cap",
  valueType: "number",
  value: "0.25",
  effectiveFrom: "2026-01-01T00:00:00Z",
  review: { state: "active" },
  scopeRequired: ["orgId"],
})

export const Lot = Norn.object("fin.Lot", {
  title: "Lot",
  version: "1.0.0",
  fields: {
    id: Norn.string(),
    effective_date: Norn.date(),
    rate: Norn.decimal(2),
    mass_g: Norn.measure({ system: "ucum", code: "g", precision: 3 }),
  },
  actions: {
    receive: Norn.create({
      quantityEffect: Ledger.post("lot_receive", {
        ledgerId: "vault",
        postingIdField: "id",
        parameters: { qty: { field: "mass_g", scale: 3 } },
      }),
    }),
  },
})

export const RateLimitLaw = Norn.law("rate_under_cap", {
  on: Lot,
  settings: {
    cap: { setting: RateCap, effectiveAt: (self) => self.effective_date },
  },
  must: (self, settings) => self.rate <= settings.cap,
  because: "Lot rate must not exceed the effective rate cap",
})
