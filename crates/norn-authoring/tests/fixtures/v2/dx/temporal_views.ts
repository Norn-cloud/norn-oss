import { Agg, E, Norn, T } from "@norn/authoring/v2"

export const audit = Norn.domain({ namespace: "audit", version: "1.0.0", scope: ["org", "environment"], access: "audit.read", timezone: "UTC" })
export const Event = Norn.object(audit, {
  name: "Event", implements: ["norn.SourceDocument"],
  properties: {
    document_uri: T.text({ maxBytes: 160 }), document_digest: T.text({ maxBytes: 64 }),
    media_type: T.text({ maxBytes: 64 }), extractor: T.text({ maxBytes: 64 }),
    extractor_version: T.text({ maxBytes: 24 }), stream: T.text({ maxBytes: 32 }),
    event_at: T.option(T.instant()), captured_at: T.instant(), day: T.option(T.date()),
    confirmed: T.bool(),
  },
})
export const insert = Norn.action(audit, {
  id: "insert", produces: { event: Event },
  decide: ctx => ({
    write: { event: {
      document_uri: ctx.input.document_uri, document_digest: ctx.input.document_digest,
      media_type: "text/plain", extractor: "importer", extractor_version: "1",
      stream: ctx.input.stream, event_at: ctx.input.event_at, captured_at: ctx.input.captured_at,
      day: ctx.input.day, confirmed: ctx.input.confirmed,
    } },
  }),
})
export const read = Norn.access(audit, { id: "read", roles: ["collector"] })
export const history = Norn.view(audit, {
  id: "history", from: Event, groupBy: ["stream"], where: row => row.confirmed,
  select: { stream: row => row.stream, earliest: Agg.min("event_at"), latest: Agg.max("event_at"), latest_day: Agg.max("day"), captured: Agg.max("captured_at"), count: Agg.count() },
  orderBy: [{ column: "latest", direction: "desc" }, { column: "stream" }],
})
export const latest = Norn.view(audit, {
  id: "latest", from: Event, where: row => row.confirmed && E.isSome(row.event_at),
  select: { latest: Agg.max("event_at"), count: Agg.count() },
})
export const days = Norn.view(audit, {
  id: "days", from: Event, where: row => row.confirmed,
  groupBy: ["event_at"],
  select: { event_at: row => row.event_at, day: Agg.min("day"), count: Agg.count() },
  orderBy: [{ column: "event_at" }],
})
