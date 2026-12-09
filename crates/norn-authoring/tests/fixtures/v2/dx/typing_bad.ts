import { Norn, T } from "@norn/authoring/v2"

export const desk = Norn.domain({ namespace: "desk", version: "1.0.0", scope: ["org"], access: "desk.staff" })

export const staff = Norn.access(desk, { id: "staff", roles: ["clerk"] })

export const Held = Norn.refusal(desk, { code: "held" })

export const Ticket = Norn.object(desk, { name: "Ticket", implements: ["desk.Work"], properties: { note: T.text({ maxBytes: 32 }), level: T.int({ lo: 0, hi: 9 }), urgent: T.bool(), grade: T.enum(["a", "b"]) } })

export const textVsInt = Norn.action(desk, { id: "a1", pins: { ticket: Ticket }, refusal: [Held], decide: ({ ticket }) => ({ refuse: [Norn.refuseIf(ticket.note === 3, Held)] }) })

export const andInt = Norn.action(desk, { id: "a2", pins: { ticket: Ticket }, refusal: [Held], decide: ({ ticket }) => ({ refuse: [Norn.refuseIf(ticket.level && ticket.urgent, Held)] }) })

export const notInt = Norn.action(desk, { id: "a3", pins: { ticket: Ticket }, refusal: [Held], decide: ({ ticket }) => ({ refuse: [Norn.refuseIf(!ticket.level, Held)] }) })

export const boolOnInt = Norn.action(desk, { id: "a4", pins: { ticket: Ticket }, decide: ({ ticket }) => ({ write: { ticket: { level: Norn.match([ticket.level], [{ when: [true], value: 1 }]) } } }) })

export const outsideEnum = Norn.action(desk, { id: "a5", pins: { ticket: Ticket }, decide: ({ ticket }) => ({ write: { ticket: { level: Norn.match([ticket.grade], [{ when: ["z"], value: 1 }]) } } }) })

export const disjointEnum = Norn.action(desk, { id: "a6", pins: { ticket: Ticket }, refusal: [Held], decide: ({ ticket }) => ({ refuse: [Norn.refuseIf(ticket.grade === "z", Held)] }) })

export const defaulted = Norn.action(desk, { id: "a7", pins: { ticket: Ticket }, decide: ({ ticket = 1 }) => ({ write: { ticket: { level: 1 } } }) })

export const nullIntoInt = Norn.action(desk, { id: "a8", pins: { ticket: Ticket }, decide: ({ ticket }) => ({ write: { ticket: { level: null } } }) })
