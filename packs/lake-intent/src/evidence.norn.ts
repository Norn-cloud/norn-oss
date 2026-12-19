import { Norn, T } from "@norn/authoring/v2"

export const inbox = Norn.domain({
  namespace: "inbox",
  version: "2.0.0",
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
  implements: ["source.Synced"],
  markings: ["inbox.restricted"],
  unique: [["id"]],
  properties: {
    id: T.text({ maxBytes: 64 }),
    graph: T.text({ maxBytes: 32768 }),
    selection: T.text({ maxBytes: 32768 }),
  },
})

export const Target = Norn.object(inbox, {
  name: "Target",
  implements: ["source.Synced"],
  markings: ["inbox.restricted"],
  unique: [["id"]],
  properties: {
    id: T.text({ maxBytes: 2048 }),
    title: T.text({ maxBytes: 256 }),
    reviewed_digest: T.text({ maxBytes: 64 }),
  },
})

export const register = Norn.action(inbox, {
  id: "register",
  produces: { target: Target },
  input: { id: Target.properties.id, title: Target.properties.title },
  decide: (ctx) => ({ write: { target: { id: ctx.input.id, title: ctx.input.title, reviewed_digest: "" } } }),
})

export const stage = Norn.action(inbox, {
  id: "stage",
  produces: { evidence: Evidence },
  input: { id: Evidence.properties.id, graph: Evidence.properties.graph, selection: Evidence.properties.selection },
  decide: (ctx) => ({
    write: { evidence: { id: ctx.input.id, graph: ctx.input.graph, selection: ctx.input.selection } },
  }),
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
  implements: ["data.Observation"],
  markings: ["inbox.restricted"],
  unique: [["observation_id"]],
  properties: {
    observation_id: T.text({ maxBytes: 64 }),
    occurred_at: T.named("core.time.instant", T.instant()),
    observed_at: T.named("core.time.instant", T.instant()),
    source_system: T.text({ maxBytes: 2048 }),
    observable_property: T.text({ maxBytes: 64 }),
    payload_digest: T.text({ maxBytes: 64 }),
    digest: T.text({ maxBytes: 64 }),
    locator: T.text({ maxBytes: 8192 }),
  },
})

export const observe = Norn.action(inbox, {
  id: "observe",
  produces: { observation: Observation },
  input: {
    observation_id: Observation.properties.observation_id,
    occurred_at: Observation.properties.occurred_at,
    observed_at: Observation.properties.observed_at,
    source_system: Observation.properties.source_system,
    digest: Observation.properties.digest,
    locator: Observation.properties.locator,
  },
  decide: (ctx) => ({
    write: {
      observation: {
        observation_id: ctx.input.observation_id,
        occurred_at: ctx.input.occurred_at,
        observed_at: ctx.input.observed_at,
        source_system: ctx.input.source_system,
        observable_property: "content",
        payload_digest: ctx.input.digest,
        digest: ctx.input.digest,
        locator: ctx.input.locator,
      },
    },
  }),
})
