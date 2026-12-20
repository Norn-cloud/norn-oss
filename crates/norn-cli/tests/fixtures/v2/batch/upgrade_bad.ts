import { Norn, T } from "@norn/authoring/v2"

export const batch = Norn.domain({
  namespace: "batch",
  version: "2.0.0",
  scope: ["org", "environment"],
  access: "batch.desk",
})

export const Note = Norn.object(batch, {
  name: "Note",
  implements: ["inventory.Item"],
  properties: {
    code: T.text({ maxBytes: 32 }),
  },
})

export const open = Norn.action(batch, {
  id: "open",
  produces: { note: Note },
  input: { code: Note.properties.code },
  decide: (ctx) => ({ write: { note: { code: ctx.input.code } } }),
})

export const desk = Norn.access(batch, {
  id: "desk",
  roles: ["clerk"],
})
