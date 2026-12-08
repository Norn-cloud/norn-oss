import { type CalendarDate, type Decimal, E, Norn, T } from "@norn/authoring/v2"

export const closeLot = Norn.affine({
  id: "inventory.close_lot",
  consumes: { lot: "inventory.Lot" },
  produces: { receipt: "inventory.Receipt" },
  pins: { site: "inventory.Site" },
})

export const lateFee = Norn.rule({
  id: "lending.late_fee",
  params: { balance: T.decimal({ scale: 2, lo: "0", hi: "1000000.00" }) },
  output: T.decimal({ scale: 2, lo: "0", hi: "100000.00", rounding: "half_even" }),
  slice: { loan: { objectType: "lending.Loan", key: "trigger" } },
  body: E.div(E.mul(E.param<Decimal>("balance"), E.dec("0.05")), 12, { scale: 2, rounding: "half_even" }),
})

export const dueAfterTerm = Norn.law({
  id: "lending.due_after_term",
  params: { issued: T.date(), due: T.date(), termMonths: T.int({ lo: 1, hi: 360 }) },
  holds: E.ge(E.param<CalendarDate>("due"), E.dateAddMonths(E.param<CalendarDate>("issued"), E.param<number>("termMonths"), "clamp")),
})

export const bureauBand = Norn.rule({
  id: "lending.bureau_band",
  params: { score: T.int({ lo: 0, hi: 1000 }) },
  output: T.bool(),
  body: E.gt(Norn.declassify(E.param<number>("score"), "credit.bureau", "underwriting"), 600),
})
