import { Schema } from "effect"
import { Norn } from "@norn/authoring"
import { Agent, AgentRole, Resource, EconomicEvent, Commitment, LedgerEffect } from "../rea/rea.ts"

export const Catalog = Norn.interfaceType({
  name: "canon.Catalog", title: "Catalog metadata, never stock", version: "0.1.0",
  properties: Schema.Struct({ id: Schema.String, code: Schema.String, label: Schema.String }),
})
export const Item = Norn.type({
  name: "canon.Item", title: "Item", version: "0.1.0", implements: [Catalog],
  properties: Schema.Struct({ id: Schema.String, code: Schema.String, label: Schema.String }),
  identity: [{ name: "primary", properties: ["id"] }],
})
export const Party = Norn.type({
  name: "canon.Party", title: "Party", version: "0.1.0", implements: [Agent],
  properties: Schema.Struct({ display_name: Norn.ref("core.display_name"), kind: Schema.Literals(["person", "organization", "system"]) }),
})
export const PartyRole = Norn.type({
  name: "canon.PartyRole", title: "Source party role", version: "0.1.0", implements: [AgentRole],
  properties: Schema.Struct({ role: Norn.ref("core.code"), valid_from: Schema.NullOr(Norn.ref("iso8601.date")), valid_to: Schema.NullOr(Norn.ref("iso8601.date")) }),
  links: [
    { id: "agent", target: Party, cardinality: { to: "one", from: "many", required: true } },
    { id: "counterparty", target: Party, cardinality: { to: "one", from: "many" } },
  ],
})
/**
 * The ISO 4217 codes a canon currency admits: SIX list one (the active codes, published 2026-09-17),
 * less XTS (testing) and XXX (no currency). Every canon currency enum is this list, and every pack
 * declares its source currency fields with {@link ISO_4217_CODE_SET}, so a real source's EGP or EUR
 * maps like USD. The three-systems test holds the two lists and every use equal.
 */
export const ISO_4217 = [
  "AED", "AFN", "ALL", "AMD", "AOA", "ARS", "AUD", "AWG", "AZN", "BAM", "BBD", "BDT", "BHD", "BIF",
  "BMD", "BND", "BOB", "BOV", "BRL", "BSD", "BTN", "BWP", "BYN", "BZD", "CAD", "CDF", "CHE", "CHF",
  "CHW", "CLF", "CLP", "CNY", "COP", "COU", "CRC", "CUP", "CVE", "CZK", "DJF", "DKK", "DOP", "DZD",
  "EGP", "ERN", "ETB", "EUR", "FJD", "FKP", "GBP", "GEL", "GHS", "GIP", "GMD", "GNF", "GTQ", "GYD",
  "HKD", "HNL", "HTG", "HUF", "IDR", "ILS", "INR", "IQD", "IRR", "ISK", "JMD", "JOD", "JPY", "KES",
  "KGS", "KHR", "KMF", "KPW", "KRW", "KWD", "KYD", "KZT", "LAK", "LBP", "LKR", "LRD", "LSL", "LYD",
  "MAD", "MDL", "MGA", "MKD", "MMK", "MNT", "MOP", "MRU", "MUR", "MVR", "MWK", "MXN", "MXV", "MYR",
  "MZN", "NAD", "NGN", "NIO", "NOK", "NPR", "NZD", "OMR", "PAB", "PEN", "PGK", "PHP", "PKR", "PLN",
  "PYG", "QAR", "RON", "RSD", "RUB", "RWF", "SAR", "SBD", "SCR", "SDG", "SEK", "SGD", "SHP", "SLE",
  "SOS", "SRD", "SSP", "STN", "SVC", "SYP", "SZL", "THB", "TJS", "TMT", "TND", "TOP", "TRY", "TTD",
  "TWD", "TZS", "UAH", "UGX", "USD", "USN", "UYI", "UYU", "UYW", "UZS", "VED", "VES", "VND", "VUV",
  "WST", "XAD", "XAF", "XAG", "XAU", "XBA", "XBB", "XBC", "XBD", "XCD", "XCG", "XDR", "XOF", "XPD",
  "XPF", "XPT", "XSU", "XUA", "YER", "ZAR", "ZMW", "ZWG",
] as const
/** {@link ISO_4217} as a source code set's values (`codeSets: [{ ..., values: ISO_4217_CODE_SET }]`). */
export const ISO_4217_CODE_SET = [
  { value: "AED" }, { value: "AFN" }, { value: "ALL" }, { value: "AMD" }, { value: "AOA" },
  { value: "ARS" }, { value: "AUD" }, { value: "AWG" }, { value: "AZN" }, { value: "BAM" },
  { value: "BBD" }, { value: "BDT" }, { value: "BHD" }, { value: "BIF" }, { value: "BMD" },
  { value: "BND" }, { value: "BOB" }, { value: "BOV" }, { value: "BRL" }, { value: "BSD" },
  { value: "BTN" }, { value: "BWP" }, { value: "BYN" }, { value: "BZD" }, { value: "CAD" },
  { value: "CDF" }, { value: "CHE" }, { value: "CHF" }, { value: "CHW" }, { value: "CLF" },
  { value: "CLP" }, { value: "CNY" }, { value: "COP" }, { value: "COU" }, { value: "CRC" },
  { value: "CUP" }, { value: "CVE" }, { value: "CZK" }, { value: "DJF" }, { value: "DKK" },
  { value: "DOP" }, { value: "DZD" }, { value: "EGP" }, { value: "ERN" }, { value: "ETB" },
  { value: "EUR" }, { value: "FJD" }, { value: "FKP" }, { value: "GBP" }, { value: "GEL" },
  { value: "GHS" }, { value: "GIP" }, { value: "GMD" }, { value: "GNF" }, { value: "GTQ" },
  { value: "GYD" }, { value: "HKD" }, { value: "HNL" }, { value: "HTG" }, { value: "HUF" },
  { value: "IDR" }, { value: "ILS" }, { value: "INR" }, { value: "IQD" }, { value: "IRR" },
  { value: "ISK" }, { value: "JMD" }, { value: "JOD" }, { value: "JPY" }, { value: "KES" },
  { value: "KGS" }, { value: "KHR" }, { value: "KMF" }, { value: "KPW" }, { value: "KRW" },
  { value: "KWD" }, { value: "KYD" }, { value: "KZT" }, { value: "LAK" }, { value: "LBP" },
  { value: "LKR" }, { value: "LRD" }, { value: "LSL" }, { value: "LYD" }, { value: "MAD" },
  { value: "MDL" }, { value: "MGA" }, { value: "MKD" }, { value: "MMK" }, { value: "MNT" },
  { value: "MOP" }, { value: "MRU" }, { value: "MUR" }, { value: "MVR" }, { value: "MWK" },
  { value: "MXN" }, { value: "MXV" }, { value: "MYR" }, { value: "MZN" }, { value: "NAD" },
  { value: "NGN" }, { value: "NIO" }, { value: "NOK" }, { value: "NPR" }, { value: "NZD" },
  { value: "OMR" }, { value: "PAB" }, { value: "PEN" }, { value: "PGK" }, { value: "PHP" },
  { value: "PKR" }, { value: "PLN" }, { value: "PYG" }, { value: "QAR" }, { value: "RON" },
  { value: "RSD" }, { value: "RUB" }, { value: "RWF" }, { value: "SAR" }, { value: "SBD" },
  { value: "SCR" }, { value: "SDG" }, { value: "SEK" }, { value: "SGD" }, { value: "SHP" },
  { value: "SLE" }, { value: "SOS" }, { value: "SRD" }, { value: "SSP" }, { value: "STN" },
  { value: "SVC" }, { value: "SYP" }, { value: "SZL" }, { value: "THB" }, { value: "TJS" },
  { value: "TMT" }, { value: "TND" }, { value: "TOP" }, { value: "TRY" }, { value: "TTD" },
  { value: "TWD" }, { value: "TZS" }, { value: "UAH" }, { value: "UGX" }, { value: "USD" },
  { value: "USN" }, { value: "UYI" }, { value: "UYU" }, { value: "UYW" }, { value: "UZS" },
  { value: "VED" }, { value: "VES" }, { value: "VND" }, { value: "VUV" }, { value: "WST" },
  { value: "XAD" }, { value: "XAF" }, { value: "XAG" }, { value: "XAU" }, { value: "XBA" },
  { value: "XBB" }, { value: "XBC" }, { value: "XBD" }, { value: "XCD" }, { value: "XCG" },
  { value: "XDR" }, { value: "XOF" }, { value: "XPD" }, { value: "XPF" }, { value: "XPT" },
  { value: "XSU" }, { value: "XUA" }, { value: "YER" }, { value: "ZAR" }, { value: "ZMW" },
  { value: "ZWG" },
] as const

const CANON_STOCK_COST_PROGRAM = {
  params: [],
  body: { lets: [
    { id: 0, ty: { kind: "option", inner: { kind: "decimal", scale: 6, lo: "-79228162514264337593543.950335", hi: "79228162514264337593543.950335" } }, op: { kind: "read", path: { alias: "self", property: "stock_cost" } } },
    { id: 1, ty: { kind: "bool" }, op: { kind: "un", fun: "is-some", arg: 0 } },
    { id: 2, ty: { kind: "option", inner: { kind: "enum", values: ISO_4217 } }, op: { kind: "read", path: { alias: "self", property: "cost_currency" } } },
    { id: 3, ty: { kind: "bool" }, op: { kind: "un", fun: "is-some", arg: 2 } },
    { id: 4, ty: { kind: "bool" }, op: { kind: "un", fun: "not", arg: 1 } },
    { id: 5, ty: { kind: "bool" }, op: { kind: "bin", fun: "or", lhs: 4, rhs: 3 } },
  ], result: 5 },
} as const

const CANON_STOCKVALUATION_COST_HAS_CURRENCY_RULE = {
  ruleId: "cost_has_currency",
  ruleVersion: "3",
  params: {},
  output: { kind: "bool" },
  slice: [{ name: "self", objectType: "canon.StockValuation", key: "triggerObject" }],
  program: CANON_STOCK_COST_PROGRAM,
} as const




const StockValuationProperties = Schema.Struct({
  stock_cost: Schema.NullOr(Norn.decimal(6, { currency: "cost_currency", additivity: { kind: "semi_additive" } })),
  cost_currency: Schema.NullOr(Schema.Literals(ISO_4217)),
})
export const StockValuation = Norn.interfaceType({
  name: "canon.StockValuation", title: "Valued stock", version: "0.1.0",
  properties: StockValuationProperties,
  invariants: [{ id: "cost_has_currency", message: "A stock cost names its currency.",
    classification: "integrity",
    rule: CANON_STOCKVALUATION_COST_HAS_CURRENCY_RULE,
  }],
})
export const Holding = Norn.type({
  name: "canon.Holding", title: "Owner and location partitioned holding", version: "0.1.0", implements: [Resource, StockValuation],
  properties: Schema.Struct({
    resource_code: Norn.ref("core.code"), quantity: Norn.ref("core.quantity", { additivity: { kind: "semi_additive" }, unitSource: ["unit", "currency", "quantity_basis"] }),
    unit: Schema.NullOr(Norn.ref("ucum.unit_code")), currency: Schema.NullOr(Norn.ref("core.code")),
    valuation_method: Schema.NullOr(Schema.Literals(["fifo", "moving_average"])),
    observed_at: Norn.ref("iso8601.timestamp"),
    location: Schema.String, quantity_basis: Schema.Literals(["on_hand", "available"]), stock_cost: Schema.NullOr(Norn.decimal(6, { currency: "cost_currency", additivity: { kind: "semi_additive" } })),
    cost_currency: Schema.NullOr(Schema.Literals(ISO_4217)),
  }),
  links: [
    { id: "item", target: Item, cardinality: { to: "one", from: "many", required: true } },
    { id: "owner", target: Party, cardinality: { to: "one", from: "many" } },
    { id: "custodian", target: Party, cardinality: { to: "one", from: "many" } },
  ],
})
export const OrderLine = Norn.type({
  name: "canon.OrderLine", title: "Order-line commitment", version: "0.1.0", implements: [Commitment],
  properties: Schema.Struct({
    status: Schema.Literals(["requested", "promised", "fulfilled", "cancelled", "breached"]),
    // An ordered quantity is a flow: additive across lines and over due_at.
    due_at: Norn.ref("iso8601.timestamp"), quantity: Norn.ref("core.quantity", { additivity: { kind: "additive" }, unitSource: ["unit", "currency"] }),
    unit: Schema.NullOr(Norn.ref("ucum.unit_code")), currency: Schema.NullOr(Norn.ref("core.code")),
  }),
  links: [
    { id: "provider", target: Party, cardinality: { to: "one", from: "many", required: true } },
    { id: "receiver", target: Party, cardinality: { to: "one", from: "many", required: true } },
    { id: "resource", target: Holding, cardinality: { to: "one", from: "many" } },
  ],
})
export const Delivery = Norn.type({
  name: "canon.Delivery", title: "Delivery observation", version: "0.1.0", implements: [EconomicEvent],
  properties: Schema.Struct({
    action: Schema.Literals(["transfer_ownership", "transfer_custody", "consume", "produce"]),
    // A delivered quantity is a flow: additive across events and over occurred_at.
    occurred_at: Norn.ref("iso8601.timestamp"), quantity: Norn.ref("core.quantity", { additivity: { kind: "additive" }, unitSource: ["unit", "currency"] }),
    unit: Schema.NullOr(Norn.ref("ucum.unit_code")), currency: Schema.NullOr(Norn.ref("core.code")),
  }),
  links: [
    { id: "provider", target: Party, cardinality: { to: "one", from: "many", required: true } },
    { id: "receiver", target: Party, cardinality: { to: "one", from: "many", required: true } },
    { id: "resource", target: Holding, cardinality: { to: "one", from: "many", required: true } },
    { id: "fulfils", target: OrderLine, cardinality: { to: "one", from: "many" } },
    { id: "reverses", target: "core.EconomicEvent", cardinality: { to: "one", from: "one" } },
  ],
})
export const Posting = Norn.type({
  name: "canon.Posting", title: "Signed ledger observation, not a posting command", version: "0.1.0", implements: [LedgerEffect],
  properties: Schema.Struct({ account_code: Norn.ref("core.code"), amount: Norn.ref("core.money_amount", { additivity: { kind: "additive" }, unitSource: ["currency"] }), currency: Norn.ref("core.code"), book: Schema.String, account_role: Schema.String }),
  links: [{ id: "event", target: Delivery, cardinality: { to: "one", from: "many", required: true } }],
})
export const Settlement = Norn.interfaceType({
  name: "canon.Settlement", title: "Reported settlement evidence", version: "0.1.0",
  properties: Schema.Struct({ amount: Norn.decimal(6, { currency: "currency", additivity: { kind: "additive" } }), currency: Schema.Literals(ISO_4217), kind: Schema.Literals(["payment", "refund"]) }),
})
export const SettlementObservation = Norn.type({
  name: "canon.SettlementObservation", title: "Settlement observation", version: "0.1.0", implements: [Settlement],
  properties: Schema.Struct({ amount: Norn.decimal(6, { currency: "currency", additivity: { kind: "additive" } }), currency: Schema.Literals(ISO_4217), kind: Schema.Literals(["payment", "refund"]) }),
  links: [
    { id: "payer", target: Party, cardinality: { to: "one", from: "many", required: true } },
    { id: "payee", target: Party, cardinality: { to: "one", from: "many", required: true } },
    { id: "event", target: "core.EconomicEvent", cardinality: { to: "one", from: "many" } },
  ],
})

export const ValuationPolicy = Norn.type({
  name: "canon.ValuationPolicy", title: "Stock valuation policy", version: "0.1.0",
  properties: Schema.Struct({ id: Schema.String, label: Schema.String, valuation_method: Schema.Literals(["fifo", "moving_average"]) }),
  identity: [{ name: "primary", properties: ["id"] }],
})
export const SetValuationPolicy = Norn.action({
  id: "canon.valuation_policy.set", title: "Set stock valuation policy", version: "0.1.0",
  description: "Create or update a stock valuation policy.",
  scopeRequired: ["orgId", "environmentId"], idempotent: true, ledgered: true,
  input: Schema.Struct({ id: Schema.String, label: Schema.String, valuation_method: Schema.Literals(["fifo", "moving_average"]) }),
  output: Schema.Struct({ id: Schema.String }),
  inputLabels: {
    id: { title: "Policy code" },
    label: { title: "Name", description: "How the policy appears in reports." },
    valuation_method: { title: "Valuation method", description: "How stock on hand is valued: first in, first out, or a moving average." },
  },
  inputGroups: [
    { id: "policy", title: "Policy", fields: ["/id", "/label"] },
    { id: "valuation", title: "Valuation", fields: ["/valuation_method"] },
  ],
  writes: [{ type: ValuationPolicy, change: "created" }, { type: ValuationPolicy, change: "modified" }],
  effect: { kind: "upsert_input_object", type: ValuationPolicy, objectIdField: "id" },
})

export const ItemizedDocument = Norn.interfaceType({
  name: "canon.ItemizedDocument", title: "Itemized document", version: "0.1.0",
  description: "A document that states a total and lists the lines it is the sum of: an invoice, a receipt, an expense report or an order.",
  properties: Schema.Struct({ currency: Schema.Literals(ISO_4217), total: Norn.decimal(2, { currency: "currency", additivity: { kind: "additive" } }) }),
  links: [{ id: "lines", target: "canon.LineItem", cardinality: { to: "many", from: "one" } }],
})
export const LineItem = Norn.interfaceType({
  name: "canon.LineItem", title: "Line item", version: "0.1.0",
  description: "One line of an itemized document: the amount it adds to the document's total.",
  properties: Schema.Struct({ currency: Schema.Literals(ISO_4217), amount: Norn.decimal(2, { currency: "currency", additivity: { kind: "additive" } }) }),
  links: [{ id: "document", target: ItemizedDocument, cardinality: { to: "one", from: "many", required: true } }],
})

const LineAmount = Norn.decimal(2, { currency: "currency", additivity: { kind: "additive" } })
const ItemizedTotal = Schema.Struct({ total: LineAmount, lines: Schema.Array(Schema.Struct({ amount: LineAmount })) })

export const TotalMatchesLines = Norn.law({
  id: "canon.ItemizedDocument.total_matches_lines.law", title: "An itemized document's total equals the sum of its lines", version: "0.1.0",
  dependencies: [{ artifactId: "canon.ItemizedDocument.interface", kind: "entity", version: "0.1.0", required: true }],
  law: {
    lawVersion: "0.1", id: "canon.ItemizedDocument.total_matches_lines", owner: "canon",
    severity: "error", rationale: "A document's total must equal the sum of its lines; when they differ, a digit was usually misread or a decimal point dropped.",
    provenance: { source: "authoring_sdk", sourcePath: "registry/packs/canon/records.ts" },
    subject: "canon.ItemizedDocument",
    scope: { root: { kind: "entity", id: "canon.ItemizedDocument" }, objectTypes: ["canon.ItemizedDocument"] },
    condition: Norn.expression(ItemizedTotal, self => self.lines.length > 0),
    modality: { kind: "always" }, response: { kind: "predicate", expression: Norn.expression(ItemizedTotal, self => self.total === Norn.sum(self.lines.map(line => line.amount))) },
  },
})
