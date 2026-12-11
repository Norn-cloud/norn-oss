import { Norn } from "@norn/authoring"
import { Schema } from "effect"

export const Submission = Norn.interfaceType({
  name: "publishing.Submission",
  title: "Catalog submission",
  version: "1.0.0",
  extends: ["canon.Catalog"],
  properties: Schema.Struct({ submitted_by: Schema.String }),
})
