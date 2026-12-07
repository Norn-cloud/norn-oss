import { Schema } from "effect"
import { Ledger, Norn } from "@norn/authoring"

const amount = { op: "parameter", parameterId: "q" } as const
const transfer = Norn.template({
  params: [{ parameterId: "q", scale: 6, minUnscaled: "-10000000", maxUnscaled: "10000000" }],
  legs: [
    { legId: "credit", accountId: "stock", unitId: "grams", layer: "posted", amount },
    {
      legId: "debit", accountId: "source", unitId: "grams", layer: "posted",
      amount: { op: "subtract", left: { op: "literal", unscaled: "0", scale: 6 }, right: amount },
    },
  ],
})

export const Book = Norn.ledger("inventory.book", {
  version: "1.0.0",
  ontologyArtifact: "quantity-units",
  units: [{
    unitId: "grams", unitTermId: "norn.measure.unit.gram",
    quantityKindTermId: "norn.measure.quantity-kind.mass", precision: 6,
  }],
  layers: [{ layerId: "posted" }],
  accounts: [
    { accountId: "source", allowedUnitIds: ["grams"] },
    { accountId: "stock", allowedUnitIds: ["grams"] },
  ],
  accountLimit: 2,
  unrestrictedAccounts: ["source"],
  templates: { transfer },
})
export const Pack = Norn.pack({
  id: "inventory.pack", title: "Inventory", version: "1.0.0", artifacts: [Book],
})

const Entry = Norn.type({
  name: "inventory.Transfer", title: "Transfer", version: "1.0.0",
  properties: Schema.Struct({ id: Schema.String, amount: Norn.decimal(6) }),
  identity: ["id"],
})
const Version = Schema.Struct({
  account: Schema.String, unit: Schema.String, layer: Schema.String, version: Schema.Int,
})
export const Post = Norn.action({
  id: "inventory.transfer", title: "Transfer inventory", version: "1.0.0",
  input: Schema.Struct({ id: Schema.String, amount: Norn.decimal(6), versions: Schema.Array(Version) }),
  output: Schema.Struct({ id: Schema.String }),
  writes: [{ type: Entry, change: "created" }, { type: Entry, change: "modified" }],
  effect: { kind: "upsert_input_object", type: Entry, objectIdField: "id" },
  quantityEffect: Ledger.post("transfer", {
    ledgerId: "inventory.book", postingIdField: "id", balanceVersionsField: "versions",
    parameters: { q: { field: "amount", scale: 6 } },
  }),
})
