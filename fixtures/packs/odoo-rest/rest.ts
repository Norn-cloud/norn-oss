import { Schema } from "effect"
import { Norn } from "@norn/authoring"
import { Agent, AgentRole, Resource, Commitment } from "../../../registry/packs/rea/rea.ts"
import { Catalog, Item, Party, PartyRole, Holding, OrderLine, ISO_4217, ISO_4217_CODE_SET } from "../../../registry/packs/canon/records.ts"








export const RestSource = Norn.sourceSchema({
  id: "odoo.rest.source",
  title: "Odoo REST: partners, products, quants and sale order lines",
  version: "0.1.0",
  source: {system: "odoo", instance: "sandbox", version: "odoo-19"},
  observedAt: "2026-11-12T00:00:00Z",
  adapter: {name: "norn-pull", version: "1"},
  rawMetadata: {uri: "fixtures/connectors/rest/odoo.responses.json", sha256: "40da6322d1ac58ee5eebc96a07b717121b8be019249a462bbca511ae62d8153b"},
  datasets: [
    {id: "product.product", nativeName: "product.product", kind: "document"},
    {id: "stock.quant", nativeName: "stock.quant", kind: "document"},
    {id: "res.partner", nativeName: "res.partner", kind: "document"},
    {id: "sale.order.line", nativeName: "sale.order.line", kind: "document"}
  ],
  fields: [
    {
      dataset: "product.product",
      name: "id",
      ordinal: 0,
      nativeType: "integer",
      typeCandidate: {type: "string", origin: "declared"},
      required: true
    },
    {
      dataset: "product.product",
      name: "x_norn_ref",
      ordinal: 1,
      nativeType: "char",
      typeCandidate: {type: "string", origin: "declared"},
      required: true
    },
    {
      dataset: "product.product",
      name: "code",
      ordinal: 2,
      nativeType: "char",
      typeCandidate: {type: "string", origin: "declared"},
      required: true
    },
    {
      dataset: "product.product",
      name: "label",
      ordinal: 3,
      nativeType: "char",
      typeCandidate: {type: "string", origin: "declared"},
      required: true
    },
    {
      dataset: "product.product",
      name: "sku",
      ordinal: 4,
      nativeType: "char",
      typeCandidate: {type: "string", origin: "declared"},
      required: true
    },
    {
      dataset: "product.product",
      name: "price",
      ordinal: 5,
      nativeType: "float",
      typeCandidate: {type: "decimal", origin: "declared"},
      required: true
    },
    {
      dataset: "stock.quant",
      name: "id",
      ordinal: 0,
      nativeType: "integer",
      typeCandidate: {type: "string", origin: "declared"},
      required: true
    },
    {
      dataset: "stock.quant",
      name: "x_norn_ref",
      ordinal: 1,
      nativeType: "char",
      typeCandidate: {type: "string", origin: "declared"},
      required: true
    },
    {
      dataset: "stock.quant",
      name: "resource_code",
      ordinal: 2,
      nativeType: "many2one",
      typeCandidate: {type: "string", origin: "declared"},
      required: true
    },
    {
      dataset: "stock.quant",
      name: "quantity",
      ordinal: 3,
      nativeType: "float",
      typeCandidate: {type: "decimal", origin: "declared"},
      required: true
    },
    {
      dataset: "stock.quant",
      name: "unit",
      ordinal: 4,
      nativeType: "many2one",
      typeCandidate: {type: "string", origin: "declared"},
      required: true
    },
    {
      dataset: "stock.quant",
      name: "location",
      ordinal: 5,
      nativeType: "many2one",
      typeCandidate: {type: "string", origin: "declared"},
      required: true
    },
    {
      dataset: "stock.quant",
      name: "item_ref",
      ordinal: 6,
      nativeType: "many2one",
      typeCandidate: {type: "string", origin: "declared"},
      required: true
    },
    {
      dataset: "stock.quant",
      name: "owner_ref",
      ordinal: 7,
      nativeType: "many2one",
      typeCandidate: {type: "string", origin: "declared"},
      required: true
    },
    {
      dataset: "stock.quant",
      name: "custodian_ref",
      ordinal: 8,
      nativeType: "char",
      typeCandidate: {type: "string", origin: "declared"},
      required: true
    },
    {
      dataset: "stock.quant",
      name: "stock_cost",
      ordinal: 9,
      nativeType: "float",
      typeCandidate: {type: "decimal", origin: "declared"},
      required: true
    },
    {
      dataset: "stock.quant",
      name: "cost_currency",
      ordinal: 10,
      nativeType: "char",
      typeCandidate: {type: "string", origin: "declared"},
      required: true
    },
    {
      dataset: "stock.quant",
      name: "valuation_method",
      ordinal: 11,
      nativeType: "char",
      typeCandidate: {type: "string", origin: "declared"},
      required: true
    },
    {
      dataset: "stock.quant",
      name: "write_date",
      ordinal: 12,
      nativeType: "datetime",
      typeCandidate: {type: "string", origin: "declared"},
      required: true
    },
    {
      dataset: "res.partner",
      name: "id",
      ordinal: 0,
      nativeType: "integer",
      typeCandidate: {type: "string", origin: "declared"},
      required: true
    },
    {
      dataset: "res.partner",
      name: "x_norn_ref",
      ordinal: 1,
      nativeType: "char",
      typeCandidate: {type: "string", origin: "declared"},
      required: true
    },
    {
      dataset: "res.partner",
      name: "label",
      ordinal: 2,
      nativeType: "char",
      typeCandidate: {type: "string", origin: "declared"},
      required: true
    },
    {
      dataset: "res.partner",
      name: "role",
      ordinal: 3,
      nativeType: "char",
      typeCandidate: {type: "string", origin: "declared"},
      required: true
    },
    {
      dataset: "sale.order.line",
      name: "id",
      ordinal: 0,
      nativeType: "integer",
      typeCandidate: {type: "string", origin: "declared"},
      required: true
    },
    {
      dataset: "sale.order.line",
      name: "x_norn_ref",
      ordinal: 1,
      nativeType: "char",
      typeCandidate: {type: "string", origin: "declared"},
      required: true
    },
    {
      dataset: "sale.order.line",
      name: "quantity",
      ordinal: 2,
      nativeType: "float",
      typeCandidate: {type: "decimal", origin: "declared"},
      required: true
    },
    {
      dataset: "sale.order.line",
      name: "unit",
      ordinal: 3,
      nativeType: "many2one",
      typeCandidate: {type: "string", origin: "declared"},
      required: true
    },
    {
      dataset: "sale.order.line",
      name: "due_at",
      ordinal: 4,
      nativeType: "char",
      typeCandidate: {type: "string", origin: "declared"},
      required: true
    },
    {
      dataset: "sale.order.line",
      name: "provider_ref",
      ordinal: 5,
      nativeType: "char",
      typeCandidate: {type: "string", origin: "declared"},
      required: true
    },
    {
      dataset: "sale.order.line",
      name: "receiver_ref",
      ordinal: 6,
      nativeType: "many2one",
      typeCandidate: {type: "string", origin: "declared"},
      required: true
    },
    {
      dataset: "sale.order.line",
      name: "holding_ref",
      ordinal: 7,
      nativeType: "char",
      typeCandidate: {type: "string", origin: "declared"},
      required: true
    }
  ],
  codeSets: [
    {id: "holding_unit", dataset: "stock.quant", field: "unit", origin: "declared", values: [{value: "g"}]},
    {id: "order_unit", dataset: "sale.order.line", field: "unit", origin: "declared", values: [{value: "g"}]},
    {
      id: "holding_valuation_method",
      dataset: "stock.quant",
      field: "valuation_method",
      origin: "declared",
      values: [{value: "moving_average"}]
    },
    {id: "holding_cost_currency", dataset: "stock.quant", field: "cost_currency", origin: "declared", values: ISO_4217_CODE_SET}
  ],
  constraints: [
    {id: "source_id_0", kind: "primary_key", dataset: "product.product", fields: ["id"], origin: "declared"},
    {id: "source_id_1", kind: "primary_key", dataset: "stock.quant", fields: ["id"], origin: "declared"},
    {id: "source_id_2", kind: "primary_key", dataset: "res.partner", fields: ["id"], origin: "declared"},
    {id: "source_id_3", kind: "primary_key", dataset: "sale.order.line", fields: ["id"], origin: "declared"}
  ]
})

const EmptyRow = Schema.Struct({})
const ItemRow = Schema.Struct({
  id: Schema.String,
  x_norn_ref: Schema.String,
  code: Schema.String,
  label: Schema.String,
})
const HoldingRow = Schema.Struct({
  id: Schema.String,
  x_norn_ref: Schema.String,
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
  write_date: Schema.String,
})
const PartyRow = Schema.Struct({
  id: Schema.String,
  x_norn_ref: Schema.String,
  label: Schema.String,
  role: Schema.String,
})
const OrderRow = Schema.Struct({
  id: Schema.String,
  x_norn_ref: Schema.String,
  quantity: Norn.decimal(6),
  unit: Schema.Literals(["g"]),
  due_at: Norn.timestamp("utc"),
  provider_ref: Schema.String,
  receiver_ref: Schema.String,
  holding_ref: Schema.String,
})

export const RestMapping = Norn.mapping({
  id: "odoo.rest.mapping",
  title: "Odoo REST observations to the REA canon",
  version: "0.2.0",
  source: {schemaId: "odoo.rest.source", version: "0.1.0", sha256: "b6fbf57e1178f8913782544fd20ab7ca5f4fa86eebdcbfacdfef48aa3a15573a"},
  sourceContract: {kind: "generic"},
  interfaces: [Catalog, Resource, Agent, AgentRole, Commitment],
  maps: [
    {
      id: "item",
      source: {dataset: "product.product"},
      target: {type: Item, interface: Catalog},
      subject: Norn.expression(ItemRow, input => input.x_norn_ref),
      sourceRecord: Norn.expression(ItemRow, input => "odoo/rest/product.product/" + input.id),
      properties: [
        {property: "id", value: Norn.expression(ItemRow, input => input.x_norn_ref)},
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
      source: {dataset: "stock.quant"},
      target: {type: Holding, interface: Resource},
      subject: Norn.expression(HoldingRow, input => input.x_norn_ref),
      sourceRecord: Norn.expression(HoldingRow, input => "odoo/rest/stock.quant/" + input.id),
      properties: [
        {property: "resource_code", value: Norn.expression(HoldingRow, input => input.resource_code)},
        {property: "quantity", value: Norn.expression(HoldingRow, input => input.quantity)},
        // Odoo's `write_date` ("YYYY-MM-DD HH:MM:SS", UTC) to the day: the mapping profile cannot rebuild
        // the time of day, every snapshot grain is at least a day, and same-day changes keep their order
        // by version (this feed commits in `write_date` order).
        {property: "observed_at", value: Norn.expression(HoldingRow, input => Norn.resolveLocalTimestamp(Norn.take(input.write_date, 10) + "T00:00:00", "UTC", "reject"))},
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
      source: {dataset: "res.partner"},
      target: {type: Party, interface: Agent},
      subject: Norn.expression(PartyRow, input => input.x_norn_ref),
      sourceRecord: Norn.expression(PartyRow, input => "odoo/rest/res.partner/" + input.id),
      properties: [
        {property: "display_name", value: Norn.expression(PartyRow, input => input.label)},
        {property: "kind", value: Norn.expression(EmptyRow, () => "organization")},
      ],
      ignoredFields: [{field: "role", reason: "Mapped separately as an AgentRole; a customer role is not an Agent subtype."}]
    },
    {
      id: "party_role",
      source: {dataset: "res.partner"},
      target: {type: PartyRole, interface: AgentRole},
      subject: Norn.expression(PartyRow, input => input.x_norn_ref + "/role/" + input.role),
      sourceRecord: Norn.expression(PartyRow, input => "odoo/rest/res.partner/" + input.id),
      properties: [
        {property: "role", value: Norn.expression(PartyRow, input => input.role)},
        {property: "valid_from", value: Norn.expression(EmptyRow, () => null)},
        {property: "valid_to", value: Norn.expression(EmptyRow, () => null)},
      ],
      links: [{link: "agent", targetMap: "party", key: Norn.expression(PartyRow, input => input.x_norn_ref)}],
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
      source: {dataset: "sale.order.line"},
      target: {type: OrderLine, interface: Commitment},
      subject: Norn.expression(OrderRow, input => input.x_norn_ref),
      sourceRecord: Norn.expression(OrderRow, input => "odoo/rest/sale.order.line/" + input.id),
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
  id: "odoo.rest.connector",
  title: "Odoo REST JSON-2 reads",
  version: "0.1.0",
  auth: {
    kind: "api_key",
    authId: "odoo_rest",
    placement: "header",
    name: "Authorization",
    secretRef: "odoo_rest_api_key",
    prefix: "bearer "
  },
  resources: [
    {
      kind: "paginated",
      resourceId: "web_search_read",
      endpoint: "/json/2/{model}/web_search_read",
      method: "POST",
      pageParam: "offset",
      itemsPath: "/records"
    }
  ],
  mappings: [],
  pull: {
    source: "odoo",
    pipeline: "norn-pull/1+odoo.rest.connector@0.1.0",
    feeds: [
      {
        dataset: "res.partner",
        request: {
          method: "POST",
          path: "/json/2/res.partner/web_search_read",
          headers: {"Content-Type": "application/json"},
          body: {
            domain: [["x_norn_ref", "!=", false], "|", ["write_date", ">", "{{version}}"], "&", ["write_date", "=", "{{version}}"], ["id", ">", "{{id}}"]],
            specification: {write_date: {}, x_norn_ref: {}, name: {}, x_norn_role: {}},
            order: "write_date asc, id asc",
            limit: "{{size}}"
          }
        },
        itemsPath: "/records",
        paging: {kind: "keyset", size: 100},
        idPath: "/id",
        versionPath: "/write_date",
        fields: {id: "text:/id", x_norn_ref: "/x_norn_ref", label: "/name", role: "/x_norn_role"},
        initial: {version: "1970-01-01 00:00:00", id: 0}
      },
      {
        dataset: "product.product",
        request: {
          method: "POST",
          path: "/json/2/product.product/web_search_read",
          headers: {"Content-Type": "application/json"},
          body: {
            domain: [["x_norn_ref", "!=", false], "|", ["write_date", ">", "{{version}}"], "&", ["write_date", "=", "{{version}}"], ["id", ">", "{{id}}"]],
            specification: {write_date: {}, x_norn_ref: {}, default_code: {}, name: {}, barcode: {}, list_price: {}},
            order: "write_date asc, id asc",
            limit: "{{size}}"
          }
        },
        itemsPath: "/records",
        paging: {kind: "keyset", size: 100},
        idPath: "/id",
        versionPath: "/write_date",
        fields: {id: "text:/id", x_norn_ref: "/x_norn_ref", code: "/default_code", label: "/name", sku: "/barcode", price: "/list_price"},
        initial: {version: "1970-01-01 00:00:00", id: 0}
      },
      {
        dataset: "stock.quant",
        request: {
          method: "POST",
          path: "/json/2/stock.quant/web_search_read",
          headers: {"Content-Type": "application/json"},
          body: {
            domain: [["x_norn_ref", "!=", false], "|", ["write_date", ">", "{{version}}"], "&", ["write_date", "=", "{{version}}"], ["id", ">", "{{id}}"]],
            specification: {
              write_date: {},
              x_norn_ref: {},
              quantity: {},
              x_custodian_ref: {},
              x_stock_cost: {},
              x_cost_currency: {},
              x_valuation_method: {},
              product_id: {fields: {x_norn_ref: {}, default_code: {}}},
              product_uom_id: {fields: {name: {}}},
              location_id: {fields: {name: {}}},
              owner_id: {fields: {x_norn_ref: {}}}
            },
            order: "write_date asc, id asc",
            limit: "{{size}}"
          }
        },
        itemsPath: "/records",
        paging: {kind: "keyset", size: 100},
        idPath: "/id",
        versionPath: "/write_date",
        fields: {
          id: "text:/id",
          x_norn_ref: "/x_norn_ref",
          resource_code: "/product_id/default_code",
          quantity: "/quantity",
          unit: "/product_uom_id/name",
          location: "/location_id/name",
          item_ref: "/product_id/x_norn_ref",
          owner_ref: "/owner_id/x_norn_ref",
          custodian_ref: "/x_custodian_ref",
          stock_cost: "/x_stock_cost",
          cost_currency: "/x_cost_currency",
          valuation_method: "/x_valuation_method",
          write_date: "/write_date"
        },
        initial: {version: "1970-01-01 00:00:00", id: 0}
      },
      {
        dataset: "sale.order.line",
        request: {
          method: "POST",
          path: "/json/2/sale.order.line/web_search_read",
          headers: {"Content-Type": "application/json"},
          body: {
            domain: [["x_norn_ref", "!=", false], "|", ["write_date", ">", "{{version}}"], "&", ["write_date", "=", "{{version}}"], ["id", ">", "{{id}}"]],
            specification: {
              write_date: {},
              x_norn_ref: {},
              product_uom_qty: {},
              product_uom_id: {fields: {name: {}}},
              order_partner_id: {fields: {x_norn_ref: {}}},
              x_provider_ref: {},
              x_holding_ref: {},
              x_due_at: {}
            },
            order: "write_date asc, id asc",
            limit: "{{size}}"
          }
        },
        itemsPath: "/records",
        paging: {kind: "keyset", size: 100},
        idPath: "/id",
        versionPath: "/write_date",
        fields: {
          id: "text:/id",
          x_norn_ref: "/x_norn_ref",
          quantity: "/product_uom_qty",
          unit: "/product_uom_id/name",
          due_at: "/x_due_at",
          provider_ref: "/x_provider_ref",
          receiver_ref: "/order_partner_id/x_norn_ref",
          holding_ref: "/x_holding_ref"
        },
        initial: {version: "1970-01-01 00:00:00", id: 0}
      }
    ]
  }
})
