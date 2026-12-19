import { Norn, T } from "@norn/authoring/v2"

export const studio = Norn.domain({
  namespace: "studio",
  version: "2.0.0",
  scope: ["org", "environment"],
  access: "studio.author",
})

export const presetId = T.text({ maxBytes: 64 })
