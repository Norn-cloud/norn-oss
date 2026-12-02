import { Schema } from "effect"

export const Quarantined = Schema.Struct({
  objectType: Schema.String,
  items: Schema.Array(Schema.Struct({ id: Schema.String, openFindings: Schema.NumberFromString })),
  approximate: Schema.Boolean,
  scanLimit: Schema.NumberFromString,
})
export type Quarantined = typeof Quarantined.Type
