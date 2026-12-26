import { Norn, T, marking } from "@norn/authoring/v2"
export const desk = Norn.domain({ namespace: "desk", version: "1.0.0", scope: ["org", "environment"], access: "desk.floor" })
export const Note = Norn.object(desk, { name: "Note", implements: ["inventory.Location"], unique: [["body"]], properties: { body: marking("desk.private", T.text({ maxBytes: 64 })), count: T.int({ lo: 0, hi: 1000000 }), cost: marking("desk.private", T.int({ lo: 0, hi: 1000000 })) } })
export const write = Norn.action(desk, { id: "write", access: "desk.keeper", produces: { note: Note }, input: { body: Note.properties.body, cost: Note.properties.cost }, decide: (ctx) => ({ write: { note: { body: ctx.input.body, count: 0, cost: ctx.input.cost } } }) })
export const count = Norn.action(desk, { id: "count", access: "desk.keeper", pins: { note: Note }, input: { count: T.int({ lo: 0, hi: 1000000 }) }, decide: (ctx) => ({ write: { note: { count: ctx.input.count } } }) })
export const settle = Norn.action(desk, { id: "settle", access: "desk.keeper", pins: { note: Note }, decide: (ctx) => ({ write: { note: { cost: ctx.note.cost } } }) })
export const floor = Norn.access(desk, { id: "floor", roles: ["clerk", "reader"], reveal: { reader: ["desk.private"] } })
export const keeper = Norn.access(desk, { id: "keeper", grants: { keeper: [write, count, settle] }, reveal: { keeper: ["desk.private"] } })
