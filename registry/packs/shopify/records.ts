import { Schema } from "effect"
import { Norn } from "@norn/authoring"
import { Agent, AgentRole, Resource, Commitment, EconomicEvent } from "../rea/rea.ts"
import { Catalog, Item, Party, PartyRole, Holding, OrderLine, Delivery, Settlement, SettlementObservation, ISO_4217, ISO_4217_CODE_SET } from "../canon/records.ts"

export const Source = Norn.sourceSchema({
  id: "shopify.three.source",
  title: "Synthetic shopify snapshot and incremental profile",
  version: "0.1.0",
  source: {system: "synthetic-shopify", instance: "demo", version: "shopify-three/1"},
  observedAt: "2026-11-02T00:00:00Z",
  adapter: {name: "synthetic-record-replay", version: "0.1.0"},
  rawMetadata: {uri: "registry/packs/shopify/synthetic.json", sha256: "6669d3251acb3d634d5b827a75559c4e1a89ed66abd8671e80e08feb4a5de59b"},
  datasets: [
    {id: "ProductVariant", nativeName: "Synthetic ProductVariant", kind: "document"},
    {id: "InventoryLevel", nativeName: "Synthetic InventoryLevel", kind: "document"},
    {id: "Customer", nativeName: "Synthetic Customer", kind: "document"},
    {id: "OrderLine", nativeName: "Synthetic OrderLine", kind: "document"},
    {id: "FulfillmentLine", nativeName: "Synthetic FulfillmentLine", kind: "document"},
    {id: "Transaction", nativeName: "Synthetic Transaction", kind: "document"}
  ],
  fields: [
    {dataset: "ProductVariant", name: "id", ordinal: 0, nativeType: "SyntheticText", typeCandidate: {type: "string", origin: "declared"}, required: true},
    {dataset: "ProductVariant", name: "metafield_norn_ref", ordinal: 1, nativeType: "SyntheticText", typeCandidate: {type: "string", origin: "declared"}, required: true},
    {dataset: "ProductVariant", name: "code", ordinal: 2, nativeType: "SyntheticText", typeCandidate: {type: "string", origin: "declared"}, required: true},
    {dataset: "ProductVariant", name: "label", ordinal: 3, nativeType: "SyntheticText", typeCandidate: {type: "string", origin: "declared"}, required: true},
    {dataset: "ProductVariant", name: "sku", ordinal: 4, nativeType: "SyntheticText", typeCandidate: {type: "string", origin: "declared"}, required: true},
    {dataset: "ProductVariant", name: "price", ordinal: 5, nativeType: "SyntheticDecimal", typeCandidate: {type: "decimal", origin: "declared"}, required: true},
    {dataset: "InventoryLevel", name: "id", ordinal: 0, nativeType: "SyntheticText", typeCandidate: {type: "string", origin: "declared"}, required: true},
    {dataset: "InventoryLevel", name: "metafield_norn_ref", ordinal: 1, nativeType: "SyntheticText", typeCandidate: {type: "string", origin: "declared"}, required: true},
    {dataset: "InventoryLevel", name: "resource_code", ordinal: 2, nativeType: "SyntheticText", typeCandidate: {type: "string", origin: "declared"}, required: true},
    {dataset: "InventoryLevel", name: "quantity", ordinal: 3, nativeType: "SyntheticDecimal", typeCandidate: {type: "decimal", origin: "declared"}, required: true},
    {dataset: "InventoryLevel", name: "unit", ordinal: 4, nativeType: "SyntheticText", typeCandidate: {type: "string", origin: "declared"}, required: true},
    {dataset: "InventoryLevel", name: "location", ordinal: 5, nativeType: "SyntheticText", typeCandidate: {type: "string", origin: "declared"}, required: true},
    {dataset: "InventoryLevel", name: "item_ref", ordinal: 6, nativeType: "SyntheticText", typeCandidate: {type: "string", origin: "declared"}, required: true},
    {dataset: "InventoryLevel", name: "owner_ref", ordinal: 7, nativeType: "SyntheticText", typeCandidate: {type: "string", origin: "declared"}, required: true},
    {dataset: "InventoryLevel", name: "custodian_ref", ordinal: 8, nativeType: "SyntheticText", typeCandidate: {type: "string", origin: "declared"}, required: true},
    {dataset: "InventoryLevel", name: "updated_at", ordinal: 9, nativeType: "SyntheticText", typeCandidate: {type: "string", origin: "declared"}, required: true},
    {dataset: "Customer", name: "id", ordinal: 0, nativeType: "SyntheticText", typeCandidate: {type: "string", origin: "declared"}, required: true},
    {dataset: "Customer", name: "metafield_norn_ref", ordinal: 1, nativeType: "SyntheticText", typeCandidate: {type: "string", origin: "declared"}, required: true},
    {dataset: "Customer", name: "label", ordinal: 2, nativeType: "SyntheticText", typeCandidate: {type: "string", origin: "declared"}, required: true},
    {dataset: "Customer", name: "role", ordinal: 3, nativeType: "SyntheticText", typeCandidate: {type: "string", origin: "declared"}, required: true},
    {dataset: "OrderLine", name: "id", ordinal: 0, nativeType: "SyntheticText", typeCandidate: {type: "string", origin: "declared"}, required: true},
    {dataset: "OrderLine", name: "metafield_norn_ref", ordinal: 1, nativeType: "SyntheticText", typeCandidate: {type: "string", origin: "declared"}, required: true},
    {dataset: "OrderLine", name: "quantity", ordinal: 2, nativeType: "SyntheticDecimal", typeCandidate: {type: "decimal", origin: "declared"}, required: true},
    {dataset: "OrderLine", name: "unit", ordinal: 3, nativeType: "SyntheticText", typeCandidate: {type: "string", origin: "declared"}, required: true},
    {dataset: "OrderLine", name: "due_at", ordinal: 4, nativeType: "SyntheticText", typeCandidate: {type: "string", origin: "declared"}, required: true},
    {dataset: "OrderLine", name: "provider_ref", ordinal: 5, nativeType: "SyntheticText", typeCandidate: {type: "string", origin: "declared"}, required: true},
    {dataset: "OrderLine", name: "receiver_ref", ordinal: 6, nativeType: "SyntheticText", typeCandidate: {type: "string", origin: "declared"}, required: true},
    {dataset: "OrderLine", name: "holding_ref", ordinal: 7, nativeType: "SyntheticText", typeCandidate: {type: "string", origin: "declared"}, required: true},
    {dataset: "FulfillmentLine", name: "id", ordinal: 0, nativeType: "SyntheticText", typeCandidate: {type: "string", origin: "declared"}, required: true},
    {dataset: "FulfillmentLine", name: "metafield_norn_ref", ordinal: 1, nativeType: "SyntheticText", typeCandidate: {type: "string", origin: "declared"}, required: true},
    {dataset: "FulfillmentLine", name: "quantity", ordinal: 2, nativeType: "SyntheticDecimal", typeCandidate: {type: "decimal", origin: "declared"}, required: true},
    {dataset: "FulfillmentLine", name: "unit", ordinal: 3, nativeType: "SyntheticText", typeCandidate: {type: "string", origin: "declared"}, required: true},
    {dataset: "FulfillmentLine", name: "occurred_at", ordinal: 4, nativeType: "SyntheticText", typeCandidate: {type: "string", origin: "declared"}, required: true},
    {dataset: "FulfillmentLine", name: "provider_ref", ordinal: 5, nativeType: "SyntheticText", typeCandidate: {type: "string", origin: "declared"}, required: true},
    {dataset: "FulfillmentLine", name: "receiver_ref", ordinal: 6, nativeType: "SyntheticText", typeCandidate: {type: "string", origin: "declared"}, required: true},
    {dataset: "FulfillmentLine", name: "holding_ref", ordinal: 7, nativeType: "SyntheticText", typeCandidate: {type: "string", origin: "declared"}, required: true},
    {dataset: "FulfillmentLine", name: "order_ref", ordinal: 8, nativeType: "SyntheticText", typeCandidate: {type: "string", origin: "declared"}, required: true},
    {dataset: "Transaction", name: "id", ordinal: 0, nativeType: "SyntheticText", typeCandidate: {type: "string", origin: "declared"}, required: true},
    {dataset: "Transaction", name: "metafield_norn_ref", ordinal: 1, nativeType: "SyntheticText", typeCandidate: {type: "string", origin: "declared"}, required: true},
    {dataset: "Transaction", name: "amount", ordinal: 2, nativeType: "SyntheticDecimal", typeCandidate: {type: "decimal", origin: "declared"}, required: true},
    {dataset: "Transaction", name: "currency", ordinal: 3, nativeType: "SyntheticText", typeCandidate: {type: "string", origin: "declared"}, required: true},
    {dataset: "Transaction", name: "kind", ordinal: 4, nativeType: "SyntheticText", typeCandidate: {type: "string", origin: "declared"}, required: true},
    {dataset: "Transaction", name: "payer_ref", ordinal: 5, nativeType: "SyntheticText", typeCandidate: {type: "string", origin: "declared"}, required: true},
    {dataset: "Transaction", name: "payee_ref", ordinal: 6, nativeType: "SyntheticText", typeCandidate: {type: "string", origin: "declared"}, required: true},
    {dataset: "FulfillmentLine", name: "posting_state", ordinal: 9, nativeType: "SyntheticText", typeCandidate: {type: "string", origin: "declared"}, required: true}
  ],
  codeSets: [
    {id: "holding_unit", dataset: "InventoryLevel", field: "unit", origin: "declared", values: [{value: "g"}]},
    {id: "order_unit", dataset: "OrderLine", field: "unit", origin: "declared", values: [{value: "g"}]},
    {id: "delivery_unit", dataset: "FulfillmentLine", field: "unit", origin: "declared", values: [{value: "g"}]},
    {id: "settlement_kind", dataset: "Transaction", field: "kind", origin: "declared", values: [{value: "payment"}, {value: "refund"}]},
    {id: "delivery_posting_state", dataset: "FulfillmentLine", field: "posting_state", origin: "declared", values: [{value: "posted"}]},
    {id: "settlement_currency", dataset: "Transaction", field: "currency", origin: "declared", values: ISO_4217_CODE_SET}
  ],
  constraints: [
    {id: "source_id_0", kind: "primary_key", dataset: "ProductVariant", fields: ["id"], origin: "declared"},
    {id: "source_id_1", kind: "primary_key", dataset: "InventoryLevel", fields: ["id"], origin: "declared"},
    {id: "source_id_2", kind: "primary_key", dataset: "Customer", fields: ["id"], origin: "declared"},
    {id: "source_id_3", kind: "primary_key", dataset: "OrderLine", fields: ["id"], origin: "declared"},
    {id: "source_id_4", kind: "primary_key", dataset: "FulfillmentLine", fields: ["id"], origin: "declared"},
    {id: "source_id_6", kind: "primary_key", dataset: "Transaction", fields: ["id"], origin: "declared"}
  ]
})

const EmptyRow = Schema.Struct({})
const ItemRow = Schema.Struct({
  id: Schema.String, metafield_norn_ref: Schema.String, code: Schema.String, label: Schema.String,
})
const HoldingRow = Schema.Struct({
  id: Schema.String, metafield_norn_ref: Schema.String, resource_code: Schema.String, quantity: Norn.decimal(6),
  unit: Schema.Literals(["g"]), location: Schema.String, item_ref: Schema.String, owner_ref: Schema.String,
  custodian_ref: Schema.String, updated_at: Norn.timestamp("utc"),
})
const PartyRow = Schema.Struct({
  id: Schema.String, metafield_norn_ref: Schema.String, label: Schema.String, role: Schema.String,
})
const OrderRow = Schema.Struct({
  id: Schema.String, metafield_norn_ref: Schema.String, quantity: Norn.decimal(6), unit: Schema.Literals(["g"]),
  due_at: Norn.timestamp("utc"), provider_ref: Schema.String, receiver_ref: Schema.String, holding_ref: Schema.String,
})
const DeliveryRow = Schema.Struct({
  id: Schema.String, metafield_norn_ref: Schema.String, quantity: Norn.decimal(6), unit: Schema.Literals(["g"]),
  occurred_at: Norn.timestamp("utc"), provider_ref: Schema.String, receiver_ref: Schema.String,
  holding_ref: Schema.String, order_ref: Schema.String,
})
const SettlementRow = Schema.Struct({
  id: Schema.String, metafield_norn_ref: Schema.String, amount: Norn.decimal(6),
  currency: Schema.Literals(ISO_4217), kind: Schema.Literals(["payment", "refund"]),
  payer_ref: Schema.String, payee_ref: Schema.String,
})

export const Mapping = Norn.mapping({
  id: "shopify.three.mapping",
  title: "shopify synthetic observations to the REA canon",
  version: "0.2.0",
  source: {schemaId: "shopify.three.source", version: "0.1.0", sha256: "cb5f00539f986adf07b0ed0bc29f9dd2aa2606935e48cba5c306ec5693fc1120"},
  sourceContract: {kind: "generic"},
  interfaces: [Catalog, Resource, Agent, AgentRole, Commitment, EconomicEvent, Settlement],
  maps: [
    {
      id: "item",
      source: {dataset: "ProductVariant"},
      target: {type: Item, interface: Catalog},
      subject: Norn.expression(ItemRow, input => input.metafield_norn_ref),
      sourceRecord: Norn.expression(ItemRow, input => "shopify/demo/ProductVariant/" + input.id),
      properties: [
        {property: "id", value: Norn.expression(ItemRow, input => input.metafield_norn_ref)},
        {property: "code", value: Norn.expression(ItemRow, input => input.code)},
        {property: "label", value: Norn.expression(ItemRow, input => input.label)},
      ],
      ignoredFields: [{field: "sku", reason: "Alias only; duplicate SKUs do not establish identity."}, {field: "price", reason: "Sales price is not stock cost, valuation or a ledger effect."}]
    },
    {
      id: "holding",
      source: {dataset: "InventoryLevel"},
      target: {type: Holding, interface: Resource},
      subject: Norn.expression(HoldingRow, input => input.metafield_norn_ref),
      sourceRecord: Norn.expression(HoldingRow, input => "shopify/demo/InventoryLevel/" + input.id),
      properties: [
        {property: "resource_code", value: Norn.expression(HoldingRow, input => input.resource_code)},
        {property: "quantity", value: Norn.expression(HoldingRow, input => input.quantity)},
        {property: "observed_at", value: Norn.expression(HoldingRow, input => input.updated_at)},
        {property: "unit", value: Norn.expression(HoldingRow, input => input.unit)},
        {property: "currency", value: Norn.expression(EmptyRow, () => null)},
        {property: "valuation_method", value: Norn.expression(EmptyRow, () => null)},
        {property: "location", value: Norn.expression(HoldingRow, input => input.location)},
        {property: "quantity_basis", value: Norn.expression(EmptyRow, () => "available")}
      ],
      links: [
        {link: "item", targetMap: "item", key: Norn.expression(HoldingRow, input => input.item_ref)},
        {link: "owner", targetMap: "party", key: Norn.expression(HoldingRow, input => input.owner_ref)},
        {link: "custodian", targetMap: "party", key: Norn.expression(HoldingRow, input => input.custodian_ref)},
      ],
      gaps: [
        {member: "stock_cost", reason: "not_in_source", note: "Shopify availability supplies neither original cost, cost currency nor a valuation method. Authoritative stock valuation coverage is incomplete."},
        {member: "cost_currency", reason: "not_in_source", note: "Shopify availability supplies neither original cost, cost currency nor a valuation method. Authoritative stock valuation coverage is incomplete."}
      ]
    },
    {
      id: "party",
      source: {dataset: "Customer"},
      target: {type: Party, interface: Agent},
      subject: Norn.expression(PartyRow, input => input.metafield_norn_ref),
      sourceRecord: Norn.expression(PartyRow, input => "shopify/demo/Customer/" + input.id),
      properties: [
        {property: "display_name", value: Norn.expression(PartyRow, input => input.label)},
        {property: "kind", value: Norn.expression(EmptyRow, () => "organization")},
      ],
      ignoredFields: [{field: "role", reason: "Mapped separately as an AgentRole; a customer role is not an Agent subtype."}]
    },
    {
      id: "party_role",
      source: {dataset: "Customer"},
      target: {type: PartyRole, interface: AgentRole},
      subject: Norn.expression(PartyRow, input => input.metafield_norn_ref + "/role/" + input.role),
      sourceRecord: Norn.expression(PartyRow, input => "shopify/demo/Customer/" + input.id),
      properties: [
        {property: "role", value: Norn.expression(PartyRow, input => input.role)},
        {property: "valid_from", value: Norn.expression(EmptyRow, () => null)},
        {property: "valid_to", value: Norn.expression(EmptyRow, () => null)},
      ],
      links: [{link: "agent", targetMap: "party", key: Norn.expression(PartyRow, input => input.metafield_norn_ref)}],
      gaps: [{member: "counterparty", reason: "not_in_source", note: "The fixture role is scoped to the demo organisation, not an inferred bilateral legal relationship."}],
      ignoredFields: [{field: "label", reason: "Agent label is mapped by party."}]
    },
    {
      id: "order",
      source: {dataset: "OrderLine"},
      target: {type: OrderLine, interface: Commitment},
      subject: Norn.expression(OrderRow, input => input.metafield_norn_ref),
      sourceRecord: Norn.expression(OrderRow, input => "shopify/demo/OrderLine/" + input.id),
      properties: [
        {property: "quantity", value: Norn.expression(OrderRow, input => input.quantity)},
        {property: "unit", value: Norn.expression(OrderRow, input => input.unit)},
        {property: "currency", value: Norn.expression(EmptyRow, () => null)},
        {property: "due_at", value: Norn.expression(OrderRow, input => input.due_at)},
      ],
      lifecycles: [{property: "status", state: Norn.expression(EmptyRow, () => "promised")}],
      links: [
        {link: "provider", targetMap: "party", key: Norn.expression(OrderRow, input => input.provider_ref)},
        {link: "receiver", targetMap: "party", key: Norn.expression(OrderRow, input => input.receiver_ref)},
        {link: "resource", targetMap: "holding", key: Norn.expression(OrderRow, input => input.holding_ref)},
      ]
    },
    {
      id: "delivery",
      source: {dataset: "FulfillmentLine"},
      target: {type: Delivery, interface: EconomicEvent},
      subject: Norn.expression(DeliveryRow, input => input.metafield_norn_ref),
      sourceRecord: Norn.expression(DeliveryRow, input => "shopify/demo/FulfillmentLine/" + input.id),
      properties: [
        {property: "quantity", value: Norn.expression(DeliveryRow, input => input.quantity)},
        {property: "unit", value: Norn.expression(DeliveryRow, input => input.unit)},
        {property: "currency", value: Norn.expression(EmptyRow, () => null)},
        {property: "action", value: Norn.expression(EmptyRow, () => "transfer_ownership")},
        {property: "occurred_at", value: Norn.expression(DeliveryRow, input => input.occurred_at)}
      ],
      gaps: [{member: "reverses", reason: "not_in_source", note: "Only completed forward deliveries; returns and corrections require explicit original-event evidence."}],
      links: [
        {link: "provider", targetMap: "party", key: Norn.expression(DeliveryRow, input => input.provider_ref)},
        {link: "receiver", targetMap: "party", key: Norn.expression(DeliveryRow, input => input.receiver_ref)},
        {link: "resource", targetMap: "holding", key: Norn.expression(DeliveryRow, input => input.holding_ref)},
        {link: "fulfils", targetMap: "order", key: Norn.expression(DeliveryRow, input => input.order_ref)}
      ],
      ignoredFields: [{field: "posting_state", reason: "Only the explicitly posted synthetic export profile is admitted by its closed source code set."}]
    },
    {
      id: "settlement",
      source: {dataset: "Transaction"},
      target: {type: SettlementObservation, interface: Settlement},
      subject: Norn.expression(SettlementRow, input => input.metafield_norn_ref),
      sourceRecord: Norn.expression(SettlementRow, input => "shopify/demo/Transaction/" + input.id),
      properties: [
        {property: "amount", value: Norn.expression(SettlementRow, input => input.amount)},
        {property: "currency", value: Norn.expression(SettlementRow, input => input.currency)},
        {property: "kind", value: Norn.expression(SettlementRow, input => input.kind)},
      ],
      links: [
        {link: "payer", targetMap: "party", key: Norn.expression(SettlementRow, input => input.payer_ref)},
        {link: "payee", targetMap: "party", key: Norn.expression(SettlementRow, input => input.payee_ref)},
      ],
      gaps: [{member: "event", reason: "not_in_source", note: "Payment/refund report alone does not prove cash resource movement, settlement finality or balanced GL posting."}]
    }
  ]
})
