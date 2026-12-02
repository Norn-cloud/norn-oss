import { Schema } from "effect"
import { Norn } from "@norn/authoring"

export const Demand = Norn.type({
  name: "roster.Demand",
  title: "Shift demand",
  version: "0.1.0",
  properties: Schema.Struct({ demand_id: Schema.String, shifts: Schema.Int }),
  identity: [{ name: "primary", properties: ["demand_id"] }],
})

export const Week = Norn.type({
  name: "roster.Week",
  title: "Roster week",
  version: "0.1.0",
  properties: Schema.Struct({
    week_id: Schema.String,
    assignment: Schema.NullOr(Schema.String),
    receipt: Schema.NullOr(Schema.String),
    status: Schema.Literals(["draft", "published"]),
  }),
  identity: [{ name: "primary", properties: ["week_id"] }],
  defaults: { status: "draft" },
  lifecycles: [
    {
      property: "status",
      initial: ["draft"],
      terminal: ["published"],
      transitions: [{ id: "publish", from: ["draft"], to: "published" }],
    },
  ],
})

export const SetDemand = Norn.action({
  id: "roster.demand.set",
  title: "Set shift demand",
  version: "0.1.0",
  scopeRequired: ["orgId", "environmentId"],
  idempotent: true,
  ledgered: true,
  input: Schema.Struct({ demand_id: Schema.String, shifts: Schema.Int }),
  output: Schema.Struct({ demand_id: Schema.String }),
  writes: [
    { type: Demand, change: "created" },
    { type: Demand, change: "modified" },
  ],
  effect: { kind: "upsert_input_object", type: Demand, objectIdField: "demand_id" },
})

export const OpenWeek = Norn.action({
  id: "roster.week.open",
  title: "Open roster week",
  version: "0.1.0",
  scopeRequired: ["orgId", "environmentId"],
  idempotent: true,
  ledgered: true,
  input: Schema.Struct({ week_id: Schema.String }),
  output: Schema.Struct({ week_id: Schema.String }),
  writes: [
    { type: Week, change: "created" },
    { type: Week, change: "modified" },
  ],
  effect: { kind: "upsert_input_object", type: Week, objectIdField: "week_id" },
})

export const PublishWeek = Norn.action({
  id: "roster.week.publish",
  title: "Publish solver roster",
  version: "0.1.0",
  scopeRequired: ["orgId", "environmentId"],
  idempotent: true,
  ledgered: true,
  input: Schema.Struct({ week_id: Schema.String, receipt: Schema.String }),
  output: Schema.Struct({ week_id: Schema.String }),
  writes: [{ type: Week, change: "modified" }],
  effect: {
    kind: "fire_transition",
    type: Week,
    objectIdField: "week_id",
    lifecycle: "status",
    transition: "publish",
    acceptReceipt: {
      referenceField: "receipt",
      manifestDigest: "sha256:fb12b19046c61637e3ad8c2ecbf81444cca8bc36262cbd9368f93a0cb9e02226",
      digestProperty: "receipt",
      resultBindings: { assignment: "assignment" },
    },
  },
})
