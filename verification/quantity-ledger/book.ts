import { Schema } from "effect"
import { Ledger, Norn } from "@norn/authoring"

const quantity = { op: "parameter", parameterId: "q" } as const
const outgoing = { op: "subtract", left: { op: "literal", unscaled: "0", scale: 0 }, right: quantity } as const

export const Transfer = Norn.template({
  params: [{ parameterId: "q", scale: 0, minUnscaled: "-100", maxUnscaled: "100" }],
  legs: [
    { legId: "mass-out", unitId: "grams", accountId: "source", layer: "posted", amount: outgoing },
    { legId: "mass-in", unitId: "grams", accountId: "stock", layer: "posted", amount: quantity },
    { legId: "items-out", unitId: "items", accountId: "source", layer: "posted", amount: outgoing },
    { legId: "items-in", unitId: "items", accountId: "stock", layer: "posted", amount: quantity },
  ],
})

export const Book = Norn.ledger("inventory.book", {
  version: "1.0.0",
  ontologyArtifact: {
    artifactId: "norn.ontology-pack.quantity-units",
    artifactVersion: "0.1.0",
    artifactSha256: "48964af0723b9f01a72429a6f910618a9aec071d8c8f52c99c531ec775948a94",
  },
  units: [
    { unitId: "grams", unitTermId: "norn.measure.unit.gram", quantityKindTermId: "norn.measure.quantity-kind.mass", precision: 0 },
    { unitId: "items", unitTermId: "norn.measure.unit.count", quantityKindTermId: "norn.measure.quantity-kind.count", precision: 0 },
  ],
  layers: [{ layerId: "posted" }],
  accounts: [
    { accountId: "source", allowedUnitIds: ["grams", "items"] },
    { accountId: "stock", allowedUnitIds: ["grams", "items"] },
  ],
  accountLimit: 2,
  unrestrictedAccounts: ["source"],
  templates: { transfer: Transfer },
})

const Record = Norn.type({
  name: "inventory.Transfer", title: "Inventory transfer", version: "1.0.0",
  properties: Schema.Struct({ id: Schema.String, amount: Schema.String }),
  identity: ["id"],
})
const Version = Schema.Struct({ account: Schema.String, unit: Schema.String, layer: Schema.String, version: Schema.Int })
export const Post = Norn.action({
  id: "inventory.transfer", title: "Transfer inventory", version: "1.0.0",
  scopeRequired: ["orgId", "environmentId"], ledgered: true, idempotent: true,
  input: Schema.Struct({ id: Schema.String, amount: Schema.String, versions: Schema.Array(Version) }),
  output: Schema.Struct({ id: Schema.String }),
  writes: [{ type: Record, change: "created" }, { type: Record, change: "modified" }],
  effect: { kind: "upsert_input_object", type: Record, objectIdField: "id" },
  quantityEffect: Ledger.post("transfer", {
    ledgerId: "inventory.book", postingIdField: "id", balanceVersionsField: "versions",
    parameters: { q: { field: "amount", scale: 0 } },
  }),
})
