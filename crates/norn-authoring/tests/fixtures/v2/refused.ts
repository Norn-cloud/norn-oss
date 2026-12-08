import { type CalendarDate, type Decimal, E, Norn, T } from "@norn/authoring/v2"

export const floatFee = Norn.rule({
  id: "lending.float_fee",
  params: { balance: T.decimal({ scale: 2, lo: "0", hi: "100.00" }) },
  output: T.decimal({ scale: 2, lo: "0", hi: "100.00" }),
  body: E.mul(E.param<Decimal>("balance"), 0.05),
})

export const unroundedFee = Norn.rule({
  id: "lending.unrounded_fee",
  params: { balance: T.decimal({ scale: 2, lo: "0", hi: "100.00" }) },
  output: T.decimal({ scale: 2, lo: "0", hi: "100.00" }),
  body: E.div(E.param<Decimal>("balance"), 12),
})

export const unknownField = Norn.rule({
  id: "lending.unknown_field",
  params: { balance: T.decimal({ scale: 2, lo: "0", hi: "100.00", precision: 4 }) },
  output: T.bool(),
  body: true,
})

export const leakedConstant = Norn.rule({
  id: "lending.leaked_constant",
  params: {},
  output: T.int({ lo: 0, hi: 1000 }),
  body: Norn.declassify(E.int(600), "credit.bureau", "underwriting"),
})

export const unclampedDue = Norn.law({
  id: "lending.unclamped_due",
  params: { issued: T.date(), due: T.date() },
  holds: E.ge(E.param<CalendarDate>("due"), E.dateAddMonths(E.param<CalendarDate>("issued"), 1)),
})

export const closeNothing = Norn.affine({ id: "inventory.close_nothing" })
