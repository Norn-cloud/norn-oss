import { Norn, T } from "@norn/authoring/v2"

export const desk = Norn.domain({ namespace: "desk", version: "1.0.0", scope: ["org", "environment"], access: "desk.floor" })

export const Ticket = Norn.object(desk, {
  name: "Ticket",
  implements: ["core.Process"],
  titleProperty: "code",
  properties: {
    code: T.text({ maxBytes: 32 }),
    note: T.prose({ maxBytes: 64 }),
    memo: T.option(T.prose({ maxBytes: 64 })),
  },
})

export const Case = Norn.object(desk, {
  name: "Case",
  implements: ["core.Process"],
  titleProperty: "code",
  properties: {
    code: T.text({ maxBytes: 32 }),
    note: T.prose({ maxBytes: 64 }),
    secret: T.protected("desk.private", T.prose({ maxBytes: 64 })),
  },
})

export const open = Norn.action(desk, {
  id: "open",
  produces: { ticket: Ticket },
  input: { code: T.text({ maxBytes: 32 }) },
  decide: ctx => ({ write: { ticket: { code: ctx.input.code } } }),
})

export const file = Norn.action(desk, {
  id: "file",
  produces: { record: Case },
  input: { code: T.text({ maxBytes: 32 }) },
  decide: ctx => ({ write: { record: { code: ctx.input.code } } }),
})

export const floor = Norn.access(desk, {
  id: "floor",
  grants: {
    clerk: [open, file, Norn.edits(Ticket), Norn.edits(Case, "note")],
    lead: [open, file, Norn.edits(Ticket), Norn.edits(Case)],
    reader: [open],
  },
  reveal: { lead: ["desk.private"] },
  declassify: { lead: ["desk.private"] },
})
