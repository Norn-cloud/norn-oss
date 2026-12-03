import { Norn } from "@norn/authoring"
import { Schema } from "effect"

export const Reading = Norn.type({
  name: "demo.Reading",
  title: "Reading",
  version: "0.1.0",
  role: "happening",
  implements: ["core.Observation"],
  properties: Schema.Struct({
    observation_id: Schema.String,
    source_system: Schema.String,
    source_record: Schema.String,
    phenomenon_time: Schema.NullOr(Norn.json()),
    result_time: Schema.NullOr(Schema.Int),
    knowledge_frontier: Schema.NullOr(Schema.Int),
  }),
  identity: ["observation_id"],
})
