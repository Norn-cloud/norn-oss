import { Agg, type CalendarDate, E, Norn, type Operand, T } from "@norn/authoring/v2"

export const staffing = Norn.domain({
  namespace: "staffing",
  version: "1.0.0",
  scope: ["org", "environment"],
  access: "staffing.staffing_reader",
  timezone: "UTC",
})

export const staffingReader = Norn.access(staffing, { id: "staffing_reader", roles: ["staffing_viewer", "staffing_planner", "staffing_recorder"] })

const Day = T.int({ lo: 10957, hi: 47481 })
const Whole = T.int({ lo: 0, hi: 1461 })
const Numbers = T.list(Whole, { maxLen: 48 })
const Dates = T.list(T.date(), { maxLen: 31 })
const monthStarts = E.list(Numbers, [0, 31, 60, 91, 121, 152, 182, 213, 244, 274, 305, 335, 366, 397, 425, 456, 486, 517, 547, 578, 609, 639, 670, 700, 731, 762, 790, 821, 851, 882, 912, 943, 974, 1004, 1035, 1065, 1096, 1127, 1155, 1186, 1216, 1247, 1277, 1308, 1339, 1369, 1400, 1430])
const january = E.list(Dates, [E.date("1972-01-01"), E.date("1972-01-02"), E.date("1972-01-03"), E.date("1972-01-04"), E.date("1972-01-05"), E.date("1972-01-06"), E.date("1972-01-07"), E.date("1972-01-08"), E.date("1972-01-09"), E.date("1972-01-10"), E.date("1972-01-11"), E.date("1972-01-12"), E.date("1972-01-13"), E.date("1972-01-14"), E.date("1972-01-15"), E.date("1972-01-16"), E.date("1972-01-17"), E.date("1972-01-18"), E.date("1972-01-19"), E.date("1972-01-20"), E.date("1972-01-21"), E.date("1972-01-22"), E.date("1972-01-23"), E.date("1972-01-24"), E.date("1972-01-25"), E.date("1972-01-26"), E.date("1972-01-27"), E.date("1972-01-28"), E.date("1972-01-29"), E.date("1972-01-30"), E.date("1972-01-31")])
const cycles = E.list(Numbers, [16, 8, 4, 2, 1])
const People = T.int({ lo: 0, hi: 60 })
const Pay = T.decimal({ scale: 2, lo: "0.00", hi: "100000.00", currencySource: { property: "currency" }, additivity: { kind: "additive" } })
const ShiftPay = T.decimal({ scale: 2, lo: "0.01", hi: "100000.00", currencySource: { property: "currency" }, additivity: { kind: "additive" } })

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
  invariants: {
    within_available: row => row.planned <= row.available,
    day_matches_date: row => {
      const epoch = E.date("1972-01-01")
      const date = E.fold(E.list(Numbers, [E.fold(cycles, E.int(0), (found, step) => E.if((found + step) * 1461 <= row.day - 730, found + step, found))]), epoch, (_cycleDate, cycle) =>
        E.fold(E.list(Numbers, [row.day - 730 - cycle * 1461]), epoch, (_leftDate, left) =>
          E.fold(E.list(Numbers, [E.fold(monthStarts, E.int(0), (passed, from) => E.if(from <= left, passed + 1, passed)) - 1]), epoch, (_monthDate, month) =>
            E.dateAddMonths(E.orElse(E.at(january, left - E.orElse(E.at(monthStarts, month), 0)), epoch), cycle * 48 + month, "clamp"))))
      return E.eq(date, row.date)
    },
  },
})

export const StaffRate = Norn.object(staffing, {
  name: "StaffRate",
  implements: ["core.Process"],
  properties: {
    site: T.text({ maxBytes: 64 }), visits_per_person: T.int({ lo: 1, hi: 1000 }), currency: T.currency(),
    shift_cost: ShiftPay, change_cost: Pay,
  },
  unique: [["site"]],
})

export const OverAvailable = Norn.refusal(staffing, { code: "over_available", status: "precondition" })
export const DayOver = Norn.refusal(staffing, { code: "day_over", status: "precondition" })
export const DayNotOver = Norn.refusal(staffing, { code: "day_not_over", status: "precondition" })
export const FutureVisit = Norn.refusal(staffing, { code: "future_visit", status: "precondition" })
export const NoReference = Norn.refusal(staffing, { code: "reference_missing", status: "invalid" })
export const NoSite = Norn.refusal(staffing, { code: "site_missing", status: "invalid" })

export const recordVisit = Norn.action(staffing, {
  id: "record_visit",
  access: "staffing.staffing_operations",
  produces: { visit: Visit },
  input: { reference: Visit.properties.reference, day: Visit.properties.day, day_over: Visit.properties.day_over },
  refusal: [NoReference, FutureVisit, DayNotOver, DayOver],
  decide: ctx => {
    const epoch = E.date("1972-01-01")
    const date = E.fold(E.list(Numbers, [E.fold(cycles, E.int(0), (found, step) => E.if((found + step) * 1461 <= ctx.input.day - 730, found + step, found))]), epoch, (_cycleDate, cycle) =>
      E.fold(E.list(Numbers, [ctx.input.day - 730 - cycle * 1461]), epoch, (_leftDate, left) =>
        E.fold(E.list(Numbers, [E.fold(monthStarts, E.int(0), (passed, from) => E.if(from <= left, passed + 1, passed)) - 1]), epoch, (_monthDate, month) =>
          E.dateAddMonths(E.orElse(E.at(january, left - E.orElse(E.at(monthStarts, month), 0)), epoch), cycle * 48 + month, "clamp"))))
    return {
      refuse: [
        Norn.refuseIf(E.len(E.trim(ctx.input.reference)) === 0, NoReference),
        Norn.refuseIf(E.gt(date, ctx.today), FutureVisit),
        Norn.refuseIf(ctx.input.day_over && E.eq(date, ctx.today), DayNotOver),
        Norn.refuseIf(!ctx.input.day_over && E.lt(date, ctx.today), DayOver),
      ],
      write: { visit: { reference: ctx.input.reference, day: ctx.input.day, day_over: ctx.input.day_over } },
    }
  },
})

export const openDay = Norn.action(staffing, {
  id: "open_day",
  access: "staffing.staffing_operations",
  produces: { day: StaffDay },
  input: { date: StaffDay.properties.date, day: StaffDay.properties.day, planned: StaffDay.properties.planned, available: StaffDay.properties.available },
  refusal: [OverAvailable, DayOver],
  decide: ctx => ({
    refuse: [Norn.refuseIf(ctx.input.planned > ctx.input.available, OverAvailable), Norn.refuseIf(E.lt(ctx.input.date, ctx.today), DayOver)],
    write: { day: { date: ctx.input.date, day: ctx.input.day, planned: ctx.input.planned, available: ctx.input.available } },
  }),
})

export const setAvailable = Norn.action(staffing, {
  id: "set_available",
  access: "staffing.staffing_operations",
  pins: { day: StaffDay },
  input: { available: StaffDay.properties.available },
  refusal: [OverAvailable, DayOver],
  decide: ctx => ({
    refuse: [Norn.refuseIf(ctx.day.planned > ctx.input.available, OverAvailable), Norn.refuseIf(E.lt(ctx.day.date, ctx.today), DayOver)],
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
  refusal: [NoSite],
  decide: ctx => ({
    refuse: [Norn.refuseIf(E.len(E.trim(ctx.input.site)) === 0, NoSite)],
    write: { rate: {
      site: ctx.input.site, visits_per_person: ctx.input.visits_per_person, currency: ctx.input.currency,
      shift_cost: ctx.input.shift_cost, change_cost: ctx.input.change_cost,
    } },
  }),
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
