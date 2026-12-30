import { Norn, T } from "@norn/authoring/v2"

export const business = Norn.domain({
  namespace: "business",
  version: "1.0.0",
  scope: ["org", "environment"],
  access: "business.operations",
})

export const cost = "business.cost"
export const blindCount = "business.blind_count"
export const contact = "business.contact"
export const pay = "business.pay"

export const Key = T.text({ maxBytes: 64 })
export const Name = T.text({ maxBytes: 160 })
export const Code = T.named("core.code", T.text({ maxBytes: 64 }))
export const Label = T.named("core.display_name", T.text({ maxBytes: 160 }))
export const Quantity = T.named("core.quantity", T.decimal({ scale: 6, lo: "0.000000", hi: "1000000000.000000" }))
export const Moved = T.decimal({ scale: 6, lo: "0.000001", hi: "1000000000.000000" })
export const Unit = T.named("ucum.unit_code", T.text({ maxBytes: 32 }))
export const Money = T.decimal({ scale: 2, lo: "0.00", hi: "10000000000.00" })
export const Cost = T.decimal({
  scale: 6, lo: "0.000000", hi: "10000000000.000000",
  currencySource: { property: "cost_currency" }, additivity: { kind: "semi_additive" },
})
export const Actor = T.text({ maxBytes: 256 })
export const Moment = T.named("iso8601.timestamp", T.instant())
export const Valuation = T.option(T.enum(["fifo", "moving_average"]))

export const When = T.option(T.instant())

export const NotYet = Norn.refusal(business, { code: "not_yet", status: "invalid", message: "This has not happened yet." })
export const MissingValue = Norn.refusal(business, { code: "missing_value", status: "invalid", message: "A required value is empty." })
export const Inactive = Norn.refusal(business, { code: "inactive", status: "conflict", message: "This record is no longer in use." })
