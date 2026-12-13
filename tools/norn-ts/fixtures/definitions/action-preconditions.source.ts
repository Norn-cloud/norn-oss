import { Schema } from "effect"
import { Norn } from "@norn/authoring"

export const Season = Norn.type({
  name: "fashion.Season",
  title: "Season",
  version: "0.1.0",
  properties: Schema.Struct({ code: Schema.String, brand: Schema.String }),
  identity: [{ name: "primary", properties: ["code"] }],
})

export const CreateSeason = Norn.action({
  id: "fashion.season.create",
  title: "Create season",
  version: "0.1.0",
  scopeRequired: ["orgId", "environmentId"],
  idempotent: true,
  ledgered: true,
  input: Schema.Struct({ code: Schema.String, brand: Schema.String }),
  output: Schema.Struct({ code: Schema.String }),
  derive: [
    { field: "code", expression: (ctx) => ctx.input.code.trim() },
    { field: "code", expression: (ctx) => Norn.take(ctx.input.code, 16), inputRequired: true },
    { field: "brand", expression: (ctx) => ctx.input.brand ?? "NORN", inputRequired: false },
  ],
  slice: [{ name: "existing", type: Season, key: { property: { from: "input", property: "code" } } }],
  preconditions: [(ctx) => ctx.slice.existing.brand === ctx.input.brand],
  writes: [{ type: Season, change: "created" }],
  effect: { kind: "upsert_input_object", type: Season, objectIdField: "code", writeMode: { kind: "create_only" } },
})
