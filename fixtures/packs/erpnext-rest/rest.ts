import { Schema } from "effect"
import { Norn } from "@norn/authoring"
import { Agent, AgentRole, Resource, Commitment } from "../../../registry/packs/rea/rea.ts"
import { Catalog, Item, Party, PartyRole, Holding, OrderLine, ISO_4217, ISO_4217_CODE_SET } from "../../../registry/packs/canon/records.ts"










export const RestSource = Norn.sourceSchema({
  id: "erpnext.rest.source",
  title: "ERPNext REST: parties, items, lot balances and order lines",
  version: "0.1.0",
  source: {system: "erpnext", instance: "sandbox", version: "erpnext-16"},
  observedAt: "2026-11-12T00:00:00Z",
  adapter: {name: "norn-pull", version: "1"},
  rawMetadata: {uri: "fixtures/connectors/rest/erpnext.responses.json", sha256: "7a7f2f542906cb73517b7299f64c88f78d3b27890fc756be2fa730e03031f768"},
  datasets: [
    {id: "Item", nativeName: "Item", kind: "document"},
    {id: "Warehouse Lot Balance", nativeName: "Warehouse Lot Balance (custom DocType)", kind: "document"},
    {id: "Party", nativeName: "Customer", kind: "document"},
    {id: "Sales Order Item", nativeName: "Sales Order Item", kind: "document"}
  ],
  fields: [
    {dataset: "Item", name: "name", ordinal: 0, nativeType: "Data", typeCandidate: {type: "string", origin: "declared"}, required: true},
    {
      dataset: "Item",
      name: "custom_norn_ref",
      ordinal: 1,
      nativeType: "Data",
      typeCandidate: {type: "string", origin: "declared"},
      required: true
    },
    {dataset: "Item", name: "code", ordinal: 2, nativeType: "Data", typeCandidate: {type: "string", origin: "declared"}, required: true},
    {dataset: "Item", name: "label", ordinal: 3, nativeType: "Data", typeCandidate: {type: "string", origin: "declared"}, required: true},
    {dataset: "Item", name: "sku", ordinal: 4, nativeType: "Data", typeCandidate: {type: "string", origin: "declared"}, required: true},
    {
      dataset: "Item",
      name: "price",
      ordinal: 5,
      nativeType: "Currency",
      typeCandidate: {type: "decimal", origin: "declared"},
      required: true
    },
    {
      dataset: "Warehouse Lot Balance",
      name: "name",
      ordinal: 0,
      nativeType: "Data",
      typeCandidate: {type: "string", origin: "declared"},
      required: true
    },
    {
      dataset: "Warehouse Lot Balance",
      name: "custom_norn_ref",
      ordinal: 1,
      nativeType: "Data",
      typeCandidate: {type: "string", origin: "declared"},
      required: true
    },
    {
      dataset: "Warehouse Lot Balance",
      name: "resource_code",
      ordinal: 2,
      nativeType: "Data",
      typeCandidate: {type: "string", origin: "declared"},
      required: true
    },
    {
      dataset: "Warehouse Lot Balance",
      name: "quantity",
      ordinal: 3,
      nativeType: "Float",
      typeCandidate: {type: "decimal", origin: "declared"},
      required: true
    },
    {
      dataset: "Warehouse Lot Balance",
      name: "unit",
      ordinal: 4,
      nativeType: "Data",
      typeCandidate: {type: "string", origin: "declared"},
      required: true
    },
    {
      dataset: "Warehouse Lot Balance",
      name: "location",
      ordinal: 5,
      nativeType: "Data",
      typeCandidate: {type: "string", origin: "declared"},
      required: true
    },
    {
      dataset: "Warehouse Lot Balance",
      name: "item_ref",
      ordinal: 6,
      nativeType: "Data",
      typeCandidate: {type: "string", origin: "declared"},
      required: true
    },
    {
      dataset: "Warehouse Lot Balance",
      name: "owner_ref",
      ordinal: 7,
      nativeType: "Data",
      typeCandidate: {type: "string", origin: "declared"},
      required: true
    },
    {
      dataset: "Warehouse Lot Balance",
      name: "custodian_ref",
      ordinal: 8,
      nativeType: "Data",
      typeCandidate: {type: "string", origin: "declared"},
      required: true
    },
    {
      dataset: "Warehouse Lot Balance",
      name: "stock_cost",
      ordinal: 9,
      nativeType: "Float",
      typeCandidate: {type: "decimal", origin: "declared"},
      required: true
    },
    {
      dataset: "Warehouse Lot Balance",
      name: "cost_currency",
      ordinal: 10,
      nativeType: "Data",
      typeCandidate: {type: "string", origin: "declared"},
      required: true
    },
    {
      dataset: "Warehouse Lot Balance",
      name: "valuation_method",
      ordinal: 11,
      nativeType: "Data",
      typeCandidate: {type: "string", origin: "declared"},
      required: true
    },
    {
      dataset: "Warehouse Lot Balance",
      name: "modified",
      ordinal: 12,
      nativeType: "Datetime",
      typeCandidate: {type: "string", origin: "declared"},
      required: true
    },
    {dataset: "Party", name: "name", ordinal: 0, nativeType: "Data", typeCandidate: {type: "string", origin: "declared"}, required: true},
    {
      dataset: "Party",
      name: "custom_norn_ref",
      ordinal: 1,
      nativeType: "Data",
      typeCandidate: {type: "string", origin: "declared"},
      required: true
    },
    {
      dataset: "Party",
      name: "label",
      ordinal: 2,
      nativeType: "Data",
      typeCandidate: {type: "string", origin: "declared"},
      required: true
    },
    {dataset: "Party", name: "role", ordinal: 3, nativeType: "Data", typeCandidate: {type: "string", origin: "declared"}, required: true},
    {
      dataset: "Sales Order Item",
      name: "name",
      ordinal: 0,
      nativeType: "Data",
      typeCandidate: {type: "string", origin: "declared"},
      required: true
    },
    {
      dataset: "Sales Order Item",
      name: "custom_norn_ref",
      ordinal: 1,
      nativeType: "Data",
      typeCandidate: {type: "string", origin: "declared"},
      required: true
    },
    {
      dataset: "Sales Order Item",
      name: "quantity",
      ordinal: 2,
      nativeType: "Float",
      typeCandidate: {type: "decimal", origin: "declared"},
      required: true
    },
    {
      dataset: "Sales Order Item",
      name: "unit",
      ordinal: 3,
      nativeType: "Link",
      typeCandidate: {type: "string", origin: "declared"},
      required: true
    },
    {
      dataset: "Sales Order Item",
      name: "due_at",
      ordinal: 4,
      nativeType: "Data",
      typeCandidate: {type: "string", origin: "declared"},
      required: true
    },
    {
      dataset: "Sales Order Item",
      name: "provider_ref",
      ordinal: 5,
      nativeType: "Data",
      typeCandidate: {type: "string", origin: "declared"},
      required: true
    },
    {
      dataset: "Sales Order Item",
      name: "receiver_ref",
      ordinal: 6,
      nativeType: "Data",
      typeCandidate: {type: "string", origin: "declared"},
      required: true
    },
    {
      dataset: "Sales Order Item",
      name: "holding_ref",
      ordinal: 7,
      nativeType: "Data",
      typeCandidate: {type: "string", origin: "declared"},
      required: true
    }
  ],
  codeSets: [
    {id: "holding_unit", dataset: "Warehouse Lot Balance", field: "unit", origin: "declared", values: [{value: "g"}]},
    {id: "order_unit", dataset: "Sales Order Item", field: "unit", origin: "declared", values: [{value: "g"}]},
    {
      id: "holding_valuation_method",
      dataset: "Warehouse Lot Balance",
      field: "valuation_method",
      origin: "declared",
      values: [{value: "moving_average"}]
    },
    {id: "holding_cost_currency", dataset: "Warehouse Lot Balance", field: "cost_currency", origin: "declared", values: ISO_4217_CODE_SET}
  ],
  constraints: [
    {id: "source_id_0", kind: "primary_key", dataset: "Item", fields: ["name"], origin: "declared"},
    {id: "source_id_1", kind: "primary_key", dataset: "Warehouse Lot Balance", fields: ["name"], origin: "declared"},
    {id: "source_id_2", kind: "primary_key", dataset: "Party", fields: ["name"], origin: "declared"},
    {id: "source_id_3", kind: "primary_key", dataset: "Sales Order Item", fields: ["name"], origin: "declared"}
  ]
})

const EmptyRow = Schema.Struct({})
const ItemRow = Schema.Struct({
  name: Schema.String,
  custom_norn_ref: Schema.String,
  code: Schema.String,
  label: Schema.String,
})
const HoldingRow = Schema.Struct({
  name: Schema.String,
  custom_norn_ref: Schema.String,
  resource_code: Schema.String,
  quantity: Norn.decimal(6),
  unit: Schema.Literals(["g"]),
  location: Schema.String,
  item_ref: Schema.String,
  owner_ref: Schema.String,
  custodian_ref: Schema.String,
  stock_cost: Norn.decimal(6),
  cost_currency: Schema.Literals(ISO_4217),
  valuation_method: Schema.Literals(["moving_average"]),
  modified: Schema.String,
})
const PartyRow = Schema.Struct({
  name: Schema.String,
  custom_norn_ref: Schema.String,
  label: Schema.String,
  role: Schema.String,
})
const OrderRow = Schema.Struct({
  name: Schema.String,
  custom_norn_ref: Schema.String,
  quantity: Norn.decimal(6),
  unit: Schema.Literals(["g"]),
  due_at: Norn.timestamp("utc"),
  provider_ref: Schema.String,
  receiver_ref: Schema.String,
  holding_ref: Schema.String,
})

export const RestMapping = Norn.mapping({
  id: "erpnext.rest.mapping",
  title: "ERPNext REST observations to the REA canon",
  version: "0.2.0",
  source: {schemaId: "erpnext.rest.source", version: "0.1.0", sha256: "d01917bea1f8d31b864ec22a52234407fcc67e74598b3f378af751c76b464d6e"},
  sourceContract: {kind: "generic"},
  interfaces: [Catalog, Resource, Agent, AgentRole, Commitment],
  maps: [
    {
      id: "item",
      source: {dataset: "Item"},
      target: {type: Item, interface: Catalog},
      subject: Norn.expression(ItemRow, input => input.custom_norn_ref),
      sourceRecord: Norn.expression(ItemRow, input => "erpnext/rest/Item/" + input.name),
      properties: [
        {property: "id", value: Norn.expression(ItemRow, input => input.custom_norn_ref)},
        {property: "code", value: Norn.expression(ItemRow, input => input.code)},
        {property: "label", value: Norn.expression(ItemRow, input => input.label)},
      ],
      ignoredFields: [
        {field: "sku", reason: "Alias only; duplicate SKUs do not establish identity."},
        {field: "price", reason: "Sales price is not stock cost, valuation or a ledger effect."}
      ]
    },
    {
      id: "holding",
      source: {dataset: "Warehouse Lot Balance"},
      target: {type: Holding, interface: Resource},
      subject: Norn.expression(HoldingRow, input => input.custom_norn_ref),
      sourceRecord: Norn.expression(HoldingRow, input => "erpnext/rest/Warehouse Lot Balance/" + input.name),
      properties: [
        {property: "resource_code", value: Norn.expression(HoldingRow, input => input.resource_code)},
        {property: "quantity", value: Norn.expression(HoldingRow, input => input.quantity)},
        // Frappe's `modified` ("YYYY-MM-DD HH:MM:SS.ffffff", the site's UTC time) to the day: the mapping
        // profile cannot rebuild the time of day, every snapshot grain is at least a day, and same-day
        // changes keep their order by version (this feed commits in `modified` order).
        {property: "observed_at", value: Norn.expression(HoldingRow, input => Norn.resolveLocalTimestamp(Norn.take(input.modified, 10) + "T00:00:00", "UTC", "reject"))},
        {property: "unit", value: Norn.expression(HoldingRow, input => input.unit)},
        {property: "currency", value: Norn.expression(EmptyRow, () => null)},
        {property: "valuation_method", value: Norn.expression(HoldingRow, input => input.valuation_method)},
        {property: "location", value: Norn.expression(HoldingRow, input => input.location)},
        {property: "quantity_basis", value: Norn.expression(EmptyRow, () => "on_hand")},
        {property: "stock_cost", value: Norn.expression(HoldingRow, input => input.stock_cost)},
        {property: "cost_currency", value: Norn.expression(HoldingRow, input => input.cost_currency)}
      ],
      links: [
        {link: "item", targetMap: "item", key: Norn.expression(HoldingRow, input => input.item_ref)},
        {link: "owner", targetMap: "party", key: Norn.expression(HoldingRow, input => input.owner_ref)},
        {link: "custodian", targetMap: "party", key: Norn.expression(HoldingRow, input => input.custodian_ref)}
      ]
    },
    {
      id: "party",
      source: {dataset: "Party"},
      target: {type: Party, interface: Agent},
      subject: Norn.expression(PartyRow, input => input.custom_norn_ref),
      sourceRecord: Norn.expression(PartyRow, input => "erpnext/rest/Customer/" + input.name),
      properties: [
        {property: "display_name", value: Norn.expression(PartyRow, input => input.label)},
        {property: "kind", value: Norn.expression(EmptyRow, () => "organization")},
      ],
      ignoredFields: [{field: "role", reason: "Mapped separately as an AgentRole; a customer role is not an Agent subtype."}]
    },
    {
      id: "party_role",
      source: {dataset: "Party"},
      target: {type: PartyRole, interface: AgentRole},
      subject: Norn.expression(PartyRow, input => input.custom_norn_ref + "/role/" + input.role),
      sourceRecord: Norn.expression(PartyRow, input => "erpnext/rest/Customer/" + input.name),
      properties: [
        {property: "role", value: Norn.expression(PartyRow, input => input.role)},
        {property: "valid_from", value: Norn.expression(EmptyRow, () => null)},
        {property: "valid_to", value: Norn.expression(EmptyRow, () => null)},
      ],
      links: [{link: "agent", targetMap: "party", key: Norn.expression(PartyRow, input => input.custom_norn_ref)}],
      gaps: [
        {
          member: "counterparty",
          reason: "not_in_source",
          note: "The role is scoped to the reading organisation, not an inferred bilateral legal relationship."
        }
      ],
      ignoredFields: [{field: "label", reason: "Agent label is mapped by party."}]
    },
    {
      id: "order",
      source: {dataset: "Sales Order Item"},
      target: {type: OrderLine, interface: Commitment},
      subject: Norn.expression(OrderRow, input => input.custom_norn_ref),
      sourceRecord: Norn.expression(OrderRow, input => "erpnext/rest/Sales Order Item/" + input.name),
      properties: [
        {property: "quantity", value: Norn.expression(OrderRow, input => input.quantity)},
        {property: "unit", value: Norn.expression(OrderRow, input => input.unit)},
        {property: "currency", value: Norn.expression(EmptyRow, () => null)},
        {property: "due_at", value: Norn.expression(OrderRow, input => input.due_at)}
      ],
      lifecycles: [{property: "status", state: Norn.expression(EmptyRow, () => "promised")}],
      links: [
        {link: "provider", targetMap: "party", key: Norn.expression(OrderRow, input => input.provider_ref)},
        {link: "receiver", targetMap: "party", key: Norn.expression(OrderRow, input => input.receiver_ref)},
        {link: "resource", targetMap: "holding", key: Norn.expression(OrderRow, input => input.holding_ref)}
      ]
    }
  ]
})

export const RestConnector = Norn.connector({
  id: "erpnext.rest.connector",
  title: "ERPNext REST reads",
  version: "0.1.0",
  auth: {
    kind: "api_key",
    authId: "erpnext_rest",
    placement: "header",
    name: "Authorization",
    secretRef: "erpnext_rest_token",
    prefix: "token ",
    format: {kind: "pair", separator: ":"}
  },
  resources: [
    {
      kind: "delta",
      resourceId: "documents",
      endpoint: "/api/resource/{doctype}",
      sinceParam: "filters",
      updatedAtPath: "/modified",
      itemsPath: "/data"
    }
  ],
  mappings: [],
  pull: {
    source: "erpnext",
    pipeline: "norn-pull/1+erpnext.rest.connector@0.1.0",
    feeds: [
      {
        dataset: "Party",
        request: {
          method: "GET",
          path: "/api/resource/Customer",
          query: {
            fields: "[\"name\",\"modified\",\"customer_name\",\"custom_norn_ref\",\"custom_norn_role\"]",
            filters: "[[\"custom_norn_ref\",\"is\",\"set\"],[\"modified\",\">=\",{{json:version}}]]",
            or_filters: "[[\"modified\",\">\",{{json:version}}],[\"name\",\">\",{{json:id}}]]",
            order_by: "modified asc, name asc",
            limit_start: "0",
            limit_page_length: "{{size}}"
          }
        },
        itemsPath: "/data",
        paging: {kind: "keyset", size: 100},
        idPath: "/name",
        versionPath: "/modified",
        fields: {name: "/name", custom_norn_ref: "/custom_norn_ref", label: "/customer_name", role: "/custom_norn_role"},
        initial: {version: "1970-01-01 00:00:00.000000", id: ""}
      },
      {
        dataset: "Item",
        request: {
          method: "GET",
          path: "/api/resource/Item",
          query: {
            fields: "[\"name\",\"modified\",\"item_code\",\"item_name\",\"custom_sku\",\"standard_rate\",\"custom_norn_ref\"]",
            filters: "[[\"custom_norn_ref\",\"is\",\"set\"],[\"modified\",\">=\",{{json:version}}]]",
            or_filters: "[[\"modified\",\">\",{{json:version}}],[\"name\",\">\",{{json:id}}]]",
            order_by: "modified asc, name asc",
            limit_start: "0",
            limit_page_length: "{{size}}"
          }
        },
        itemsPath: "/data",
        paging: {kind: "keyset", size: 100},
        idPath: "/name",
        versionPath: "/modified",
        fields: {
          name: "/name",
          custom_norn_ref: "/custom_norn_ref",
          code: "/item_code",
          label: "/item_name",
          sku: "/custom_sku",
          price: "/standard_rate"
        },
        initial: {version: "1970-01-01 00:00:00.000000", id: ""}
      },
      {
        dataset: "Warehouse Lot Balance",
        request: {
          method: "GET",
          path: "/api/resource/Warehouse%20Lot%20Balance",
          query: {
            fields: "[\"name\",\"modified\",\"custom_norn_ref\",\"resource_code\",\"quantity\",\"unit\",\"location\",\"item_ref\",\"owner_ref\",\"custodian_ref\",\"stock_cost\",\"cost_currency\",\"valuation_method\"]",
            filters: "[[\"custom_norn_ref\",\"is\",\"set\"],[\"modified\",\">=\",{{json:version}}]]",
            or_filters: "[[\"modified\",\">\",{{json:version}}],[\"name\",\">\",{{json:id}}]]",
            order_by: "modified asc, name asc",
            limit_start: "0",
            limit_page_length: "{{size}}"
          }
        },
        itemsPath: "/data",
        paging: {kind: "keyset", size: 100},
        idPath: "/name",
        versionPath: "/modified",
        fields: {
          name: "/name",
          custom_norn_ref: "/custom_norn_ref",
          resource_code: "/resource_code",
          quantity: "/quantity",
          unit: "/unit",
          location: "/location",
          item_ref: "/item_ref",
          owner_ref: "/owner_ref",
          custodian_ref: "/custodian_ref",
          stock_cost: "/stock_cost",
          cost_currency: "/cost_currency",
          valuation_method: "/valuation_method",
          modified: "/modified"
        },
        initial: {version: "1970-01-01 00:00:00.000000", id: ""}
      },
      {
        dataset: "Sales Order Item",
        request: {
          method: "GET",
          path: "/api/resource/Sales%20Order%20Item",
          query: {
            parent: "Sales Order",
            fields: "[\"name\",\"modified\",\"qty\",\"uom\",\"custom_norn_ref\",\"custom_due_at\",\"custom_provider_ref\",\"custom_receiver_ref\",\"custom_holding_ref\"]",
            filters: "[[\"custom_norn_ref\",\"is\",\"set\"],[\"modified\",\">=\",{{json:version}}]]",
            or_filters: "[[\"modified\",\">\",{{json:version}}],[\"name\",\">\",{{json:id}}]]",
            order_by: "modified asc, name asc",
            limit_start: "0",
            limit_page_length: "{{size}}"
          }
        },
        itemsPath: "/data",
        paging: {kind: "keyset", size: 100},
        idPath: "/name",
        versionPath: "/modified",
        fields: {
          name: "/name",
          custom_norn_ref: "/custom_norn_ref",
          quantity: "/qty",
          unit: "/uom",
          due_at: "/custom_due_at",
          provider_ref: "/custom_provider_ref",
          receiver_ref: "/custom_receiver_ref",
          holding_ref: "/custom_holding_ref"
        },
        initial: {version: "1970-01-01 00:00:00.000000", id: ""}
      }
    ]
  }
})
