import { Norn } from "@norn/authoring"

const population = { kind: "authorized_objects" } as const
const reportingWindow = {
  basis: "effective",
  from: "2026-01-01T00:00:00Z",
  to: "2027-01-01T00:00:00Z",
  freshness: { kind: "live", maxAgeMs: 86400000 },
} as const

export const MarketRateSeries = Norn.question({
  name: "xpa.market_rate_series",
  of: "xpa.MarketObservation",
  measure: Norn.metricId({ kind: "as_of", of: "xpa.MarketObservation", property: "numeric_value", time: "observed_at" }),
  where: [],
  by: [{ property: "metric_code" }, { property: "subject_code" }, { property: "unit" }, { property: "currency" },
    { property: "observed_at", grain: "day" }],
  asOf: reportingWindow,
  population,
})

export const LeaveTimeSummary = Norn.question({
  name: "xpa.leave_time_summary",
  of: "work.TimeEntry",
  measure: Norn.metricId({ kind: "sum", of: "work.TimeEntry", property: "leave_days_delta", time: "starts_at" }),
  where: [{ property: "entry_kind", operator: "ne", value: "attendance" },
    { property: "entry_kind", operator: "ne", value: "overtime" }],
  by: [{ property: "branch_code" }, { property: "entry_kind" }, { property: "starts_at", grain: "month" }],
  asOf: reportingWindow,
  population,
})

export const PayrollSummary = Norn.question({
  name: "xpa.payroll_summary",
  of: "work.Payslip",
  measure: Norn.metricId({ kind: "sum", of: "work.Payslip", property: "amount", time: "due_date" }),
  where: [{ property: "status", operator: "ne", value: "draft" }],
  by: [{ property: "branch_code" }, { property: "currency" }, { property: "due_date", grain: "month" }],
  asOf: reportingWindow,
  population,
})

// xpa.executive_dashboard
export const ExecutiveDashboard = Norn.dashboard({
  title: "Executive dashboard",
  tiles: [
    { title: "Daily market rates", question: MarketRateSeries, view: "line" },
    { title: "Monthly leave movement", question: LeaveTimeSummary, view: "table" },
    { title: "Monthly net payroll", question: PayrollSummary, view: "table" },
  ],
})
