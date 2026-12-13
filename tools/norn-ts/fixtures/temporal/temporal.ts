import { Schema } from "effect"
import { Norn } from "@norn/authoring"

const Window = Schema.Struct({
  a_start: Norn.timestamp("utc"),
  a_end: Norn.timestamp("utc"),
  b_start: Norn.timestamp("utc"),
  b_end: Norn.timestamp("utc"),
  local_wall: Schema.String,
  tz: Schema.String,
  dst_policy: Schema.Literals(["reject", "earlier", "later"]),
  day_a: Norn.date(),
  day_b: Norn.date(),
})

export const TemporalOps = Norn.decision({
  id: "demo.temporal_ops",
  title: "Temporal ops decision",
  version: "0.1.0",
  contract: "decide",
  scopeRequired: ["orgId", "environmentId"],
  input: Window,
  output: Schema.Struct({
    before: Schema.Boolean,
    at_or_before: Schema.Boolean,
    not_before: Schema.Boolean,
    span_seconds: Schema.Finite,
    shifted_ts: Norn.timestamp("utc"),
    span_days: Schema.Int,
    shifted_day: Norn.date(),
    overlaps: Schema.Boolean,
    gap: Schema.Finite,
    intersection: Schema.Finite,
    resolved: Norn.timestamp("utc"),
    resolved_before_end: Schema.Boolean,
  }),
}, (input) => ({
  before: Norn.timestampBefore(input.a_start, input.a_end),
  at_or_before: Norn.timestampAtOrBefore(input.a_start, input.a_end),
  not_before: !Norn.timestampBefore(input.a_start, input.a_end) && Norn.timestampAtOrBefore(input.b_start, input.b_end),
  span_seconds: Norn.secondsBetween(input.a_start, input.a_end),
  shifted_ts: Norn.addSeconds(input.a_start, 3600),
  span_days: Norn.daysBetween(input.day_a, input.day_b),
  shifted_day: Norn.addDays(input.day_a, 7),
  overlaps: Norn.intervalsOverlap(input.a_start, input.a_end, input.b_start, input.b_end),
  gap: Norn.intervalGapSeconds(input.a_start, input.a_end, input.b_start, input.b_end),
  intersection: Norn.intervalIntersectionSeconds(input.a_start, input.a_end, input.b_start, input.b_end),
  resolved: Norn.resolveLocalTimestamp(input.local_wall, input.tz, input.dst_policy),
  resolved_before_end: Norn.timestampBefore(
    Norn.resolveLocalTimestamp(input.local_wall, input.tz, input.dst_policy),
    Norn.addSeconds(input.a_end, 60),
  ),
}))

const State = Schema.Struct({ at: Norn.timestamp("utc"), day: Norn.date() })
const Entry = Schema.Struct({ id: Schema.String, at: Norn.timestamp("utc"), day: Norn.date() })
export const Advance = Norn.decision({
  id: "demo.advance", title: "Advance calendar", version: "0.1.0", contract: "sub_decision",
  scopeRequired: ["orgId", "environmentId"],
  input: Schema.Struct({ accumulator: State, item: Entry, index: Schema.Int }),
  output: State,
}, input => ({
  at: Norn.addSeconds(input.item.at, 1),
  day: Norn.addDays(input.item.day, 1),
}))

export const Schedule = Norn.decision({
  id: "demo.schedule", title: "Elapsed time after advances", version: "0.1.0", contract: "decide",
  scopeRequired: ["orgId", "environmentId"],
  input: Schema.Struct({ initial: State, entries: Schema.Array(Entry) }),
  output: Schema.Struct({ elapsed: Schema.Finite, days: Schema.Int }),
}, input => {
  const end = Norn.orderedFold(Advance, { items: input.entries, initial: input.initial }, {
    identity: "id", order: [{ property: "id", kind: "string" }], maxItems: 16,
    maxAccumulatorBytes: 1024, arithmetic: { scale: 9, rounding: "refuse" },
  })
  return { elapsed: Norn.secondsBetween(input.initial.at, end.at), days: Norn.daysBetween(input.initial.day, end.day) }
})
