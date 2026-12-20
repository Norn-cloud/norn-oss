import { Agg, E, Norn, T } from "@norn/authoring/v2"

export const archive = Norn.domain({
  namespace: "archive", version: "1.0.0", scope: ["org", "environment"], access: "archive.desk", timezone: "UTC",
})
export const Record = Norn.object(archive, {
  name: "Record",
  implements: ["core.Process"],
  markings: ["archive.private"],
  properties: {
    region: T.text({ maxBytes: 32 }),
    reference: T.text({ maxBytes: 64 }),
    channel: T.option(T.text({ maxBytes: 24 })),
    hidden: T.text({ maxBytes: 32 }),
    position: T.int({ lo: 0, hi: 100000 }),
  },
  unique: [["region", "reference"], ["hidden"]],
})
export const insert = Norn.action(archive, {
  id: "insert",
  produces: { entry: Record },
  input: {
    region: Record.properties.region,
    reference: Record.properties.reference,
    channel: Record.properties.channel,
    hidden: Record.properties.hidden,
    position: Record.properties.position,
  },
  decide: (ctx) => ({
    write: {
      entry: {
        region: ctx.input.region, reference: ctx.input.reference,
        channel: ctx.input.channel, hidden: ctx.input.hidden, position: ctx.input.position,
      },
    },
  }),
})
export const inspect = Norn.action(archive, {
  id: "inspect",
  pins: { entry: Record },
  decide: (ctx) => ({ write: { entry: { position: ctx.entry.position } } }),
})
export const located = Norn.view(archive, {
  id: "located", from: Record,
  where: (r) => E.isSome(r.channel),
  select: {
    region: (r) => r.region, reference: (r) => r.reference, channel: (r) => r.channel,
    position: (r) => r.position,
  },
  orderBy: [{ column: "position" }, { column: "region" }, { column: "reference" }],
  limit: { default: 1, max: 500 },
})
export const groups = Norn.view(archive, {
  id: "groups", from: Record, groupBy: ["region", "reference"],
  select: { region: (r) => r.region, reference: (r) => r.reference, count: Agg.count() },
  orderBy: [{ column: "region" }, { column: "reference" }],
  limit: { default: 1, max: 500 },
})
export const regional = Norn.view(archive, {
  id: "regional", from: Record,
  where: (r) => E.isSome(r.channel),
  groupBy: ["region"],
  select: {
    region: (r) => r.region, count: Agg.count(), total: Agg.sum("position"),
    first: Agg.min("position"), last: Agg.max("position"),
  },
  orderBy: [{ column: "region" }],
  limit: { default: 1, max: 10 },
})
export const reviewed = Norn.view(archive, {
  id: "reviewed", from: Record, access: "archive.audit",
  select: { region: r => r.region, reference: r => r.reference, position: r => r.position },
  orderBy: [{ column: "region" }, { column: "reference" }],
  limit: { default: 10, max: 10 },
})
export const audited = Norn.view(archive, {
  id: "audited", from: Record, access: "archive.audit", groupBy: ["position"],
  select: { period: r => r.position, count: Agg.count() },
  orderBy: [{ column: "period" }],
  limit: { default: 10, max: 10 },
})
export const audit = Norn.access(archive, {
  id: "audit", roles: ["auditor", "observer"],
  reveal: { auditor: ["archive.private"] },
})
export const desk = Norn.access(archive, {
  id: "desk", roles: ["clerk", "assistant"],
  reveal: { clerk: ["archive.private"], observer: ["archive.private"] },
})
