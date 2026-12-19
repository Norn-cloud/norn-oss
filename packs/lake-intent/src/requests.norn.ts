import { Norn, T } from "@norn/authoring/v2"

export const requests = Norn.domain({
  namespace: "requests",
  version: "2.0.0",
  scope: ["org", "environment"],
  access: "requests.policy",
})

export const Request = Norn.object(requests, {
  name: "Request",
  implements: ["core.Process"],
  unique: [["id"]],
  properties: {
    id: T.text({ maxBytes: 256 }),
    kind: T.enum(["leave", "help"]),
    observation: T.text({ maxBytes: 256 }),
    start: T.text({ maxBytes: 10 }),
    end: T.text({ maxBytes: 10 }),
    priority: T.enum(["urgent", "routine"]),
    queue: T.enum(["accounts", "people"]),
  },
  invariants: {
    stable_request: (row) => row.id !== "" && row.id === row.observation,
    routed_terms: (row) =>
      row.kind === "leave"
        ? row.queue === "people" && row.start !== "" && row.end !== "" && row.start <= row.end
        : row.queue === "accounts" && row.start === "" && row.end === "",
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

export const requestLabels = Norn.lexicon(requests, {
  id: "request_labels",
  title: "Request terminology",
  layer: "base",
  requiredLocales: ["en", "ar-EG"],
  reviewStatus: "needs_review",
  entries: [
    {
      target: { kind: "objectType", objectType: "requests.Request" },
      label: { en: "Request", "ar-EG": "طلب" },
      aliases: { en: ["Requests", "Service request"], "ar-EG": ["طلبات"] },
    },
    {
      target: { kind: "enumValue", objectType: "requests.Request", property: "kind", value: "leave" },
      label: { en: "Time off", "ar-EG": "إجازة" },
      aliases: {
        en: ["PTO", "Annual leave", "Take leave", "Vacation", "Day off", "Holiday"],
        "ar-EG": ["أجازة", "عطلة", "إجازة سنوية"],
      },
    },
    {
      target: { kind: "enumValue", objectType: "requests.Request", property: "kind", value: "help" },
      label: { en: "Sign-in help", "ar-EG": "مساعدة في تسجيل الدخول" },
      aliases: { en: ["Account access", "Can't sign in", "Can't log in", "Locked out", "Password reset"], "ar-EG": ["نسيت كلمة السر"] },
    },
  ],
})
