import { Norn, T } from "@norn/authoring/v2"

export const inbox = Norn.domain({
  namespace: "inbox",
  version: "1.0.0",
  scope: ["org", "environment"],
  access: "inbox.reviewers",
})

export const reviewers = Norn.access(inbox, {
  id: "reviewers",
  roles: ["reviewer"],
  reveal: { reviewer: ["inbox.restricted"] },
})

export const Evidence = Norn.object(inbox, {
  name: "Evidence",
  implements: ["inbox.SourceEvidence"],
  markings: ["inbox.restricted"],
  properties: { graph: T.text({ maxBytes: 32768 }), selection: T.text({ maxBytes: 32768 }) },
})

export const Target = Norn.object(inbox, {
  name: "Target",
  implements: ["inbox.ReviewTarget"],
  markings: ["inbox.restricted"],
  properties: {
    title: T.text({ maxBytes: 256 }),
    reviewed_digest: T.text({ maxBytes: 64 }),
  },
})

export const register = Norn.action(inbox, {
  id: "register",
  produces: { target: Target },
  input: { title: Target.properties.title },
  decide: (ctx) => ({ write: { target: { title: ctx.input.title, reviewed_digest: "" } } }),
})

export const stage = Norn.action(inbox, {
  id: "stage",
  produces: { evidence: Evidence },
  input: { graph: Evidence.properties.graph, selection: Evidence.properties.selection },
  decide: (ctx) => ({ write: { evidence: { graph: ctx.input.graph, selection: ctx.input.selection } } }),
})

export const acknowledge = Norn.action(inbox, {
  id: "acknowledge",
  pins: { target: Target },
  input: { digest: Target.properties.reviewed_digest },
  review: {
    subjectType: Evidence,
    graphProperty: "graph",
    keys: { target: "reference" },
    inputs: { digest: "source_digest" },
  },
  decide: (ctx) => ({ write: { target: { reviewed_digest: ctx.input.digest } } }),
})

export const Observation = Norn.object(inbox, {
  name: "Observation",
  implements: ["inbox.SourceObservation"],
  markings: ["inbox.restricted"],
  properties: {
    digest: T.text({ maxBytes: 64 }),
    locator: T.text({ maxBytes: 8192 }),
  },
})

export const observe = Norn.action(inbox, {
  id: "observe",
  produces: { observation: Observation },
  input: { digest: Observation.properties.digest, locator: Observation.properties.locator },
  decide: (ctx) => ({ write: { observation: { digest: ctx.input.digest, locator: ctx.input.locator } } }),
})
