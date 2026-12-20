import { Norn, T } from "@norn/authoring/v2"

export const batch = Norn.domain({
  namespace: "batch",
  version: "1.1.0",
  scope: ["org", "environment"],
  access: "batch.desk",
})

export const Note = Norn.object(batch, {
  name: "Note",
  implements: ["inventory.Item"],
  properties: {
    title: T.text({ maxBytes: 64 }),
  },
})

export const open = Norn.action(batch, {
  id: "open",
  produces: { note: Note },
  input: { title: Note.properties.title },
  decide: (ctx) => ({ write: { note: { title: ctx.input.title } } }),
})

export const retitle = Norn.action(batch, {
  id: "retitle",
  pins: { note: Note },
  input: { title: Note.properties.title },
  decide: (ctx) => ({ write: { note: { title: ctx.input.title } } }),
})

export const desk = Norn.access(batch, {
  id: "desk",
  roles: ["clerk"],
})
