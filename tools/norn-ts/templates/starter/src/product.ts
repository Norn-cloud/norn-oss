import { Norn } from "@norn/authoring"
import { Schema } from "effect"

const domain = Norn.domain({ version: "0.1.0" })

export const Product = domain.type({
  name: "__NAMESPACE__.Product", title: "Product",
  properties: Schema.Struct({ sku: Schema.String, name: Schema.String, price: Norn.decimal(2) }),
  identity: ["sku"],
})

export const AddProduct = domain.upsertAction(Product, {
  id: "__NAMESPACE__.product.add", title: "Add product", writeMode: { kind: "create_only" },
})
