import { Norn, T } from "@norn/authoring/v2"

export const desk = Norn.domain({ namespace: "desk", version: "1.0.0", scope: ["org"], access: "desk.floor" })

export const Ticket = Norn.object(desk, {
  name: "Ticket",
  implements: ["desk.Pass"],
  properties: { code: T.text({ maxBytes: 32 }), note: T.prose({ maxBytes: 64 }), starts: T.date(), ends: T.date() },
})

export const shut = Norn.action(desk, {
  id: "shut",
  pins: { ticket: Ticket },
  decide: (ctx) => ({ write: { ticket: { code: "shut" } } }),
})

export const floor = Norn.access(desk, { id: "floor", roles: ["clerk"] })

export const Keyed = Norn.object(desk, {
  name: "Keyed",
  implements: ["desk.Pass"],
  properties: { note: T.prose({ maxBytes: 64 }) },
  unique: [["note"]],
})

export const Titled = Norn.object(desk, {
  name: "Titled",
  implements: ["desk.Pass"],
  properties: { note: T.prose({ maxBytes: 64 }) },
  titleProperty: "note",
})

export const Huge = Norn.object(desk, {
  name: "Huge",
  implements: ["desk.Pass"],
  properties: { note: T.prose({ maxBytes: 32769 }) },
})

export const Empty = Norn.object(desk, {
  name: "Empty",
  implements: ["desk.Pass"],
  properties: { note: T.prose({ maxBytes: 0 }) },
})

export const Nested = Norn.object(desk, {
  name: "Nested",
  implements: ["desk.Pass"],
  properties: { notes: T.list(T.prose({ maxBytes: 64 }), { maxLen: 4 }) },
})

export const Twice = Norn.object(desk, {
  name: "Twice",
  implements: ["desk.Pass"],
  properties: { note: T.protected("desk.private", T.prose({ maxBytes: 64 })) },
  markings: ["desk.sealed"],
})

export const bounded = Norn.noOverlap(desk, { id: "bounded", on: Ticket, start: "note", end: "ends" })

export const parted = Norn.noOverlap(desk, { id: "parted", on: Ticket, partitionBy: ["note"], start: "starts", end: "ends" })

export const typed = Norn.action(desk, {
  id: "typed",
  pins: { ticket: Ticket },
  input: { note: T.prose({ maxBytes: 64 }) },
  decide: (ctx) => ({ write: { ticket: { note: ctx.input.note } } }),
})

export const conditioned = Norn.access(desk, {
  id: "conditioned",
  abac: { rules: [{ roles: ["clerk"], actions: [shut], resource: { note: "mine" } }] },
})

export const requested = Norn.access(desk, {
  id: "requested",
  roles: ["clerk"],
  abac: { makerChecker: [{ action: shut, requesterField: "note" }] },
})

export const plain = Norn.access(desk, {
  id: "plain",
  grants: { clerk: [Norn.edits(Ticket, "code")] },
})
