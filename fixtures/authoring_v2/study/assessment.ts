import { Norn } from "@norn/authoring"
import { Schema } from "effect"

export const Assessment = Norn.interfaceType({
  name: "education.Assessment",
  title: "Learner assessment",
  version: "1.0.0",
  extends: ["core.Process"],
  properties: Schema.Struct({ learner_id: Schema.String, course_code: Schema.String }),
})
