import { Norn, T } from "@norn/authoring/v2"

export const publishing = Norn.domain({
  namespace: "publishing",
  version: "1.0.0",
  scope: ["org", "environment"],
  access: "publishing.policy",
})

export const Submission = Norn.object(publishing, {
  name: "Submission",
  implements: ["canon.Catalog"],
  properties: {
    id: T.text({ maxBytes: 64 }),
    code: T.text({ maxBytes: 64 }),
    label: T.text({ maxBytes: 240 }),
    submitted_by: T.text({ maxBytes: 256 }),
  },
})

export const policy = Norn.access(publishing, {
  id: "policy",
  roles: ["author", "reviewer", "editor"],
})
