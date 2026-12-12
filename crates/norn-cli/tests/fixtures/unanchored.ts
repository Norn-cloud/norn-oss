import { Schema } from "effect"
import { Norn } from "@norn/authoring"
export const Item = Norn.type({ name: "acme.Item", title: "Item", version: "0.1.0",
  properties: Schema.Struct({ id: Schema.String }), identity: [{ name: "primary", properties: ["id"] }] })
