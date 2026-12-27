import { type CalendarDate, E, Norn, T } from "@norn/authoring/v2"

export const optionalDate = Norn.rule({
  id: "shop.optional_date",
  params: { sold: T.option(T.date()) },
  output: T.date(),
  body: E.addDays(E.param<CalendarDate>("sold"), 14),
})

export const partDays = Norn.rule({
  id: "shop.part_days",
  params: { sold: T.date(), days: T.decimal({ scale: 1, lo: "0", hi: "60.0" }) },
  output: T.date(),
  body: E.addDays(E.param<CalendarDate>("sold"), E.param<number>("days")),
})

export const optionalEnd = Norn.rule({
  id: "shop.optional_end",
  params: { from: T.date(), to: T.option(T.date()) },
  output: T.int({ lo: -3652058, hi: 3652058 }),
  body: E.daysBetween(E.param<CalendarDate>("from"), E.param<CalendarDate>("to")),
})
