import { Norn, T } from "@norn/authoring/v2"

export const desk = Norn.domain({ namespace: "desk", version: "1.0.0", scope: ["org", "workspace"], access: "desk.floor" })

export const Ticket = Norn.object(desk, { name: "Ticket", implements: ["desk.Pass"], consumption: "affine", properties: { note: T.text({ maxBytes: 32 }) }, lifecycle: { states: ["active", "settled", "expired"], initial: "active" } })

export const Spent = Norn.refusal(desk, { code: "spent", status: "conflict" })

export const issue = Norn.action(desk, { id: "issue", produces: { ticket: Ticket }, decide: (ctx) => ({ write: { ticket: { note: "new", status: "active" } } }) })

export const settle = Norn.action(desk, { id: "settle", consumes: { ticket: Ticket }, refusal: [Spent], decide: (ctx) => ({ refuse: [Norn.refuseIf(ctx.ticket.status !== "active", Spent)], write: { ticket: { status: "settled" } } }) })

export const expire = Norn.action(desk, { id: "expire", consumes: { ticket: Ticket }, refusal: [Spent], decide: (ctx) => ({ refuse: [Norn.refuseIf(ctx.ticket.status !== "active", Spent)], write: { ticket: { status: "expired" } } }) })

export const floor = Norn.access(desk, { id: "floor", roles: ["clerk"], grants: { outsider: [] } })
