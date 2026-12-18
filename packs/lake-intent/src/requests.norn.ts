import { Norn, T } from "@norn/authoring/v2"

export const requests = Norn.domain({
  namespace: "requests",
  version: "1.0.0",
  scope: ["org", "environment"],
  access: "requests.policy",
})

export const Request = Norn.object(requests, {
  name: "Request",
  implements: ["requests.ServiceRequest"],
  properties: {
    id: T.text({ maxBytes: 256 }),
    kind: T.enum(["leave", "help"]),
    observation: T.text({ maxBytes: 256 }),
    start: T.text({ maxBytes: 10 }),
    end: T.text({ maxBytes: 10 }),
    priority: T.enum(["urgent", "routine"]),
    queue: T.enum(["accounts", "people"]),
  },
})

export const InvalidRequest = Norn.refusal(requests, { code: "invalid_request", status: "invalid" })

export const submit = Norn.action(requests, {
  id: "submit",
  produces: { request: Request },
  input: {
    kind: Request.properties.kind,
    observation: Request.properties.observation,
    start: Request.properties.start,
    end: Request.properties.end,
    priority: Request.properties.priority,
    queue: Request.properties.queue,
  },
  refusal: [InvalidRequest],
  decide: (ctx) => ({
    refuse: [
      Norn.refuseIf(ctx.input.observation === "", InvalidRequest),
      Norn.refuseIf(ctx.input.kind === "leave" && (ctx.input.queue !== "people" || ctx.input.start === "" || ctx.input.end === "" || ctx.input.start > ctx.input.end), InvalidRequest),
      Norn.refuseIf(ctx.input.kind === "help" && (ctx.input.queue !== "accounts" || ctx.input.start !== "" || ctx.input.end !== ""), InvalidRequest),
    ],
    write: {
      request: {
        id: ctx.input.observation,
        kind: ctx.input.kind,
        observation: ctx.input.observation,
        start: ctx.input.start,
        end: ctx.input.end,
        priority: ctx.input.priority,
        queue: ctx.input.queue,
      },
    },
  }),
})

export const policy = Norn.access(requests, {
  id: "policy",
  grants: { requester: [submit] },
})
