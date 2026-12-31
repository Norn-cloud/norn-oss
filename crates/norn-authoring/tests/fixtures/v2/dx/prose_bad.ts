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

export const Coded = Norn.object(desk, {
  name: "Coded",
  implements: ["desk.Pass"],
  properties: { code: T.text({ maxBytes: 32 }) },
  unique: [["code"]],
})

export const Loosened = Norn.object(desk, {
  name: "Loosened",
  extends: Coded,
  properties: { code: T.prose({ maxBytes: 32 }) },
})

export const approved = Norn.access(desk, {
  id: "approved",
  roles: ["clerk"],
  separationOfDuties: [{ kind: "priorApproval", action: shut, approvalActions: [shut], immutableTerms: ["note"] }],
})

export const Permit = Norn.object(desk, {
  name: "Permit",
  implements: ["desk.Pass"],
  properties: {
    holder: T.text({ maxBytes: 64 }),
    issuer: T.text({ maxBytes: 64 }),
    area: T.text({ maxBytes: 32 }),
    state: T.enum(["active", "ended"]),
    remark: T.prose({ maxBytes: 64 }),
  },
})

export const counted = Norn.action(desk, {
  id: "counted",
  pins: { ticket: Ticket, permit: Permit },
  decisionBasis: {
    kind: "beginCount",
    subject: "ticket",
    actorField: "note",
    authority: "permit",
    principalField: "holder",
    issuerField: "issuer",
    activeField: "state",
    scopeField: "code",
    authorityScopeField: "area",
  },
  decide: (ctx) => ({ write: { ticket: { code: "counting" } } }),
})

export const held = Norn.action(desk, {
  id: "held",
  pins: { ticket: Ticket, permit: Permit },
  decisionBasis: {
    kind: "beginCount",
    subject: "ticket",
    actorField: "code",
    authority: "permit",
    principalField: "remark",
    issuerField: "issuer",
    activeField: "state",
    scopeField: "code",
    authorityScopeField: "area",
  },
  decide: (ctx) => ({ write: { ticket: { code: "counting" } } }),
})

export const issued = Norn.action(desk, {
  id: "issued",
  pins: { ticket: Ticket, permit: Permit },
  decisionBasis: {
    kind: "beginCount",
    subject: "ticket",
    actorField: "code",
    authority: "permit",
    principalField: "holder",
    issuerField: "remark",
    activeField: "state",
    scopeField: "code",
    authorityScopeField: "area",
  },
  decide: (ctx) => ({ write: { ticket: { code: "counting" } } }),
})

export const scoped = Norn.action(desk, {
  id: "scoped",
  pins: { ticket: Ticket, permit: Permit },
  decisionBasis: {
    kind: "beginCount",
    subject: "ticket",
    actorField: "code",
    authority: "permit",
    principalField: "holder",
    issuerField: "issuer",
    activeField: "state",
    scopeField: "note",
    authorityScopeField: "area",
  },
  decide: (ctx) => ({ write: { ticket: { code: "counting" } } }),
})

export const covered = Norn.action(desk, {
  id: "covered",
  pins: { ticket: Ticket, permit: Permit },
  decisionBasis: {
    kind: "beginCount",
    subject: "ticket",
    actorField: "code",
    authority: "permit",
    principalField: "holder",
    issuerField: "issuer",
    activeField: "state",
    scopeField: "code",
    authorityScopeField: "remark",
  },
  decide: (ctx) => ({ write: { ticket: { code: "counting" } } }),
})

export const Visit = Norn.object(desk, {
  name: "Visit",
  implements: ["desk.Pass"],
  consumption: "affine",
  properties: { counter: T.text({ maxBytes: 32 }), site: T.text({ maxBytes: 32 }), remark: T.prose({ maxBytes: 64 }) },
})

export const Reading = Norn.object(desk, {
  name: "Reading",
  implements: ["desk.Pass"],
  properties: { total: T.int({ lo: 0, hi: 100 }) },
})

export const sourced = Norn.action(desk, {
  id: "sourced",
  consumes: { visit: Visit },
  pins: { permit: Permit, ticket: Ticket },
  produces: { reading: Reading },
  decisionBasis: {
    kind: "recordCount",
    subject: "visit",
    actorField: "counter",
    authority: "permit",
    principalField: "holder",
    issuerField: "issuer",
    activeField: "state",
    scopeField: "site",
    authorityScopeField: "area",
    source: { binding: "ticket", key: { note: "site" }, measurementField: "total" },
  },
  decide: (ctx) => ({ write: { reading: { total: 1 } } }),
})

export const matched = Norn.action(desk, {
  id: "matched",
  consumes: { visit: Visit },
  pins: { permit: Permit, ticket: Ticket },
  produces: { reading: Reading },
  decisionBasis: {
    kind: "recordCount",
    subject: "visit",
    actorField: "counter",
    authority: "permit",
    principalField: "holder",
    issuerField: "issuer",
    activeField: "state",
    scopeField: "site",
    authorityScopeField: "area",
    source: { binding: "ticket", key: { code: "remark" }, measurementField: "total" },
  },
  decide: (ctx) => ({ write: { reading: { total: 1 } } }),
})
