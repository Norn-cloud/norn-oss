import { Schema } from "effect"
import { Norn } from "@norn/authoring"

const Window = Schema.Struct({
  a_start: Norn.timestamp("utc"),
  a_end: Norn.timestamp("utc"),
  b_start: Norn.timestamp("utc"),
  b_end: Norn.timestamp("utc"),
  local_wall: Schema.String,
  tz: Schema.String,
  dst_policy: Schema.String,
  day_a: Norn.date(),
  day_b: Norn.date(),
})

export const TemporalOps = Norn.decision({
  id: "demo.temporal_ops",
  title: "Temporal ops decision",
  version: "0.1.0",
  contract: "decide",
  scopeRequired: ["orgId", "environmentId"],
  input: Schema.Struct({
    a_start: Schema.String,
    a_end: Schema.String,
    b_start: Schema.String,
    b_end: Schema.String,
    local_wall: Schema.String,
    tz: Schema.String,
    dst_policy: Schema.String,
    day_a: Schema.String,
    day_b: Schema.String,
  }),
  output: Schema.Struct({
    before: Schema.Boolean,
    at_or_before: Schema.Boolean,
    not_before: Schema.Boolean,
    span_seconds: Schema.Finite,
    shifted_ts: Schema.String,
    span_days: Schema.Int,
    shifted_day: Schema.String,
    overlaps: Schema.Boolean,
    gap: Schema.Finite,
    intersection: Schema.Finite,
    resolved: Schema.String,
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
