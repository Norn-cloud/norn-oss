import { Schema } from "effect"
import { Norn } from "@norn/authoring"

const BookingProps = Schema.Struct({
  booking_id: Schema.String,
  machine_id: Schema.String,
  starts_at: Norn.ref("core.time.instant"),
  ends_at: Norn.ref("core.time.instant"),
  timezone: Schema.NullOr(Norn.ref("core.time.iana_timezone")),
})

export const MaintenanceWindow = Norn.type({
  name: "plant.MaintenanceWindow",
  role: "happening",
  title: "Equipment maintenance window",
  version: "0.1.0",
  implements: ["core.TimeInterval"],
  properties: BookingProps,
  identity: [{ name: "primary", properties: ["booking_id"] }],
})

export const CheckEquipmentConflict = Norn.decision({
  id: "plant.check_equipment_conflict",
  title: "Check equipment booking conflict and downtime overlap",
  version: "0.1.0",
  contract: "sub_decision",
  scopeRequired: ["orgId", "environmentId"],
  input: Schema.Struct({
    maint_local_start: Schema.String,
    maint_local_end: Schema.String,
    tz: Schema.String,
    dst_policy: Schema.String,
    job_start: Schema.String,
    job_end: Schema.String,
  }),
  output: Schema.Struct({
    conflicts: Schema.Boolean,
    downtime_overlap_seconds: Schema.Finite,
  }),
}, (input) => ({
  conflicts: Norn.intervalsOverlap(
    Norn.resolveLocalTimestamp(input.maint_local_start, input.tz, input.dst_policy),
    Norn.resolveLocalTimestamp(input.maint_local_end, input.tz, input.dst_policy),
    input.job_start,
    input.job_end,
  ),
  downtime_overlap_seconds: Norn.intervalIntersectionSeconds(
    Norn.resolveLocalTimestamp(input.maint_local_start, input.tz, input.dst_policy),
    Norn.resolveLocalTimestamp(input.maint_local_end, input.tz, input.dst_policy),
    input.job_start,
    input.job_end,
  ),
}))
