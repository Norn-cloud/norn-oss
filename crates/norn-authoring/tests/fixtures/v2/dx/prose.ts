import { Norn, T } from "@norn/authoring/v2"

export const desk = Norn.domain({ namespace: "desk", version: "1.0.0", scope: ["org"], access: "desk.floor" })

export const Ticket = Norn.object(desk, {
  name: "Ticket",
  implements: ["desk.Pass"],
  titleProperty: "code",
  properties: {
    code: T.text({ maxBytes: 32 }),
    note: T.prose({ maxBytes: 32768 }),
    memo: T.option(T.prose({ maxBytes: 64 })),
    secret: T.protected("desk.private", T.prose({ maxBytes: 64 })),
  },
})

export const open = Norn.action(desk, {
  id: "open",
  produces: { ticket: Ticket },
  input: { code: T.text({ maxBytes: 32 }) },
  decide: (ctx) => ({ write: { ticket: { code: ctx.input.code } } }),
})

export const floor = Norn.access(desk, {
  id: "floor",
  roles: ["boss"],
  grants: { clerk: [open, Norn.edits(Ticket, "note")], lead: [Norn.edits(Ticket)] },
  reveal: { boss: ["desk.private"], lead: ["desk.private"] },
  declassify: { boss: ["desk.private"], lead: ["desk.private"] },
  abac: { rules: [{ roles: ["owner"], actions: [Norn.edits(Ticket, "memo")], resource: { code: "mine" } }] },
})
