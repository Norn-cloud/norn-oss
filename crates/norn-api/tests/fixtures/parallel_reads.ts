import { Agg, Norn, T } from "@norn/authoring/v2"
export const desk = Norn.domain({ namespace: "desk", version: "1.0.0", scope: ["org", "environment"], access: "desk.floor" })
export const Note = Norn.object(desk, { name: "Note", implements: ["inventory.Location"], properties: { body: T.text({ maxBytes: 64 }), count: T.int({ lo: 0, hi: 1000000 }) } })
export const write = Norn.action(desk, { id: "write", access: "desk.keeper", produces: { note: Note }, input: { body: T.text({ maxBytes: 64 }) }, decide: (ctx) => ({ write: { note: { body: ctx.input.body, count: 0 } } }) })
export const count = Norn.action(desk, { id: "count", access: "desk.keeper", pins: { note: Note }, input: { count: T.int({ lo: 0, hi: 1000000 }) }, decide: (ctx) => ({ write: { note: { count: ctx.input.count } } }) })
export const floor = Norn.access(desk, { id: "floor", roles: ["clerk", "reader"] })
export const keeper = Norn.access(desk, { id: "keeper", grants: { keeper: [write, count] } })
export const recent = Norn.view(desk, { id: "recent", from: Note, access: "desk.floor", select: { body: (row) => row.body, count: (row) => row.count }, orderBy: [{ column: "body" }], limit: { default: 10, max: 25 } })
export const tally = Norn.view(desk, { id: "tally", from: Note, access: "desk.floor", select: { total: Agg.sum("count"), notes: Agg.count() } })
