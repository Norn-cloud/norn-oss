import { Agg, E, Norn, T } from "@norn/authoring/v2"

export const staffing = Norn.domain({
  namespace: "staffing",
  version: "1.0.0",
  scope: ["org", "environment"],
  access: "staffing.staffing_reader",
  timezone: "UTC",
})

export const staffingReader = Norn.access(staffing, { id: "staffing_reader", roles: ["staffing_viewer", "staffing_planner", "staffing_recorder"] })

const Day = T.int({ lo: 0, hi: 1000000 })
const People = T.int({ lo: 0, hi: 60 })
const Pay = T.decimal({ scale: 2, lo: "0.00", hi: "100000.00", currencySource: { property: "currency" }, additivity: { kind: "additive" } })

export const Visit = Norn.object(staffing, {
  name: "Visit",
  implements: ["core.Process"],
  properties: { reference: T.text({ maxBytes: 64 }), day: Day, day_over: T.bool() },
  unique: [["reference"]],
})

export const StaffDay = Norn.object(staffing, {
  name: "StaffDay",
  implements: ["core.Process"],
  properties: { date: T.date(), day: Day, planned: People, available: People },
  unique: [["day"], ["date"]],
  invariants: { within_available: row => row.planned <= row.available },
})

export const StaffRate = Norn.object(staffing, {
  name: "StaffRate",
  implements: ["core.Process"],
  properties: {
    site: T.text({ maxBytes: 64 }), visits_per_person: T.int({ lo: 1, hi: 1000 }), currency: T.currency(),
    shift_cost: Pay, change_cost: Pay,
  },
  unique: [["site"]],
})

export const OverAvailable = Norn.refusal(staffing, { code: "over_available", status: "precondition" })
export const DayOver = Norn.refusal(staffing, { code: "day_over", status: "precondition" })

export const recordVisit = Norn.action(staffing, {
  id: "record_visit",
  access: "staffing.staffing_operations",
  produces: { visit: Visit },
  input: { reference: Visit.properties.reference, day: Visit.properties.day, day_over: Visit.properties.day_over },
  decide: ctx => ({ write: { visit: { reference: ctx.input.reference, day: ctx.input.day, day_over: ctx.input.day_over } } }),
})

export const openDay = Norn.action(staffing, {
  id: "open_day",
  access: "staffing.staffing_operations",
  produces: { day: StaffDay },
  input: { date: StaffDay.properties.date, day: StaffDay.properties.day, planned: StaffDay.properties.planned, available: StaffDay.properties.available },
  refusal: [OverAvailable],
  decide: ctx => ({
    refuse: [Norn.refuseIf(ctx.input.planned > ctx.input.available, OverAvailable)],
    write: { day: { date: ctx.input.date, day: ctx.input.day, planned: ctx.input.planned, available: ctx.input.available } },
  }),
})

export const setAvailable = Norn.action(staffing, {
  id: "set_available",
  access: "staffing.staffing_operations",
  pins: { day: StaffDay },
  input: { available: StaffDay.properties.available },
  refusal: [OverAvailable],
  decide: ctx => ({
    refuse: [Norn.refuseIf(ctx.day.planned > ctx.input.available, OverAvailable)],
    write: { day: { available: ctx.input.available } },
  }),
})

export const setStaff = Norn.action(staffing, {
  id: "set_staff",
  access: "staffing.staffing_operations",
  pins: { day: StaffDay },
  input: { planned: StaffDay.properties.planned },
  refusal: [OverAvailable, DayOver],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(ctx.input.planned > ctx.day.available, OverAvailable),
      Norn.refuseIf(E.lt(ctx.day.date, ctx.today), DayOver),
    ],
    write: { day: { planned: ctx.input.planned } },
  }),
})

export const setRate = Norn.action(staffing, {
  id: "set_rate",
  access: "staffing.staffing_operations",
  produces: { rate: StaffRate },
  input: {
    site: StaffRate.properties.site, visits_per_person: StaffRate.properties.visits_per_person, currency: StaffRate.properties.currency,
    shift_cost: StaffRate.properties.shift_cost, change_cost: StaffRate.properties.change_cost,
  },
  decide: ctx => ({ write: { rate: {
    site: ctx.input.site, visits_per_person: ctx.input.visits_per_person, currency: ctx.input.currency,
    shift_cost: ctx.input.shift_cost, change_cost: ctx.input.change_cost,
  } } }),
})

export const staffingOperations = Norn.access(staffing, {
  id: "staffing_operations",
  grants: { staffing_planner: [setStaff, setAvailable, openDay, setRate], staffing_recorder: [recordVisit] },
})

export const visitsByDay = Norn.view(staffing, {
  id: "visits_by_day",
  from: Visit,
  where: visit => visit.day_over,
  groupBy: ["day"],
  select: { day: visit => visit.day, visits: Agg.count() },
  orderBy: [{ column: "day", direction: "desc" }],
  limit: { default: 100, max: 100 },
})
