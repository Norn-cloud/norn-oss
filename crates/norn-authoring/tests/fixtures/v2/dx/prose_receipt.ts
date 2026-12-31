import { Norn, T } from "@norn/authoring/v2"

export const desk = Norn.domain({ namespace: "desk", version: "1.0.0", scope: ["org"], access: "desk.floor" })

export const Job = Norn.object(desk, {
  name: "Job",
  implements: ["desk.Work"],
  properties: { code: T.text({ maxBytes: 32 }), stage: T.text({ maxBytes: 16 }) },
})

export const Letter = Norn.object(desk, {
  name: "Letter",
  implements: ["desk.Pass"],
  properties: {
    code: T.text({ maxBytes: 32 }),
    body: T.prose({ maxBytes: 64 }),
    note: T.prose({ maxBytes: 64 }),
    digest: T.text({ maxBytes: 128 }),
  },
})

export const request = Norn.action(desk, {
  id: "request",
  pins: { job: Job },
  commands: [{ connector: "desk.writer", operation: "create", doctype: "Draft", fields: { job: "ids.job" } }],
  decide: (_ctx) => ({ write: { job: { stage: "sent" } } }),
})

export const receive = Norn.action(desk, {
  id: "receive",
  produces: { letter: Letter },
  input: { code: T.text({ maxBytes: 32 }) },
  acceptReceipt: {
    referenceField: "receipt",
    manifestDigest: "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
    digestProperty: "digest",
    resultBindings: { body: "body" },
  },
  decide: (ctx) => ({ write: { letter: { code: ctx.input.code } } }),
})

export const floor = Norn.access(desk, {
  id: "floor",
  grants: { clerk: [request, receive, Norn.edits(Letter)] },
})
