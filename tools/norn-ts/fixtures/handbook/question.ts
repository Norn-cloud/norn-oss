import { Norn } from "@norn/authoring"

export const WeeklySpend = Norn.question({
  name: "ap.weekly_spend",
  of: "ap.Bill",
  where: [{ property: "status", operator: "eq", value: "approved" }],
  measure: "ap.bill_total",
  by: [{ property: "submitted_at", grain: "week" }],
  asOf: {
    basis: "effective",
    from: "2026-01-05T00:00:00Z",
    to: "2026-12-28T00:00:00Z",
    freshness: { kind: "live", maxAgeMs: 5000 },
  },
  population: { kind: "authorized_objects" },
})
