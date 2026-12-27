import { type CalendarDate, E, Norn, T } from "@norn/authoring/v2"

export const returnBy = Norn.rule({
  id: "shop.return_by",
  params: { sold: T.date(), days: T.int({ lo: 0, hi: 60 }) },
  output: T.date(),
  body: E.addDays(E.param<CalendarDate>("sold"), E.param<number>("days")),
})

export const nightsAway = Norn.rule({
  id: "shop.nights_away",
  params: { from: T.date(), to: T.date() },
  output: T.int({ lo: -3652058, hi: 3652058 }),
  body: E.daysBetween(E.param<CalendarDate>("from"), E.param<CalendarDate>("to")),
})

export const paidInTime = Norn.law({
  id: "shop.paid_in_time",
  params: { issued: T.date(), paid: T.option(T.date()) },
  holds: E.le(
    E.daysBetween(E.param<CalendarDate>("issued"), E.orElse(E.param<CalendarDate | null>("paid"), E.param<CalendarDate>("issued"))),
    30,
  ),
})
