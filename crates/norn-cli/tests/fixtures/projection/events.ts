import { Schema } from "effect"
import { Norn } from "@norn/authoring"

const Event = Norn.type({
  name: "stock.Event", title: "Stock event", version: "1.0.0",
  properties: Schema.Struct({
    event_id: Schema.String,
    quantity: Norn.decimal(2, { additivity: { kind: "additive" } }),
    recorded_at: Norn.timestamp("utc"),
  }),
  identity: [{ name: "primary", properties: ["event_id"] }],
})

const Quantity = Norn.question({
  name: "stock.quantity", of: Event,
  measure: Norn.metricId({ kind: "sum", of: Event, property: "quantity", time: "recorded_at" }),
  by: [], where: [], population: { kind: "authorized_objects" },
  asOf: { basis: "effective", from: "2026-01-01T00:00:00Z", to: "2026-02-01T00:00:00Z",
    freshness: { kind: "live", maxAgeMs: 5000 } },
})

const Moves = Norn.projection({
  id: "stock.moves", title: "Stock moves", version: "1.0.0", inputs: { event: Event },
  nodes: { events: { op: "scan", input: "event" } }, output: "events",
  questions: [Quantity], drillTo: "event",
})

const Publish = Norn.action({
  id: "stock.publish", title: "Publish stock event", version: "1.0.0",
  input: Schema.Struct({ event_id: Schema.String, quantity: Schema.Int, recorded_at: Schema.String }), output: Schema.Struct({ event_id: Schema.String }),
  scopeRequired: ["orgId", "environmentId"], idempotent: true, ledgered: true,
  effect: { kind: "upsert_input_object", type: Event, objectIdField: "event_id", writeMode: { kind: "update_only" } },
  writes: [{ type: Event, change: "modified" }],
  commands: [{ connector: "stock.feed", operation: "create", doctype: "Event" }],
})

const Feed = Norn.connector({
  id: "stock.feed", title: "Stock feed", version: "1.0.0", auth: { kind: "none" },
  resources: [{ kind: "webhook", resourceId: "events", eventType: "received", payloadPath: "$" }],
  mappings: [{ kind: "field", resourceId: "events", sourcePath: "$.id", into: Event, targetField: "event_id" }],
  commands: [{ action: Publish, operation: "create", doctypes: ["Event"], method: "POST", endpoint: "/events" }],
  deadLetterPolicy: { maxFailures: 3, route: "queue" },
})

export const Stock = Norn.pack({
  id: "stock.inventory", title: "Inventory", version: "1.0.0", provides: ["stock.moves"],
  artifacts: [Event, Moves, Publish, Feed],
})
