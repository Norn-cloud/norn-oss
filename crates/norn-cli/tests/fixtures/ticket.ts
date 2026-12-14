import { Schema } from "effect"
import { Norn } from "@norn/authoring"

export const Ticket = Norn.type({
  name: "ops.Ticket",
  title: "Ticket",
  version: "0.1.0",
  properties: Schema.Struct({ ticket_id: Schema.String }),
  identity: [{ name: "primary", properties: ["ticket_id"] }],
})
