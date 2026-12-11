import { E, Norn, T } from "@norn/authoring/v2"

export const mart = Norn.domain({ namespace: "mart", version: "1.0.0", scope: ["org", "business_unit"], access: "mart.desk" })

export const Purse = Norn.object(mart, {
  name: "Purse",
  implements: ["finance.CashContainer"],
  properties: { cash: T.decimal({ scale: 2, lo: "0", hi: "1000.00" }), label: T.text({ maxBytes: 16 }), tags: T.list(T.int({ lo: 0, hi: 9 }), { maxLen: 4 }) },
  links: { owner: T.link("mart.Owner", "many") },
})

export const foldScalar = Norn.action(mart, {
  id: "fold_scalar",
  pins: { purse: Purse },
  decide: (ctx) => ({ write: { purse: { cash: E.fold(ctx.purse.cash, E.dec("0.00"), (acc, item) => acc + item) } } }),
})

export const relinkMany = Norn.action(mart, {
  id: "relink_many",
  pins: { purse: Purse },
  decide: (ctx) => ({ write: { purse: { owner: "x" } } }),
})

export const Widened = Norn.object(mart, { name: "Widened", extends: Purse, properties: { label: T.text({ maxBytes: 64 }) } })

export const overlapText = Norn.noOverlap(mart, { id: "overlap_text", on: Purse, start: "label", end: "label" })

export const doubleMove = Norn.action(mart, {
  id: "double_move",
  pins: { a: Purse, b: Purse },
  decide: (ctx) => ({ transfers: [{ ledger: "mart.nope", from: "a", to: "b", amount: 1 }] }),
})

export const duplicateKey = Norn.object(mart, { name: "Keyed", implements: ["finance.CashContainer"], properties: { cash: T.int({ lo: 0, hi: 9 }) }, unique: [["tags"]] })

export const inputForgery = Norn.action(mart, {
  id: "input_forgery",
  pins: { purse: Purse },
  decide: (ctx) => ({ write: { purse: { label: ctx.input.__norn_actor_id } } }),
})

export const countPurse = Norn.action(mart, { id: "count_purse", pins: { purse: Purse }, decide: (ctx) => ({ write: { purse: { label: ctx.actor.id } } }) })

export const desk = Norn.access(mart, { id: "desk", roles: ["clerk"], abac: { makerChecker: [{ action: countPurse, requesterField: "cash" }] } })

export const invalidPolicy = Norn.law({ id: "mart.unsafe", params: {}, holds: E.bool(true), onUnknown: "allow" })
