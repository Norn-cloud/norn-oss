import { Schema } from "effect"
import { Norn } from "@norn/authoring"

const ShiftProps = Schema.Struct({
  shift_id: Schema.String,
  worker_id: Schema.String,
  starts_at: Norn.ref("core.time.instant"),
  ends_at: Norn.ref("core.time.instant"),
  timezone: Schema.NullOr(Norn.ref("core.time.iana_timezone")),
})

export const ShiftAssignment = Norn.type({
  name: "workforce.ShiftAssignment",
  role: "happening",
  title: "Shift assignment",
  version: "0.1.0",
  implements: ["core.TimeInterval"],
  properties: ShiftProps,
  identity: [{ name: "primary", properties: ["shift_id"] }],
})

export const CheckShiftRest = Norn.decision({
  id: "workforce.check_shift_rest",
  title: "Check shift overlap and rest gap",
  version: "0.1.0",
  contract: "sub_decision",
  scopeRequired: ["orgId", "environmentId"],
  input: Schema.Struct({
    first_start: Schema.String,
    first_end: Schema.String,
    second_start: Schema.String,
    second_end: Schema.String,
    min_rest_seconds: Schema.Finite,
  }),
  output: Schema.Struct({
    overlaps: Schema.Boolean,
    rest_gap_seconds: Schema.Finite,
    compliant: Schema.Boolean,
  }),
}, (input) => ({
  overlaps: Norn.intervalsOverlap(input.first_start, input.first_end, input.second_start, input.second_end),
  rest_gap_seconds: Norn.intervalGapSeconds(input.first_start, input.first_end, input.second_start, input.second_end),
  compliant:
    !Norn.intervalsOverlap(input.first_start, input.first_end, input.second_start, input.second_end) &&
    Norn.intervalGapSeconds(input.first_start, input.first_end, input.second_start, input.second_end) >= input.min_rest_seconds,
}))
