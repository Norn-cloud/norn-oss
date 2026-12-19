import { E, Norn, T } from "@norn/authoring/v2"

export const scheduling = Norn.domain({
  namespace: "scheduling",
  version: "1.0.0",
  timezone: "UTC",
  scope: ["org", "environment"],
  access: "scheduling.access",
})

const policy = T.enum(["earlier", "later", "reject"])
const version = T.enum(["2025b"])
const zone = T.named("core.time.iana_timezone", T.text({ maxBytes: 64 }))
const instant = T.named("core.time.instant", T.instant())
const code = T.text({ maxBytes: 32 })
const wall = T.text({ maxBytes: 29 })
const label = T.text({ maxBytes: 128 })
const clock = T.text({ maxBytes: 8 })

export const Calendar = Norn.object(scheduling, {
  name: "Calendar",
  implements: ["canon.Catalog"],
  properties: { id: code, code, label, iana_timezone: zone, dst_policy: policy, tzdb_version: version },
  unique: [["id"], ["code"]],
})

export const WorkingWindow = Norn.object(scheduling, {
  name: "WorkingWindow",
  implements: ["canon.Catalog"],
  properties: {
    id: code,
    code,
    label,
    iso_weekday: T.int({ lo: 1, hi: 7 }),
    start_local: clock,
    end_local: clock,
    end_day_offset: T.int({ lo: 0, hi: 1 }),
  },
  links: { calendar: T.link(Calendar, "one") },
  unique: [["id"], ["code"]],
})

export const MaterializedWindow = Norn.object(scheduling, {
  name: "MaterializedWindow",
  implements: ["core.TimeInterval"],
  properties: {
    calendar_date: T.date(),
    start_local_at: wall,
    end_local_at: wall,
    starts_at: instant,
    ends_at: instant,
    timezone: zone,
    dst_policy: policy,
    tzdb_version: version,
    duration_seconds: T.decimal({ scale: 9, lo: "0.000000001", hi: "315537897600.000000000" }),
  },
  links: { calendar: T.link(Calendar, "one"), schedule: T.link(WorkingWindow, "one") },
})

export const pinned = Norn.law(scheduling, {
  id: "tzdb_version_pinned",
  on: Calendar,
  invariant: c => c.tzdb_version === "2025b",
})

export const localBounds = Norn.law(scheduling, {
  id: "valid_local_window",
  on: WorkingWindow,
  invariant: w =>
    (E.len(w.start_local) === 5 || E.len(w.start_local) === 8) &&
    (E.len(w.end_local) === 5 || E.len(w.end_local) === 8) &&
    (w.end_day_offset === 0 || w.end_day_offset === 1) &&
    E.resolveLocalTimestamp(
      E.text("2026-01-01T") + (E.len(w.start_local) === 5 ? w.start_local + E.text(":00") : w.start_local),
      "UTC",
      "reject",
    ) < E.addSeconds(
      E.resolveLocalTimestamp(
        E.text("2026-01-01T") + (E.len(w.end_local) === 5 ? w.end_local + E.text(":00") : w.end_local),
        "UTC",
        "reject",
      ),
      w.end_day_offset * 86400,
    ),
})

export const resolved = Norn.law(scheduling, {
  id: "resolved_matches_bounds",
  on: MaterializedWindow,
  invariant: w =>
    w.tzdb_version === "2025b" &&
    w.starts_at === E.resolveLocalTimestamp(w.start_local_at, w.timezone, w.dst_policy) &&
    w.ends_at === E.resolveLocalTimestamp(w.end_local_at, w.timezone, w.dst_policy) &&
    w.starts_at < w.ends_at &&
    w.duration_seconds === E.secondsBetween(w.starts_at, w.ends_at),
})

export const register = Norn.action(scheduling, {
  id: "register_calendar",
  produces: { calendar: Calendar },
  input: { code, label, timezone: Calendar.properties.iana_timezone, dst_policy: policy },
  decide: ctx => ({
    write: {
      calendar: {
        id: ctx.input.code,
        code: ctx.input.code,
        label: ctx.input.label,
        iana_timezone: ctx.input.timezone,
        dst_policy: ctx.input.dst_policy,
        tzdb_version: "2025b",
      },
    },
  }),
})

export const schedule = Norn.action(scheduling, {
  id: "schedule",
  pins: { calendar: Calendar },
  produces: { schedule: WorkingWindow },
  input: {
    code,
    label,
    iso_weekday: WorkingWindow.properties.iso_weekday,
    start_local: clock,
    end_local: clock,
    end_day_offset: WorkingWindow.properties.end_day_offset,
  },
  decide: ctx => ({
    write: {
      schedule: {
        calendar: ctx.calendar,
        id: ctx.input.code,
        code: ctx.input.code,
        label: ctx.input.label,
        iso_weekday: ctx.input.iso_weekday,
        start_local: ctx.input.start_local,
        end_local: ctx.input.end_local,
        end_day_offset: ctx.input.end_day_offset,
      },
    },
  }),
})

export const wrongDate = Norn.refusal(scheduling, { code: "wrong_date", status: "precondition" })
export const mismatch = Norn.refusal(scheduling, { code: "wrong_window", status: "precondition" })
export const improper = Norn.refusal(scheduling, { code: "improper_interval", status: "precondition" })

export const materialize = Norn.action(scheduling, {
  id: "materialize",
  pins: { calendar: Calendar, schedule: WorkingWindow },
  produces: { window: MaterializedWindow },
  input: { calendar_date: T.date(), start_local_at: wall, end_local_at: wall },
  refusal: [wrongDate, mismatch, improper],
  decide: ctx => {
    const days = E.daysBetween(E.date("2024-01-01"), ctx.input.calendar_date)
    const weeks = E.div(days, 7, { scale: 0, rounding: "floor" })
    const startWall = E.len(ctx.schedule.start_local) === 5 ? ctx.schedule.start_local + E.text(":00") : ctx.schedule.start_local
    const endWall = E.len(ctx.schedule.end_local) === 5 ? ctx.schedule.end_local + E.text(":00") : ctx.schedule.end_local
    const referenceStart = E.resolveLocalTimestamp(E.text("2024-01-01T") + startWall, "UTC", "reject")
    const referenceEnd = E.resolveLocalTimestamp(E.text("2024-01-01T") + endWall, "UTC", "reject")
    const localStart = E.resolveLocalTimestamp(ctx.input.start_local_at, "UTC", "reject")
    const localEnd = E.resolveLocalTimestamp(ctx.input.end_local_at, "UTC", "reject")
    const starts = E.resolveLocalTimestamp(ctx.input.start_local_at, ctx.calendar.iana_timezone, ctx.calendar.dst_policy)
    const ends = E.resolveLocalTimestamp(ctx.input.end_local_at, ctx.calendar.iana_timezone, ctx.calendar.dst_policy)
    return {
      refuse: [
        Norn.refuseIf(ctx.schedule.calendar.id !== ctx.calendar.id, mismatch),
        Norn.refuseIf(days - weeks * 7 !== ctx.schedule.iso_weekday - 1, wrongDate),
        Norn.refuseIf(
          E.len(ctx.input.start_local_at) !== 19 ||
            E.len(ctx.input.end_local_at) !== 19 ||
            E.secondsBetween(referenceStart, localStart) !== days * 86400 ||
            E.secondsBetween(referenceEnd, localEnd) !== (days + ctx.schedule.end_day_offset) * 86400,
          mismatch,
        ),
        Norn.refuseIf(starts >= ends, improper),
      ],
      write: {
        window: {
          calendar: ctx.calendar,
          schedule: ctx.schedule,
          calendar_date: ctx.input.calendar_date,
          start_local_at: ctx.input.start_local_at,
          end_local_at: ctx.input.end_local_at,
          timezone: ctx.calendar.iana_timezone,
          dst_policy: ctx.calendar.dst_policy,
          tzdb_version: ctx.calendar.tzdb_version,
          starts_at: starts,
          ends_at: ends,
          duration_seconds: E.secondsBetween(starts, ends),
        },
      },
    }
  },
})

export const access = Norn.access(scheduling, {
  id: "access",
  roles: ["scheduler"],
  grants: { scheduler: [register, schedule, materialize] },
})
