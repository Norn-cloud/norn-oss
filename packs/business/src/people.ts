import { E, Norn, T } from "@norn/authoring/v2"
import { Actor, business, Code, Inactive, Key, MissingValue, Name, NotYet, pay, When } from "./base.ts"
import { BookValue, Period, PeriodClosed } from "./books.ts"
import { BankConfirmed, CashAccount, NotEnoughMoney, NotTheCashier, Payment, ShiftNotOpen, ShiftOpen, TillShift, TooMuchMoney, WrongParties } from "./cash.ts"
import { Debt } from "./debts.ts"
import { Allocation, Invoice } from "./invoices.ts"
import { Party, Place } from "./parties.ts"
import { Payout, PayoutMismatch, PayoutNotOpen } from "./payouts.ts"

const noPay = E.dec("0.00")
const mostPay = E.dec("10000000000.00")
const Wage = T.decimal({
  scale: 2, lo: "0.00", hi: "10000000000.00",
  currencySource: { property: "currency_code" }, additivity: { kind: "additive" },
})
const PlainWage = T.decimal({ scale: 2, lo: "0.00", hi: "10000000000.00" })
const Minutes = T.int({ lo: 0, hi: 10000000 })
const Units = T.decimal({ scale: 4, lo: "0.0000", hi: "1000.0000" })
const noUnits = E.dec("0.0000")
const Days = T.decimal({ scale: 2, lo: "0.00", hi: "1000.00" })

export const Employment = Norn.object(business, {
  name: "Employment",
  implements: ["canon.Catalog"],
  properties: {
    id: T.text({ maxBytes: 64 }),
    code: T.text({ maxBytes: 64 }),
    label: T.text({ maxBytes: 160 }),
    employer_code: Key,
    employee_code: Key,
    place_code: Key,
    reports_to: Key,
    starts_on: T.date(),
    ends_on: T.option(T.date()),
    ended_code: Key,
    previous_code: Key,
    end_reason: T.text({ maxBytes: 240 }),
    leave_left: Days,
    clocked_until: T.instant(),
    rates_until: T.option(T.date()),
    rate_open: T.bool(),
  },
  links: { employer: T.link(Party, "one"), employee: T.link(Party, "one"), place: T.link(Place, "one") },
  unique: [["code"], ["employer_code", "employee_code", "ended_code"], ["employer_code", "employee_code", "previous_code"]],
})

export const NotEmployed = Norn.refusal(business, { code: "not_employed", status: "precondition", message: "This person is not employed here at that time." })

export const hire = Norn.action(business, {
  id: "hire",
  pins: { employer: Party, employee: Party, place: Place },
  produces: { employment: Employment },
  input: { code: Key, position: Name, reports_to: Key, starts_on: T.date(), starts_at: T.instant(), leave_days: Days },
  refusal: [MissingValue, Inactive],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0 || E.len(E.trim(ctx.input.position)) === 0, MissingValue),
      Norn.refuseIf(!ctx.employer.active || !ctx.employee.active || !ctx.place.active || ctx.employee.kind !== "person" || ctx.employer.code === ctx.employee.code, Inactive),
    ],
    write: { employment: {
      employer: ctx.employer, employee: ctx.employee, place: ctx.place, id: ctx.input.code, code: ctx.input.code, label: ctx.input.position, employer_code: ctx.employer.code, employee_code: ctx.employee.code,
      place_code: ctx.place.code, reports_to: ctx.input.reports_to, starts_on: ctx.input.starts_on, ends_on: null, ended_code: "", previous_code: "", rates_until: null, rate_open: false, end_reason: "", leave_left: ctx.input.leave_days, clocked_until: ctx.input.starts_at,
    } },
  }),
})

export const rehire = Norn.action(business, {
  id: "rehire",
  pins: { employer: Party, employee: Party, place: Place, previous_post: Employment },
  produces: { employment: Employment },
  input: { code: Key, position: Name, reports_to: Key, starts_on: T.date(), starts_at: T.instant(), leave_days: Days },
  refusal: [MissingValue, Inactive, NotEmployed],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0 || E.len(E.trim(ctx.input.position)) === 0, MissingValue),
      Norn.refuseIf(!ctx.employer.active || !ctx.employee.active || !ctx.place.active || ctx.employee.kind !== "person" || ctx.employer.code === ctx.employee.code, Inactive),
      Norn.refuseIf(ctx.previous_post.employer_code !== ctx.employer.code || ctx.previous_post.employee_code !== ctx.employee.code || ctx.previous_post.ended_code === "" ||
        ctx.input.starts_on <= E.orElse(ctx.previous_post.ends_on, ctx.input.starts_on) || ctx.input.starts_at < ctx.previous_post.clocked_until, NotEmployed),
    ],
    write: { employment: {
      employer: ctx.employer, employee: ctx.employee, place: ctx.place, id: ctx.input.code, code: ctx.input.code, label: ctx.input.position, employer_code: ctx.employer.code, employee_code: ctx.employee.code,
      place_code: ctx.place.code, reports_to: ctx.input.reports_to, starts_on: ctx.input.starts_on, ends_on: null, ended_code: "", previous_code: ctx.previous_post.code, rates_until: null, rate_open: false, end_reason: "", leave_left: ctx.input.leave_days, clocked_until: ctx.input.starts_at,
    } },
  }),
})

export const changePost = Norn.action(business, {
  id: "change_post",
  pins: { new_place: Place, employment: Employment },
  input: { position: Name, reports_to: Key },
  refusal: [MissingValue, NotEmployed],
  decide: ctx => ({
    refuse: [Norn.refuseIf(E.len(E.trim(ctx.input.position)) === 0 || !ctx.new_place.active, MissingValue), Norn.refuseIf(ctx.employment.ended_code !== "", NotEmployed)],
    write: { employment: { label: ctx.input.position, reports_to: ctx.input.reports_to, place: ctx.new_place, place_code: ctx.new_place.code } },
  }),
})

export const PayStillRuns = Norn.refusal(business, { code: "pay_still_runs", status: "precondition", message: "End the pay rate first, no later than this day." })
export const endEmployment = Norn.action(business, {
  id: "end_employment",
  pins: { employment: Employment },
  input: { ends_on: T.date(), reason: T.text({ maxBytes: 240 }) },
  refusal: [MissingValue, NotEmployed, PayStillRuns],
  decide: ctx => ({
    refuse: [Norn.refuseIf(E.len(E.trim(ctx.input.reason)) === 0, MissingValue), Norn.refuseIf(ctx.employment.ended_code !== "" || ctx.input.ends_on < ctx.employment.starts_on, NotEmployed), Norn.refuseIf(ctx.employment.rate_open || E.orElse(ctx.employment.rates_until, ctx.input.ends_on) > ctx.input.ends_on, PayStillRuns)],
    write: { employment: { ends_on: ctx.input.ends_on, ended_code: ctx.employment.code, end_reason: ctx.input.reason } },
  }),
})

export const grantLeave = Norn.action(business, {
  id: "grant_leave",
  pins: { employment: Employment },
  input: { days: T.decimal({ scale: 2, lo: "0.01", hi: "365.00" }) },
  refusal: [NotEmployed],
  decide: ctx => ({
    refuse: [Norn.refuseIf(ctx.employment.ended_code !== "" || ctx.employment.leave_left + ctx.input.days > E.dec("1000.00"), NotEmployed)],
    write: { employment: { leave_left: E.min(ctx.employment.leave_left + ctx.input.days, E.dec("1000.00")) } },
  }),
})

export const PayRate = Norn.object(business, {
  name: "PayRate",
  implements: ["canon.Catalog"],
  properties: {
    id: T.text({ maxBytes: 64 }),
    code: T.text({ maxBytes: 64 }),
    label: T.text({ maxBytes: 160 }),
    employment_code: Key,
    basis: T.enum(["month", "day", "hour"]),
    amount: T.protected(pay, Wage),
    currency_code: T.currency(),
    starts_on: T.date(),
    ends_on: T.option(T.date()),
    closed_code: Key,
    counted_until: T.option(T.date()),
    slips: T.int({ lo: 0, hi: 1000000 }),
    paid_until: T.option(T.date()),
    last_slip: Key,
    proposed_by: Actor,
    approved_by: T.option(Actor),
  },
  links: { employment: T.link(Employment, "one") },
  unique: [["code"], ["employment_code", "closed_code"]],
  lifecycle: { states: ["proposed", "in_use", "ended", "rejected"], initial: "proposed", endings: { ended: "completed", rejected: "cancelled" } },
})

export const RateDecided = Norn.refusal(business, { code: "rate_decided", status: "conflict", message: "This pay rate is not in a state that allows this." })
export const RateOverlaps = Norn.refusal(business, { code: "rate_overlaps", status: "precondition", message: "An earlier rate still covers this day, or hours after this day were already accepted on this rate." })

export const proposePay = Norn.action(business, {
  id: "propose_pay",
  pins: { employment: Employment },
  produces: { rate: PayRate },
  input: { code: Key, basis: PayRate.properties.basis, amount: PlainWage, currency: T.currency(), starts_on: T.date() },
  refusal: [MissingValue, NotEmployed],
  decide: ctx => ({
    refuse: [Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0, MissingValue), Norn.refuseIf(ctx.employment.ended_code !== "" || ctx.input.starts_on < ctx.employment.starts_on, NotEmployed)],
    write: { rate: {
      employment: ctx.employment, id: ctx.input.code, code: ctx.input.code, label: ctx.employment.label, employment_code: ctx.employment.code, basis: ctx.input.basis, amount: ctx.input.amount,
      currency_code: ctx.input.currency, starts_on: ctx.input.starts_on, ends_on: null, closed_code: ctx.input.code, counted_until: null, slips: 0, paid_until: null, last_slip: "", proposed_by: ctx.actor.id, approved_by: null, status: "proposed",
    } },
  }),
})
export const approvePay = Norn.action(business, {
  id: "approve_pay",
  pins: { rate: PayRate, employment: Employment },
  refusal: [RateDecided, NotEmployed, RateOverlaps],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(ctx.rate.status !== "proposed", RateDecided), Norn.refuseIf(ctx.employment.ended_code !== "", NotEmployed),
      Norn.refuseIf(ctx.rate.starts_on <= E.orElse(ctx.employment.rates_until, E.addDays(ctx.rate.starts_on, -1)), RateOverlaps),
    ],
    write: { employment: { rate_open: true }, rate: { status: "in_use", closed_code: "", approved_by: ctx.actor.id } },
  }),
})
export const rejectPay = Norn.action(business, {
  id: "reject_pay",
  pins: { rate: PayRate },
  refusal: [RateDecided],
  decide: ctx => ({
    refuse: [Norn.refuseIf(ctx.rate.status !== "proposed", RateDecided)],
    write: { rate: { status: "rejected" } },
  }),
})
export const endPay = Norn.action(business, {
  id: "end_pay",
  pins: { rate: PayRate, employment: Employment },
  input: { ends_on: T.date() },
  refusal: [RateDecided, RateOverlaps],
  decide: ctx => ({
    refuse: [Norn.refuseIf(ctx.rate.status !== "in_use", RateDecided), Norn.refuseIf(ctx.input.ends_on < ctx.rate.starts_on, RateDecided), Norn.refuseIf(ctx.input.ends_on < E.orElse(ctx.rate.counted_until, ctx.input.ends_on) || ctx.input.ends_on < E.orElse(ctx.rate.paid_until, ctx.input.ends_on), RateOverlaps)],
    write: { employment: { rates_until: ctx.input.ends_on, rate_open: false }, rate: { status: "ended", ends_on: ctx.input.ends_on, closed_code: ctx.rate.code } },
  }),
})

export const shortenPay = Norn.action(business, {
  id: "shorten_pay",
  pins: { rate: PayRate, employment: Employment },
  input: { ends_on: T.date() },
  refusal: [RateDecided, RateOverlaps],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(ctx.rate.status !== "ended" || ctx.input.ends_on < ctx.rate.starts_on || ctx.input.ends_on >= E.orElse(ctx.rate.ends_on, ctx.input.ends_on), RateDecided),
      Norn.refuseIf(ctx.input.ends_on < E.orElse(ctx.rate.counted_until, ctx.input.ends_on) || ctx.input.ends_on < E.orElse(ctx.rate.paid_until, ctx.input.ends_on), RateOverlaps),
    ],
    write: {
      employment: { rates_until: E.orElse(ctx.employment.rates_until, ctx.input.ends_on) === E.orElse(ctx.rate.ends_on, ctx.input.ends_on) ? ctx.input.ends_on : ctx.employment.rates_until },
      rate: { ends_on: ctx.input.ends_on },
    },
  }),
})

export const Leave = Norn.object(business, {
  name: "Leave",
  implements: ["core.TimeInterval"],
  properties: {
    code: Key,
    kind: T.enum(["annual", "sick", "unpaid", "other"]),
    employment_code: Key,
    starts_at: T.named("core.time.instant", T.instant()),
    ends_at: T.named("core.time.instant", T.instant()),
    timezone: T.named("core.time.iana_timezone", T.text({ maxBytes: 64 })),
    days: Days,
    requested_by: Actor,
    decided_by: T.option(Actor),
    note: T.text({ maxBytes: 240 }),
    closed_code: Key,
  },
  links: { employment: T.link(Employment, "one") },
  unique: [["code"]],
  lifecycle: { states: ["requested", "approved", "rejected", "withdrawn"], initial: "requested", endings: { rejected: "cancelled", withdrawn: "cancelled" } },
})

export const leaveOnce = Norn.noOverlap(business, { id: "leave_once", on: Leave, partitionBy: ["employment_code", "closed_code"], start: "starts_at", end: "ends_at" })
export const LeaveDecided = Norn.refusal(business, { code: "leave_decided", status: "conflict", message: "This leave was already decided." })
export const NotEnoughLeave = Norn.refusal(business, { code: "not_enough_leave", status: "precondition", message: "There are not that many days left." })
export const requestLeave = Norn.action(business, {
  id: "request_leave",
  pins: { employment: Employment },
  produces: { leave: Leave },
  input: { code: Key, kind: Leave.properties.kind, starts_at: T.instant(), ends_at: T.instant(), timezone: T.text({ maxBytes: 64 }), days: T.decimal({ scale: 2, lo: "0.01", hi: "1000.00" }), note: Leave.properties.note },
  refusal: [MissingValue, NotEmployed, NotEnoughLeave],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0 || ctx.input.ends_at <= ctx.input.starts_at, MissingValue),
      Norn.refuseIf(ctx.employment.ended_code !== "", NotEmployed),
      Norn.refuseIf(ctx.input.kind === "annual" && ctx.input.days > ctx.employment.leave_left, NotEnoughLeave),
    ],
    write: { leave: {
      employment: ctx.employment, code: ctx.input.code, kind: ctx.input.kind, employment_code: ctx.employment.code, starts_at: ctx.input.starts_at, ends_at: ctx.input.ends_at, timezone: ctx.input.timezone,
      days: ctx.input.days, requested_by: ctx.actor.id, decided_by: null, note: ctx.input.note, closed_code: ctx.input.code, status: "requested",
    } },
  }),
})
export const approveLeave = Norn.action(business, {
  id: "approve_leave",
  pins: { leave: Leave, employment: Employment },
  refusal: [LeaveDecided, NotEmployed, NotEnoughLeave],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(ctx.leave.status !== "requested", LeaveDecided),
      Norn.refuseIf(ctx.employment.ended_code !== "", NotEmployed),
      Norn.refuseIf(ctx.leave.kind === "annual" && ctx.leave.days > ctx.employment.leave_left, NotEnoughLeave),
    ],
    write: {
      leave: { status: "approved", closed_code: "", decided_by: ctx.actor.id },
      employment: { leave_left: ctx.leave.kind === "annual" ? E.max(ctx.employment.leave_left - ctx.leave.days, noPay) : ctx.employment.leave_left },
    },
  }),
})
export const rejectLeave = Norn.action(business, {
  id: "reject_leave",
  pins: { leave: Leave },
  refusal: [LeaveDecided],
  decide: ctx => ({
    refuse: [Norn.refuseIf(ctx.leave.status !== "requested", LeaveDecided)],
    write: { leave: { status: "rejected", decided_by: ctx.actor.id } },
  }),
})
export const cancelLeave = Norn.action(business, {
  id: "cancel_leave",
  pins: { leave: Leave, employment: Employment },
  input: { reason: T.text({ maxBytes: 240 }) },
  refusal: [MissingValue, LeaveDecided],
  decide: ctx => ({
    refuse: [Norn.refuseIf(E.len(E.trim(ctx.input.reason)) === 0, MissingValue), Norn.refuseIf(ctx.leave.status !== "approved", LeaveDecided)],
    write: {
      leave: { status: "withdrawn", closed_code: ctx.leave.code, note: ctx.input.reason },
      employment: { leave_left: ctx.leave.kind === "annual" ? E.min(ctx.employment.leave_left + ctx.leave.days, E.dec("1000.00")) : ctx.employment.leave_left },
    },
  }),
})

export const withdrawLeave = Norn.action(business, {
  id: "withdraw_leave",
  pins: { leave: Leave },
  refusal: [LeaveDecided],
  decide: ctx => ({
    refuse: [Norn.refuseIf(ctx.leave.status !== "requested", LeaveDecided)],
    write: { leave: { status: "withdrawn" } },
  }),
})

export const TimeEntry = Norn.object(business, {
  name: "TimeEntry",
  implements: ["core.TimeInterval"],
  distinctFrom: [{ target: "business.Leave", reason: "Hours worked, not days off." }],
  properties: {
    code: Key,
    employment_code: Key,
    work_code: Key,
    work_day: T.date(),
    starts_at: T.named("core.time.instant", T.instant()),
    ends_at: T.named("core.time.instant", T.instant()),
    timezone: T.named("core.time.iana_timezone", T.text({ maxBytes: 64 })),
    minutes: T.int({ lo: 1, hi: 1440 }),
    break_minutes: T.int({ lo: 0, hi: 1440 }),
    decision: T.enum(["waiting", "accepted", "refused"]),
    replaced_by: Key,
    billed_code: Key,
    entered_by: Actor,
    decided_by: T.option(Actor),
  },
  links: { employment: T.link(Employment, "one") },
  unique: [["code"]],
})

export const TimeOverlaps = Norn.refusal(business, { code: "time_overlaps", status: "precondition", message: "These hours overlap ones already entered, or lie outside the employment." })
export const TimeDecided = Norn.refusal(business, { code: "time_decided", status: "conflict", message: "These hours were already decided or billed." })
export const OwnTime = Norn.refusal(business, { code: "own_time", status: "permission", message: "Someone else has to accept the hours you entered." })
export const enterTime = Norn.action(business, {
  id: "enter_time",
  pins: { employment: Employment },
  produces: { entry: TimeEntry },
  input: { code: Key, work_code: Key, work_day: T.date(), starts_at: T.instant(), ends_at: T.instant(), timezone: T.text({ maxBytes: 64 }), minutes: TimeEntry.properties.minutes, break_minutes: TimeEntry.properties.break_minutes },
  refusal: [MissingValue, NotEmployed, TimeOverlaps],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0, MissingValue),
      Norn.refuseIf(ctx.input.work_day < ctx.employment.starts_on || ctx.input.work_day > E.orElse(ctx.employment.ends_on, ctx.input.work_day) || !ctx.employment.employee.active, NotEmployed),
      Norn.refuseIf(ctx.input.minutes + ctx.input.break_minutes > 1440 || ctx.input.ends_at <= ctx.input.starts_at || ctx.input.starts_at < ctx.employment.clocked_until || ctx.input.ends_at > ctx.now, TimeOverlaps),
    ],
    write: {
      employment: { clocked_until: ctx.input.ends_at },
      entry: {
        employment: ctx.employment, code: ctx.input.code, employment_code: ctx.employment.code, work_code: ctx.input.work_code, work_day: ctx.input.work_day, starts_at: ctx.input.starts_at, ends_at: ctx.input.ends_at, timezone: ctx.input.timezone,
        minutes: ctx.input.minutes, break_minutes: ctx.input.break_minutes, decision: "waiting", replaced_by: "", billed_code: "", entered_by: ctx.actor.id, decided_by: null,
      },
    },
  }),
})
export const Timesheet = Norn.object(business, {
  name: "Timesheet",
  implements: ["core.Process"],
  distinctFrom: [{ target: "business.PayRate", reason: "What one rate earned and was paid in one period, not the rate itself." }],
  properties: {
    code: Code,
    rate_code: Key,
    employment_code: Key,
    period_code: Key,
    first_day: T.date(),
    last_day: T.date(),
    period_days: T.int({ lo: 1, hi: 100000 }),
    open_minutes: Minutes,
    units_paid: Units,
    minutes_paid: Minutes,
    base_paid: T.protected(pay, Wage),
    currency_code: T.currency(),
  },
  links: { rate: T.link(PayRate, "one"), period: T.link(Period, "one") },
  unique: [["code"], ["rate_code", "period_code"]],
})
export const NotAMonth = Norn.refusal(business, { code: "not_a_month", status: "precondition", message: "A monthly rate is paid in periods of exactly one month." })
export const openTimesheet = Norn.action(business, {
  id: "open_timesheet",
  pins: { rate: PayRate, employment: Employment, period: Period },
  produces: { sheet: Timesheet },
  input: { code: Key },
  refusal: [MissingValue, NotEmployed, NotAMonth],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0, MissingValue),
      Norn.refuseIf(ctx.rate.employment_code !== ctx.employment.code || ctx.period.owner_code !== ctx.employment.employer_code || (ctx.rate.status !== "in_use" && ctx.rate.status !== "ended") ||
        ctx.rate.starts_on > ctx.period.last_day || E.orElse(ctx.rate.ends_on, ctx.period.first_day) < ctx.period.first_day || E.orElse(ctx.employment.ends_on, ctx.period.first_day) < ctx.period.first_day, NotEmployed),
      Norn.refuseIf(ctx.rate.basis === "month" && E.dateAddMonths(ctx.period.first_day, 1, "clamp") !== E.addDays(ctx.period.last_day, 1), NotAMonth),
    ],
    write: { sheet: {
      rate: ctx.rate, period: ctx.period, code: ctx.input.code, rate_code: ctx.rate.code, employment_code: ctx.employment.code, period_code: ctx.period.code,
      first_day: ctx.rate.starts_on > ctx.period.first_day ? ctx.rate.starts_on : ctx.period.first_day, last_day: ctx.period.last_day,
      period_days: E.max(E.min(E.daysBetween(ctx.period.first_day, ctx.period.last_day) + 1, 100000), 1), open_minutes: 0, units_paid: noUnits, minutes_paid: 0, base_paid: noPay, currency_code: ctx.rate.currency_code,
    } },
  }),
})

export const WrongRate = Norn.refusal(business, { code: "wrong_rate", status: "precondition", message: "This pay rate or timesheet belongs to someone else, is not for hours, or does not cover that day." })

export const acceptTime = Norn.action(business, {
  id: "accept_time",
  pins: { rate: PayRate, sheet: Timesheet, entry: TimeEntry },
  refusal: [TimeDecided, OwnTime, WrongRate],
  decide: ctx => ({
    refuse: [Norn.refuseIf(ctx.entry.decision !== "waiting" || ctx.sheet.open_minutes + ctx.entry.minutes > 10000000, TimeDecided), Norn.refuseIf(ctx.entry.entered_by === ctx.actor.id, OwnTime),
      Norn.refuseIf(ctx.sheet.rate_code !== ctx.rate.code || ctx.entry.work_day < ctx.sheet.first_day || ctx.entry.work_day > ctx.sheet.last_day || ctx.rate.basis !== "hour" || ctx.rate.employment_code !== ctx.entry.employment_code || (ctx.rate.status !== "in_use" && ctx.rate.status !== "ended") || ctx.entry.work_day < ctx.rate.starts_on || ctx.entry.work_day > E.orElse(ctx.rate.ends_on, ctx.entry.work_day), WrongRate)],
    write: { entry: { decision: "accepted", decided_by: ctx.actor.id }, sheet: { open_minutes: E.min(ctx.sheet.open_minutes + ctx.entry.minutes, 10000000) }, rate: { counted_until: E.orElse(ctx.rate.counted_until, ctx.entry.work_day) > ctx.entry.work_day ? ctx.rate.counted_until : ctx.entry.work_day } },
  }),
})
export const refuseTime = Norn.action(business, {
  id: "refuse_time",
  pins: { entry: TimeEntry, employment: Employment },
  refusal: [TimeDecided, OwnTime],
  decide: ctx => ({
    refuse: [Norn.refuseIf(ctx.entry.decision !== "waiting", TimeDecided), Norn.refuseIf(ctx.entry.entered_by === ctx.actor.id, OwnTime)],
    write: {
      entry: { decision: "refused", decided_by: ctx.actor.id, replaced_by: ctx.employment.clocked_until === ctx.entry.ends_at ? ctx.entry.code : "" },
      employment: { clocked_until: ctx.employment.clocked_until === ctx.entry.ends_at ? ctx.entry.starts_at : ctx.employment.clocked_until },
    },
  }),
})

export const correctTime = Norn.action(business, {
  id: "correct_time",
  pins: { refused: TimeEntry, employment: Employment },
  produces: { entry: TimeEntry },
  input: { code: Key, starts_at: T.instant(), ends_at: T.instant(), minutes: TimeEntry.properties.minutes, break_minutes: TimeEntry.properties.break_minutes },
  refusal: [MissingValue, TimeDecided, TimeOverlaps],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0, MissingValue),
      Norn.refuseIf(ctx.refused.decision !== "refused" || ctx.refused.replaced_by !== "" || ctx.employment.code !== ctx.refused.employment_code, TimeDecided),
      Norn.refuseIf(ctx.input.minutes + ctx.input.break_minutes > 1440 || ctx.input.ends_at <= ctx.input.starts_at || ctx.input.starts_at < ctx.refused.starts_at || ctx.input.ends_at > ctx.refused.ends_at, TimeOverlaps),
    ],
    write: {
      refused: { replaced_by: ctx.input.code },
      entry: {
        employment: ctx.employment, code: ctx.input.code, employment_code: ctx.refused.employment_code, work_code: ctx.refused.work_code, work_day: ctx.refused.work_day, starts_at: ctx.input.starts_at, ends_at: ctx.input.ends_at, timezone: ctx.refused.timezone,
        minutes: ctx.input.minutes, break_minutes: ctx.input.break_minutes, decision: "waiting", replaced_by: "", billed_code: "", entered_by: ctx.actor.id, decided_by: null,
      },
    },
  }),
})

export const NotBillable = Norn.refusal(business, { code: "not_billable", status: "precondition", message: "Only accepted hours that are not billed yet go on an issued invoice of the same employer." })
export const billTime = Norn.action(business, {
  id: "bill_time",
  pins: { invoice: Invoice, entry: TimeEntry, employment: Employment },
  refusal: [NotBillable],
  decide: ctx => ({
    refuse: [Norn.refuseIf(ctx.entry.decision !== "accepted" || ctx.entry.billed_code !== "", NotBillable), Norn.refuseIf(ctx.invoice.status !== "issued" || ctx.invoice.credited_amount > E.dec("0.00"), NotBillable), Norn.refuseIf(ctx.invoice.kind !== "invoice" || ctx.invoice.creditor.code !== ctx.employment.employer_code || ctx.entry.employment_code !== ctx.employment.code, NotBillable)],
    write: { entry: { billed_code: ctx.invoice.code } },
  }),
})

export const unbillTime = Norn.action(business, {
  id: "unbill_time",
  pins: { invoice: Invoice, entry: TimeEntry, employment: Employment },
  refusal: [NotBillable],
  decide: ctx => ({
    refuse: [Norn.refuseIf(ctx.entry.billed_code !== ctx.invoice.code || ctx.invoice.creditor.code !== ctx.employment.employer_code || ctx.entry.employment_code !== ctx.employment.code || ctx.invoice.credited_amount !== ctx.invoice.amount, NotBillable)],
    write: { entry: { billed_code: "" } },
  }),
})

export const PayRun = Norn.object(business, {
  name: "PayRun",
  implements: ["core.Process"],
  properties: {
    code: Code,
    employer_code: Key,
    period_code: Key,
    kind: T.enum(["regular", "extra", "correction"]),
    place_code: Key,
    slips: T.int({ lo: 0, hi: 100000 }),
    open_slips: T.int({ lo: 0, hi: 100000 }),
    empty_slips: T.int({ lo: 0, hi: 100000 }),
    paid_through: Key,
    total_gross: T.protected(pay, Wage),
    total_tax: T.protected(pay, Wage),
    total_insurance: T.protected(pay, Wage),
    total_other: T.protected(pay, Wage),
    total_employer: T.protected(pay, Wage),
    total_advances: T.protected(pay, Wage),
    total_net: T.protected(pay, Wage),
    currency_code: T.currency(),
    payment_code: Key,
    touched: T.bool(),
    prepared_by: Actor,
    approved_by: T.option(Actor),
  },
  links: { employer: T.link(Party, "one"), period: T.link(Period, "one") },
  unique: [["code"], ["employer_code", "period_code", "kind", "currency_code", "place_code"]],
  lifecycle: { states: ["open", "approved", "paid", "cancelled", "withdrawn"], initial: "open", endings: { paid: "completed", cancelled: "cancelled", withdrawn: "cancelled" } },
})

export const PaySlip = Norn.object(business, {
  name: "PaySlip",
  implements: ["core.Process"],
  distinctFrom: [{ target: "business.PayRun", reason: "One person's pay inside the run." }],
  properties: {
    code: Code,
    run_code: Key,
    employment_code: Key,
    employee_code: Key,
    base: T.protected(pay, Wage),
    extras: T.protected(pay, Wage),
    tax: T.protected(pay, Wage),
    insurance: T.protected(pay, Wage),
    other_withheld: T.protected(pay, Wage),
    employer_insurance: T.protected(pay, Wage),
    note: T.text({ maxBytes: 480 }),
    advance_taken: T.protected(pay, Wage),
    net: T.protected(pay, Wage),
    currency_code: T.currency(),
    minutes_paid: Minutes,
    units_paid: Units,
    sheet_code: Key,
    paid_before: T.option(T.date()),
    slip_before: Key,
    settled_by: Key,
    nothing_due: T.bool(),
    rate_code: Key,
    dropped_code: Key,
    prepared_by: Actor,
  },
  links: { run: T.link(PayRun, "one"), employment: T.link(Employment, "one"), rate: T.link(PayRate, "one") },
  unique: [["code"], ["run_code", "employment_code", "dropped_code"]],
})

export const RunNotOpen = Norn.refusal(business, { code: "run_not_open", status: "conflict", message: "This pay run is not in a state that allows this." })
export const NotThePreparer = Norn.refusal(business, { code: "not_the_preparer", status: "permission", message: "Only the person who opened this pay run prepares it. Someone else approves it." })
export const NoAcceptedHours = Norn.refusal(business, { code: "no_accepted_hours", status: "precondition", message: "There are not that many accepted hours left to pay." })
export const TotalTooHigh = Norn.refusal(business, { code: "total_too_high", status: "precondition", message: "This pay run would be larger than one run can hold." })
export const PayWrong = Norn.refusal(business, { code: "pay_wrong", status: "invalid", message: "The agreed rate, the additions, what is withheld and the net pay do not fit together, more days are paid than the rate covers, or something unusual has no note. Month and day pay belong in the regular run of their period." })
export const openRun = Norn.action(business, {
  id: "open_run",
  pins: { period: Period, employer: Party },
  produces: { run: PayRun },
  input: { code: Key, kind: PayRun.properties.kind, currency: T.currency(), paid_through: Key },
  refusal: [MissingValue, RunNotOpen],
  decide: ctx => ({
    refuse: [Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0 || ctx.input.paid_through === ctx.employer.code, MissingValue), Norn.refuseIf(ctx.period.closed || ctx.period.owner_code !== ctx.employer.code || ctx.period.starts_at > ctx.now, RunNotOpen)],
    write: { run: {
      employer: ctx.employer, period: ctx.period, code: ctx.input.code, employer_code: ctx.employer.code, period_code: ctx.period.code, kind: ctx.input.kind, place_code: ctx.input.code, slips: 0, open_slips: 0, empty_slips: 0, paid_through: ctx.input.paid_through,
      total_gross: noPay, total_tax: noPay, total_insurance: noPay, total_other: noPay, total_employer: noPay, total_advances: noPay, total_net: noPay, currency_code: ctx.input.currency, payment_code: "", touched: false, prepared_by: ctx.actor.id, approved_by: null, status: "open",
    } },
  }),
})
export const addSlip = Norn.action(business, {
  id: "add_slip",
  pins: { rate: PayRate, sheet: Timesheet, employment: Employment, run: PayRun },
  produces: { slip: PaySlip },
  input: { code: Key, units: Units, paid_to: T.option(T.date()), minutes: Minutes, base: PlainWage, extras: PlainWage, tax: PlainWage, insurance: PlainWage, other_withheld: PlainWage, employer_insurance: PlainWage, net: PlainWage, note: PaySlip.properties.note },
  refusal: [MissingValue, RunNotOpen, PeriodClosed, NotThePreparer, NotEmployed, NoAcceptedHours, PayWrong, TotalTooHigh],
  decide: ctx => {
    const hourly = ctx.rate.basis === "hour"
    const paidTo = E.orElse(ctx.input.paid_to, E.date("1900-01-01"))
    const byDay = !hourly && ctx.input.units > noUnits
    const units = ctx.sheet.units_paid + ctx.input.units
    return {
    refuse: [
      Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0, MissingValue),
      Norn.refuseIf(ctx.run.status !== "open", RunNotOpen),
      Norn.refuseIf(ctx.run.slips >= 100000, RunNotOpen),
      Norn.refuseIf(ctx.run.period.closed, PeriodClosed),
      Norn.refuseIf(ctx.run.prepared_by !== ctx.actor.id, NotThePreparer),
      Norn.refuseIf(ctx.employment.employer_code !== ctx.run.employer_code || ctx.rate.employment_code !== ctx.employment.code || ctx.rate.status === "proposed" || ctx.rate.status === "rejected" ||
        ctx.rate.currency_code !== ctx.run.currency_code || ctx.sheet.rate_code !== ctx.rate.code || ctx.sheet.first_day > ctx.run.period.last_day ||
        ctx.employment.starts_on > ctx.run.period.last_day || (ctx.run.kind === "regular" && E.orElse(ctx.employment.ends_on, ctx.run.period.first_day) < ctx.run.period.first_day), NotEmployed),
      Norn.refuseIf(ctx.input.minutes > ctx.sheet.open_minutes, NoAcceptedHours),
      Norn.refuseIf(((ctx.input.extras > noPay || ctx.input.other_withheld > noPay) && E.len(E.trim(ctx.input.note)) === 0) || ctx.input.net + ctx.input.tax + ctx.input.insurance + ctx.input.other_withheld !== ctx.input.base + ctx.input.extras || (hourly ? ctx.input.units > noUnits : ctx.input.minutes > 0) || (byDay && ctx.sheet.period_code !== ctx.run.period_code && ctx.run.kind !== "correction") ||
        (byDay && (paidTo > ctx.sheet.last_day || paidTo > E.orElse(ctx.employment.ends_on, paidTo) || paidTo > E.orElse(ctx.rate.ends_on, paidTo) || units > E.daysBetween(ctx.sheet.first_day, paidTo) + 1 || units > E.dec("1000.0000"))) || (hourly && ctx.sheet.minutes_paid + ctx.input.minutes > 10000000) ||
        (byDay && (ctx.run.kind === "extra" || (ctx.run.kind === "correction" && E.len(E.trim(ctx.input.note)) === 0))), PayWrong),
      Norn.refuseIf(Norn.declassify(ctx.input.base !== E.max((hourly ? E.div(ctx.rate.amount * (ctx.sheet.minutes_paid + ctx.input.minutes), 60, { scale: 2, rounding: "half_even" }) : E.div(ctx.rate.amount * units, ctx.rate.basis === "month" ? ctx.sheet.period_days : 1, { scale: 2, rounding: "half_even" })) - ctx.sheet.base_paid, noPay), "business.pay", "base_is_rate_times_units"), PayWrong),
      Norn.refuseIf(Norn.declassify(ctx.run.total_gross + ctx.input.base + ctx.input.extras > mostPay || ctx.run.total_employer + ctx.input.employer_insurance > mostPay, "business.pay", "run_total_limit"), TotalTooHigh),
    ],
    write: {
      run: {
        slips: E.min(ctx.run.slips + 1, 100000), open_slips: E.min(ctx.run.open_slips + 1, 100000), total_gross: E.min(ctx.run.total_gross + ctx.input.base + ctx.input.extras, mostPay),
        total_tax: E.min(ctx.run.total_tax + ctx.input.tax, mostPay), total_insurance: E.min(ctx.run.total_insurance + ctx.input.insurance, mostPay),
        total_other: E.min(ctx.run.total_other + ctx.input.other_withheld, mostPay), total_employer: E.min(ctx.run.total_employer + ctx.input.employer_insurance, mostPay), total_net: E.min(ctx.run.total_net + ctx.input.net, mostPay),
      },
      rate: { slips: byDay ? E.min(ctx.rate.slips + 1, 1000000) : ctx.rate.slips, paid_until: byDay && E.orElse(ctx.rate.paid_until, paidTo) <= paidTo ? paidTo : ctx.rate.paid_until, last_slip: byDay ? ctx.input.code : ctx.rate.last_slip },
      sheet: { open_minutes: E.max(ctx.sheet.open_minutes - ctx.input.minutes, 0), units_paid: E.min(units, E.dec("1000.0000")), minutes_paid: E.min(ctx.sheet.minutes_paid + ctx.input.minutes, 10000000), base_paid: E.min(ctx.sheet.base_paid + ctx.input.base, mostPay) },
      slip: {
        run: ctx.run, employment: ctx.employment, rate: ctx.rate, rate_code: ctx.rate.code, code: ctx.input.code, run_code: ctx.run.code, employment_code: ctx.employment.code, employee_code: ctx.employment.employee_code,
        base: ctx.input.base, extras: ctx.input.extras, tax: ctx.input.tax, insurance: ctx.input.insurance, other_withheld: ctx.input.other_withheld, employer_insurance: ctx.input.employer_insurance, note: ctx.input.note, advance_taken: noPay, net: ctx.input.net, currency_code: ctx.run.currency_code, minutes_paid: ctx.input.minutes, units_paid: ctx.input.units, sheet_code: ctx.sheet.code, paid_before: ctx.rate.paid_until, slip_before: ctx.rate.last_slip, settled_by: "", nothing_due: false, dropped_code: "", prepared_by: ctx.actor.id,
      },
    },
    }
  },
})
export const PayDeduction = Norn.object(business, {
  name: "PayDeduction",
  implements: ["core.Process"],
  distinctFrom: [{ target: "business.PaySlip", reason: "What one slip takes back from one advance." }],
  properties: {
    code: Code,
    run_code: Key,
    slip_code: Key,
    debt_code: Key,
    amount: T.protected(pay, Wage),
    currency_code: T.currency(),
    phase: T.enum(["reserved", "taken", "undone"]),
    prepared_by: Actor,
  },
  links: { run: T.link(PayRun, "one"), slip: T.link(PaySlip, "one"), debt: T.link(Debt, "one") },
  unique: [["code"]],
})
export const takeBackAdvance = Norn.action(business, {
  id: "take_back_advance",
  pins: { slip: PaySlip, run: PayRun, debt: Debt },
  produces: { deduction: PayDeduction },
  input: { code: Key, amount: T.decimal({ scale: 2, lo: "0.01", hi: "10000000000.00" }) },
  refusal: [MissingValue, PeriodClosed, RunNotOpen, NotThePreparer, NotEmployed, PayWrong],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0, MissingValue),
      Norn.refuseIf(ctx.run.period.closed, PeriodClosed),
      Norn.refuseIf(ctx.run.status !== "open", RunNotOpen),
      Norn.refuseIf(ctx.run.prepared_by !== ctx.actor.id, NotThePreparer),
      Norn.refuseIf(ctx.slip.run_code !== ctx.run.code || ctx.slip.dropped_code !== "", NotEmployed),
      Norn.refuseIf(ctx.debt.kind !== "salary_advance" || ctx.debt.forgiven || ctx.debt.voided || ctx.debt.debtor_code !== ctx.slip.employee_code || ctx.debt.creditor_code !== ctx.run.employer_code ||
        ctx.debt.currency_code !== ctx.slip.currency_code, NotEmployed),
      Norn.refuseIf(ctx.debt.settled_amount + ctx.debt.reserved + ctx.input.amount > ctx.debt.amount, PayWrong),
      Norn.refuseIf(Norn.declassify(ctx.input.amount > ctx.slip.net, "business.pay", "advance_fits_net"), PayWrong),
    ],
    write: {
      debt: { reserved: ctx.debt.reserved + ctx.input.amount },
      deduction: { run: ctx.run, slip: ctx.slip, debt: ctx.debt, code: ctx.input.code, run_code: ctx.run.code, slip_code: ctx.slip.code, debt_code: ctx.debt.code, amount: ctx.input.amount, currency_code: ctx.debt.currency_code, phase: "reserved", prepared_by: ctx.actor.id },
      slip: { advance_taken: E.min(ctx.slip.advance_taken + ctx.input.amount, mostPay), net: E.max(ctx.slip.net - ctx.input.amount, noPay) },
      run: { total_net: E.max(ctx.run.total_net - ctx.input.amount, noPay), total_advances: E.min(ctx.run.total_advances + ctx.input.amount, mostPay) },
    },
  }),
})
export const DeductionDone = Norn.refusal(business, { code: "deduction_done", status: "conflict", message: "This deduction was already taken or undone, or the pay run is not at that step." })
export const undoAdvance = Norn.action(business, {
  id: "undo_advance",
  pins: { deduction: PayDeduction, slip: PaySlip, run: PayRun, debt: Debt },
  input: { amount: T.decimal({ scale: 2, lo: "0.01", hi: "10000000000.00" }) },
  refusal: [PayWrong, DeductionDone, NotThePreparer],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(Norn.declassify(ctx.input.amount !== ctx.deduction.amount, "business.pay", "amount_is_reserved"), PayWrong),
      Norn.refuseIf(ctx.deduction.phase !== "reserved" || (ctx.run.status !== "open" && ctx.run.status !== "withdrawn"), DeductionDone), Norn.refuseIf(ctx.run.status === "open" && ctx.run.prepared_by !== ctx.actor.id, NotThePreparer)],
    write: {
      deduction: { phase: "undone" },
      debt: { reserved: E.max(ctx.debt.reserved - ctx.input.amount, noPay) },
      slip: { advance_taken: E.max(ctx.slip.advance_taken - ctx.input.amount, noPay), net: E.min(ctx.slip.net + ctx.input.amount, mostPay) },
      run: { total_net: E.min(ctx.run.total_net + ctx.input.amount, mostPay), total_advances: E.max(ctx.run.total_advances - ctx.input.amount, noPay) },
    },
  }),
})
export const settleAdvance = Norn.action(business, {
  id: "settle_advance",
  pins: { deduction: PayDeduction, run: PayRun, debt: Debt },
  input: { amount: T.decimal({ scale: 2, lo: "0.01", hi: "10000000000.00" }) },
  refusal: [PayWrong, DeductionDone],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(Norn.declassify(ctx.input.amount !== ctx.deduction.amount, "business.pay", "amount_is_reserved"), PayWrong),
      Norn.refuseIf(ctx.deduction.phase !== "reserved" || (ctx.run.status !== "approved" && ctx.run.status !== "paid"), DeductionDone)],
    write: {
      run: { touched: true },
      deduction: { phase: "taken" },
      debt: { reserved: E.max(ctx.debt.reserved - ctx.input.amount, noPay), settled_amount: E.min(ctx.debt.settled_amount + ctx.input.amount, mostPay) },
    },
  }),
})
export const dropSlip = Norn.action(business, {
  id: "drop_slip",
  pins: { sheet: Timesheet, rate: PayRate, slip: PaySlip, run: PayRun },
  refusal: [RunNotOpen, NotThePreparer, PayWrong],
  decide: ctx => ({
    refuse: [Norn.refuseIf(ctx.run.status !== "open", RunNotOpen), Norn.refuseIf(ctx.run.prepared_by !== ctx.actor.id, NotThePreparer), Norn.refuseIf(ctx.slip.dropped_code !== "" || ctx.slip.sheet_code !== ctx.sheet.code || ctx.slip.rate_code !== ctx.rate.code || ctx.slip.run_code !== ctx.run.code, PayWrong), Norn.refuseIf(Norn.declassify(ctx.slip.advance_taken > noPay, "business.pay", "advance_on_slip"), PayWrong)],
    write: {
      slip: { dropped_code: ctx.slip.code },
      rate: { slips: ctx.slip.units_paid > noUnits ? E.max(ctx.rate.slips - 1, 0) : ctx.rate.slips, paid_until: ctx.slip.units_paid > noUnits && ctx.rate.slips <= 1 ? null : (ctx.rate.last_slip === ctx.slip.code ? ctx.slip.paid_before : ctx.rate.paid_until), last_slip: ctx.rate.last_slip === ctx.slip.code ? ctx.slip.slip_before : ctx.rate.last_slip }, sheet: { open_minutes: E.min(ctx.sheet.open_minutes + ctx.slip.minutes_paid, 10000000), units_paid: E.max(ctx.sheet.units_paid - ctx.slip.units_paid, noUnits), minutes_paid: E.max(ctx.sheet.minutes_paid - ctx.slip.minutes_paid, 0), base_paid: E.max(ctx.sheet.base_paid - ctx.slip.base, noPay) },
      run: {
        slips: E.max(ctx.run.slips - 1, 0), open_slips: E.max(ctx.run.open_slips - 1, 0), total_gross: E.max(ctx.run.total_gross - ctx.slip.base - ctx.slip.extras, noPay), total_tax: E.max(ctx.run.total_tax - ctx.slip.tax, noPay),
        total_insurance: E.max(ctx.run.total_insurance - ctx.slip.insurance, noPay), total_other: E.max(ctx.run.total_other - ctx.slip.other_withheld, noPay),
        total_employer: E.max(ctx.run.total_employer - ctx.slip.employer_insurance, noPay), total_net: E.max(ctx.run.total_net - ctx.slip.net, noPay),
      },
    },
  }),
})
export const approveRun = Norn.action(business, {
  id: "approve_run",
  pins: { run: PayRun, period: Period },
  refusal: [PeriodClosed, RunNotOpen],
  decide: ctx => ({
    refuse: [Norn.refuseIf(ctx.run.period.closed, PeriodClosed), Norn.refuseIf(ctx.run.status !== "open", RunNotOpen), Norn.refuseIf(ctx.run.slips === 0 || ctx.period.pay_open >= 1000000, RunNotOpen)],
    write: { period: { pay_open: E.min(ctx.period.pay_open + 1, 1000000) }, run: { status: "approved", place_code: ctx.run.kind === "regular" ? "" : ctx.run.code, approved_by: ctx.actor.id } },
  }),
})
export const RunMovedOn = Norn.refusal(business, { code: "run_moved_on", status: "conflict", message: "Part of this pay run was already paid, taken back or booked. Correct it in the next run." })
export const freeSlip = Norn.action(business, {
  id: "free_slip",
  pins: { sheet: Timesheet, rate: PayRate, slip: PaySlip, run: PayRun },
  refusal: [RunNotOpen, PayWrong],
  decide: ctx => ({
    refuse: [Norn.refuseIf(ctx.run.status !== "withdrawn", RunNotOpen), Norn.refuseIf(ctx.slip.dropped_code !== "" || ctx.slip.sheet_code !== ctx.sheet.code || ctx.slip.rate_code !== ctx.rate.code || ctx.slip.run_code !== ctx.run.code, PayWrong), Norn.refuseIf(Norn.declassify(ctx.slip.advance_taken > noPay, "business.pay", "advance_on_slip"), PayWrong)],
    write: { slip: { dropped_code: ctx.slip.code }, rate: { slips: ctx.slip.units_paid > noUnits ? E.max(ctx.rate.slips - 1, 0) : ctx.rate.slips, paid_until: ctx.slip.units_paid > noUnits && ctx.rate.slips <= 1 ? null : (ctx.rate.last_slip === ctx.slip.code ? ctx.slip.paid_before : ctx.rate.paid_until), last_slip: ctx.rate.last_slip === ctx.slip.code ? ctx.slip.slip_before : ctx.rate.last_slip }, sheet: { open_minutes: E.min(ctx.sheet.open_minutes + ctx.slip.minutes_paid, 10000000), units_paid: E.max(ctx.sheet.units_paid - ctx.slip.units_paid, noUnits), minutes_paid: E.max(ctx.sheet.minutes_paid - ctx.slip.minutes_paid, 0), base_paid: E.max(ctx.sheet.base_paid - ctx.slip.base, noPay) } },
  }),
})

export const withdrawRun = Norn.action(business, {
  id: "withdraw_run",
  pins: { run: PayRun, period: Period },
  refusal: [RunNotOpen, RunMovedOn],
  decide: ctx => ({
    refuse: [Norn.refuseIf(ctx.run.status !== "approved", RunNotOpen), Norn.refuseIf(ctx.run.touched || ctx.run.payment_code !== "" || ctx.run.open_slips + ctx.run.empty_slips !== ctx.run.slips, RunMovedOn)],
    write: { period: { pay_open: E.max(ctx.period.pay_open - 1, 0) }, run: { status: "withdrawn", place_code: ctx.run.code } },
  }),
})

export const cancelRun = Norn.action(business, {
  id: "cancel_run",
  pins: { run: PayRun },
  refusal: [RunNotOpen],
  decide: ctx => ({
    refuse: [Norn.refuseIf(ctx.run.status !== "open", RunNotOpen), Norn.refuseIf(ctx.run.slips > 0, RunNotOpen)],
    write: { run: { status: "cancelled" } },
  }),
})
export const NotTheTotal = Norn.refusal(business, { code: "not_the_total", status: "conflict", message: "The payout is not for exactly this pay, goes to someone else, or this pay was already taken back." })
export const payRun = Norn.action(business, {
  id: "pay_run",
  pins: { payout: Payout, run: PayRun, account: CashAccount, provider: Party, receiver: Party },
  produces: { payment: Payment, allocation: Allocation },
  input: { code: Key, method: T.enum(["cash", "transfer", "wallet", "cheque"]), source_ref: T.text({ maxBytes: 160 }), occurred_at: When },
  refusal: [MissingValue, NotYet, ShiftOpen, PayoutNotOpen, RunNotOpen, PayoutMismatch, NotTheTotal, NotEnoughMoney],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0 || E.len(E.trim(ctx.input.source_ref)) === 0, MissingValue),
      Norn.refuseIf(ctx.payout.status !== "promised", PayoutNotOpen),
      Norn.refuseIf((ctx.run.status !== "approved" && ctx.run.status !== "paid") || ctx.run.payment_code !== "" || ctx.run.open_slips === 0 || ctx.run.open_slips + ctx.run.empty_slips !== ctx.run.slips, RunNotOpen),
      Norn.refuseIf(ctx.account.resource_code !== ctx.payout.account_code || !ctx.account.active || !ctx.receiver.active || ctx.receiver.keeps_books || ctx.provider.code !== ctx.payout.provider.code || ctx.receiver.code !== ctx.payout.receiver.code, PayoutMismatch),
      Norn.refuseIf(ctx.payout.reason !== "wages" || ctx.payout.pays_code !== ctx.run.code || ctx.payout.provider.code !== ctx.run.employer_code || ctx.run.paid_through === "" || ctx.payout.receiver.code !== ctx.run.paid_through || ctx.payout.currency_code !== ctx.run.currency_code, NotTheTotal),
      Norn.refuseIf(Norn.declassify(ctx.payout.quantity !== ctx.run.total_net, "business.pay", "payout_is_net"), NotTheTotal),
      Norn.refuseIf(ctx.account.kind === "till", ShiftOpen),
      Norn.refuseIf(E.orElse(ctx.input.occurred_at, ctx.now) > ctx.now, NotYet),
      Norn.refuseIf(ctx.account.quantity < ctx.payout.quantity, NotEnoughMoney),
    ],
    write: {
      payout: { status: "fulfilled", payment_code: ctx.input.code },
      run: { open_slips: 0, payment_code: ctx.input.code },
      account: { quantity: E.max(ctx.account.quantity - ctx.payout.quantity, E.dec("0.000000")) },
      payment: {
        provider: ctx.provider, receiver: ctx.receiver, resource: ctx.account, code: ctx.input.code, action: "transfer_ownership", incoming: false, method: ctx.input.method, occurred_at: E.orElse(ctx.input.occurred_at, ctx.now),
        quantity: ctx.payout.quantity, unit: null, currency: ctx.account.currency_code, currency_code: ctx.account.currency_code, is_refund: false, allocated: E.round(ctx.payout.quantity, 2, "half_even"), source_ref: ctx.input.source_ref,
        shift_code: "", confirmed_by: "", account_code: ctx.account.resource_code, card_code: "", shipment_code: "", paired_code: "", closed_code: "", is_fee: false, may_be_debt: false, order_code: "", claim_code: "", is_reversal: false, reverses_code: "", reversed: false, recorded_by: ctx.actor.id,
      },
      allocation: { kind: "payment", purpose: "wages", payment: ctx.payment, currency: ctx.payout.currency_code, code: ctx.input.code, amount: E.max(ctx.payout.quantity, E.dec("0.000001")), payment_code: ctx.input.code, run_code: ctx.run.code, slip_code: "", happened_at: E.orElse(ctx.input.occurred_at, ctx.now), released: false, recorded_by: ctx.actor.id, released_by: null, released_at: null },
    },
  }),
})

export const paySlip = Norn.action(business, {
  id: "pay_slip",
  pins: { payout: Payout, slip: PaySlip, run: PayRun, account: CashAccount, provider: Party, receiver: Party },
  produces: { payment: Payment, allocation: Allocation },
  input: { code: Key, method: T.enum(["cash", "transfer", "wallet", "cheque"]), source_ref: T.text({ maxBytes: 160 }), occurred_at: When },
  refusal: [MissingValue, NotYet, ShiftOpen, PayoutNotOpen, RunNotOpen, PayoutMismatch, NotTheTotal, NotEnoughMoney],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0 || E.len(E.trim(ctx.input.source_ref)) === 0, MissingValue),
      Norn.refuseIf(ctx.payout.status !== "promised", PayoutNotOpen),
      Norn.refuseIf((ctx.run.status !== "approved" && ctx.run.status !== "paid") || ctx.run.payment_code !== "" || ctx.slip.nothing_due || ctx.slip.settled_by !== "" || ctx.slip.dropped_code !== "", RunNotOpen),
      Norn.refuseIf(ctx.account.resource_code !== ctx.payout.account_code || !ctx.account.active || !ctx.receiver.active || ctx.provider.code !== ctx.payout.provider.code || ctx.receiver.code !== ctx.payout.receiver.code, PayoutMismatch),
      Norn.refuseIf(ctx.payout.reason !== "wages" || ctx.payout.pays_code !== ctx.slip.code || ctx.payout.provider.code !== ctx.run.employer_code || ctx.slip.run_code !== ctx.run.code || ctx.payout.receiver.code !== ctx.slip.employee_code || ctx.payout.currency_code !== ctx.slip.currency_code, NotTheTotal),
      Norn.refuseIf(Norn.declassify(ctx.payout.quantity !== ctx.slip.net, "business.pay", "payout_is_net"), NotTheTotal),
      Norn.refuseIf(ctx.account.kind === "till", ShiftOpen),
      Norn.refuseIf(E.orElse(ctx.input.occurred_at, ctx.now) > ctx.now, NotYet),
      Norn.refuseIf(ctx.account.quantity < ctx.payout.quantity, NotEnoughMoney),
    ],
    write: {
      payout: { status: "fulfilled", payment_code: ctx.input.code },
      slip: { settled_by: ctx.input.code },
      run: { open_slips: E.max(ctx.run.open_slips - 1, 0) },
      account: { quantity: E.max(ctx.account.quantity - ctx.payout.quantity, E.dec("0.000000")) },
      payment: {
        provider: ctx.provider, receiver: ctx.receiver, resource: ctx.account, code: ctx.input.code, action: "transfer_ownership", incoming: false, method: ctx.input.method, occurred_at: E.orElse(ctx.input.occurred_at, ctx.now),
        quantity: ctx.payout.quantity, unit: null, currency: ctx.account.currency_code, currency_code: ctx.account.currency_code, is_refund: false, allocated: E.round(ctx.payout.quantity, 2, "half_even"), source_ref: ctx.input.source_ref,
        shift_code: "", confirmed_by: "", account_code: ctx.account.resource_code, card_code: "", shipment_code: "", paired_code: "", closed_code: "", is_fee: false, may_be_debt: false, order_code: "", claim_code: ctx.slip.code, is_reversal: false, reverses_code: "", reversed: false, recorded_by: ctx.actor.id,
      },
      allocation: { kind: "payment", purpose: "wages", payment: ctx.payment, currency: ctx.payout.currency_code, code: ctx.input.code, amount: E.max(ctx.payout.quantity, E.dec("0.000001")), payment_code: ctx.input.code, run_code: ctx.run.code, slip_code: ctx.slip.code, happened_at: E.orElse(ctx.input.occurred_at, ctx.now), released: false, recorded_by: ctx.actor.id, released_by: null, released_at: null },
    },
  }),
})

export const paySlipAtTill = Norn.action(business, {
  id: "pay_slip_at_till",
  pins: { payout: Payout, slip: PaySlip, run: PayRun, shift: TillShift, account: CashAccount, provider: Party, receiver: Party },
  produces: { payment: Payment, allocation: Allocation },
  input: { code: Key },
  refusal: [MissingValue, ShiftNotOpen, NotTheCashier, PayoutNotOpen, RunNotOpen, PayoutMismatch, NotTheTotal, NotEnoughMoney],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0, MissingValue),
      Norn.refuseIf(ctx.payout.status !== "promised", PayoutNotOpen),
      Norn.refuseIf((ctx.run.status !== "approved" && ctx.run.status !== "paid") || ctx.run.payment_code !== "" || ctx.slip.nothing_due || ctx.slip.settled_by !== "" || ctx.slip.dropped_code !== "", RunNotOpen),
      Norn.refuseIf(ctx.account.resource_code !== ctx.payout.account_code || !ctx.account.active || !ctx.receiver.active || ctx.provider.code !== ctx.payout.provider.code || ctx.receiver.code !== ctx.payout.receiver.code, PayoutMismatch),
      Norn.refuseIf(ctx.payout.reason !== "wages" || ctx.payout.pays_code !== ctx.slip.code || ctx.payout.provider.code !== ctx.run.employer_code || ctx.slip.run_code !== ctx.run.code || ctx.payout.receiver.code !== ctx.slip.employee_code || ctx.payout.currency_code !== ctx.slip.currency_code, NotTheTotal),
      Norn.refuseIf(Norn.declassify(ctx.payout.quantity !== ctx.slip.net, "business.pay", "payout_is_net"), NotTheTotal),
      Norn.refuseIf(ctx.shift.status !== "open", ShiftNotOpen),
      Norn.refuseIf(ctx.shift.cashier !== ctx.actor.id, NotTheCashier),
      Norn.refuseIf(ctx.shift.account_code !== ctx.payout.account_code, PayoutMismatch),
      Norn.refuseIf(Norn.declassify(ctx.shift.expected < ctx.payout.quantity, "business.blind_count", "till_has_enough"), NotEnoughMoney),
    ],
    write: {
      payout: { status: "fulfilled", payment_code: ctx.input.code },
      slip: { settled_by: ctx.input.code },
      run: { open_slips: E.max(ctx.run.open_slips - 1, 0) },
      shift: { expected: E.max(E.round(ctx.shift.expected - ctx.payout.quantity, 2, "half_even"), noPay) },
      payment: {
        provider: ctx.provider, receiver: ctx.receiver, resource: ctx.account, code: ctx.input.code, action: "transfer_ownership", incoming: false, method: "cash", occurred_at: ctx.now,
        quantity: ctx.payout.quantity, unit: null, currency: ctx.account.currency_code, currency_code: ctx.account.currency_code, is_refund: false, allocated: E.round(ctx.payout.quantity, 2, "half_even"), source_ref: ctx.input.code,
        shift_code: ctx.shift.code, confirmed_by: "", account_code: ctx.account.resource_code, card_code: "", shipment_code: "", paired_code: "", closed_code: "", is_fee: false, may_be_debt: false, order_code: "", claim_code: ctx.slip.code, is_reversal: false, reverses_code: "", reversed: false, recorded_by: ctx.actor.id,
      },
      allocation: { kind: "payment", purpose: "wages", payment: ctx.payment, currency: ctx.payout.currency_code, code: ctx.input.code, amount: E.max(ctx.payout.quantity, E.dec("0.000001")), payment_code: ctx.input.code, run_code: ctx.run.code, slip_code: ctx.slip.code, happened_at: ctx.now, released: false, recorded_by: ctx.actor.id, released_by: null, released_at: null },
    },
  }),
})

export const undoSlipPayment = Norn.action(business, {
  id: "undo_slip_payment",
  pins: { allocation: Allocation, payment: Payment, slip: PaySlip, run: PayRun, account: CashAccount, provider: Party, receiver: Party },
  produces: { reversal: Payment },
  input: { code: Key, source_ref: T.text({ maxBytes: 160 }) },
  refusal: [BankConfirmed, MissingValue, Inactive, RunNotOpen, NotTheTotal, WrongParties, ShiftOpen, TooMuchMoney],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(ctx.payment.confirmed_by !== "", BankConfirmed),
      Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0 || E.len(E.trim(ctx.input.source_ref)) === 0, MissingValue),
      Norn.refuseIf(!ctx.account.active, Inactive),
      Norn.refuseIf((ctx.run.status !== "approved" && ctx.run.status !== "paid") || ctx.allocation.run_code !== ctx.run.code, RunNotOpen),
      Norn.refuseIf(ctx.allocation.released || ctx.allocation.purpose !== "wages" || ctx.allocation.payment_code !== ctx.payment.code || ctx.allocation.slip_code !== ctx.slip.code || ctx.slip.run_code !== ctx.run.code || ctx.slip.settled_by !== ctx.payment.code || ctx.payment.paired_code !== "", NotTheTotal),
      Norn.refuseIf(ctx.account.resource_code !== ctx.payment.account_code || ctx.payment.reversed || ctx.provider.code !== ctx.payment.provider.code || ctx.receiver.code !== ctx.payment.receiver.code, WrongParties),
      Norn.refuseIf(ctx.account.kind === "till", ShiftOpen),
      Norn.refuseIf(ctx.account.quantity + ctx.payment.quantity > E.dec("1000000000.000000"), TooMuchMoney),
    ],
    write: {
      allocation: { released: true, released_by: ctx.actor.id, released_at: ctx.now },
      slip: { settled_by: "" },
      run: { open_slips: E.min(ctx.run.open_slips + 1, 100000) },
      payment: { allocated: E.dec("0.00"), reversed: true, closed_code: ctx.payment.code },
      account: { quantity: E.min(ctx.account.quantity + ctx.payment.quantity, E.dec("1000000000.000000")) },
      reversal: {
        provider: ctx.receiver, receiver: ctx.provider, resource: ctx.account, reverses: ctx.payment, code: ctx.input.code, action: "transfer_ownership", incoming: true, method: ctx.payment.method, occurred_at: ctx.now,
        quantity: ctx.payment.quantity, unit: null, currency: ctx.payment.currency, currency_code: ctx.payment.currency_code, is_refund: ctx.payment.is_refund, allocated: E.dec("0.00"), source_ref: ctx.input.source_ref,
        shift_code: "", confirmed_by: "", account_code: ctx.account.resource_code, card_code: "", shipment_code: "", paired_code: "", closed_code: "", is_fee: false, may_be_debt: false, order_code: "", claim_code: "", is_reversal: true, reverses_code: ctx.payment.code, reversed: false, recorded_by: ctx.actor.id,
      },
    },
  }),
})

export const undoSlipPaymentAtTill = Norn.action(business, {
  id: "undo_slip_payment_at_till",
  pins: { allocation: Allocation, payment: Payment, slip: PaySlip, run: PayRun, account: CashAccount, shift: TillShift, provider: Party, receiver: Party },
  produces: { reversal: Payment },
  input: { code: Key, source_ref: T.text({ maxBytes: 160 }) },
  refusal: [MissingValue, Inactive, RunNotOpen, NotTheTotal, WrongParties, ShiftNotOpen, TooMuchMoney],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0 || E.len(E.trim(ctx.input.source_ref)) === 0, MissingValue),
      Norn.refuseIf(!ctx.account.active, Inactive),
      Norn.refuseIf((ctx.run.status !== "approved" && ctx.run.status !== "paid") || ctx.allocation.run_code !== ctx.run.code, RunNotOpen),
      Norn.refuseIf(ctx.allocation.released || ctx.allocation.purpose !== "wages" || ctx.allocation.payment_code !== ctx.payment.code || ctx.allocation.slip_code !== ctx.slip.code || ctx.slip.run_code !== ctx.run.code || ctx.slip.settled_by !== ctx.payment.code || ctx.payment.paired_code !== "", NotTheTotal),
      Norn.refuseIf(ctx.account.resource_code !== ctx.payment.account_code || ctx.payment.reversed || ctx.provider.code !== ctx.payment.provider.code || ctx.receiver.code !== ctx.payment.receiver.code, WrongParties),
      Norn.refuseIf(ctx.shift.status !== "open" || ctx.shift.account_code !== ctx.payment.account_code, ShiftNotOpen),
      Norn.refuseIf(Norn.declassify(ctx.shift.expected + ctx.payment.quantity > E.dec("1000000000.00"), "business.blind_count", "till_limit"), TooMuchMoney),
    ],
    write: {
      allocation: { released: true, released_by: ctx.actor.id, released_at: ctx.now },
      slip: { settled_by: "" },
      run: { open_slips: E.min(ctx.run.open_slips + 1, 100000) },
      payment: { allocated: E.dec("0.00"), reversed: true, closed_code: ctx.payment.code },
      shift: { expected: E.min(E.round(ctx.shift.expected + ctx.payment.quantity, 2, "half_even"), E.dec("10000000000.00")) },
      reversal: {
        provider: ctx.receiver, receiver: ctx.provider, resource: ctx.account, reverses: ctx.payment, code: ctx.input.code, action: "transfer_ownership", incoming: true, method: ctx.payment.method, occurred_at: ctx.now,
        quantity: ctx.payment.quantity, unit: null, currency: ctx.payment.currency, currency_code: ctx.payment.currency_code, is_refund: ctx.payment.is_refund, allocated: E.dec("0.00"), source_ref: ctx.input.source_ref,
        shift_code: ctx.shift.code, confirmed_by: "", account_code: ctx.account.resource_code, card_code: "", shipment_code: "", paired_code: "", closed_code: "", is_fee: false, may_be_debt: false, order_code: "", claim_code: "", is_reversal: true, reverses_code: ctx.payment.code, reversed: false, recorded_by: ctx.actor.id,
      },
    },
  }),
})

export const undoRunPayment = Norn.action(business, {
  id: "undo_run_payment",
  pins: { allocation: Allocation, payment: Payment, run: PayRun, account: CashAccount, provider: Party, receiver: Party },
  produces: { reversal: Payment },
  input: { code: Key, source_ref: T.text({ maxBytes: 160 }) },
  refusal: [BankConfirmed, MissingValue, Inactive, RunNotOpen, NotTheTotal, WrongParties, ShiftOpen, TooMuchMoney],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(ctx.payment.confirmed_by !== "", BankConfirmed),
      Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0 || E.len(E.trim(ctx.input.source_ref)) === 0, MissingValue),
      Norn.refuseIf(!ctx.account.active, Inactive),
      Norn.refuseIf((ctx.run.status !== "approved" && ctx.run.status !== "paid") || ctx.allocation.run_code !== ctx.run.code, RunNotOpen),
      Norn.refuseIf(ctx.allocation.released || ctx.allocation.purpose !== "wages" || ctx.allocation.payment_code !== ctx.payment.code || ctx.allocation.slip_code !== "" || ctx.run.payment_code !== ctx.payment.code, NotTheTotal),
      Norn.refuseIf(ctx.account.resource_code !== ctx.payment.account_code || ctx.payment.reversed || ctx.provider.code !== ctx.payment.provider.code || ctx.receiver.code !== ctx.payment.receiver.code, WrongParties),
      Norn.refuseIf(ctx.account.kind === "till", ShiftOpen),
      Norn.refuseIf(ctx.account.quantity + ctx.payment.quantity > E.dec("1000000000.000000"), TooMuchMoney),
    ],
    write: {
      allocation: { released: true, released_by: ctx.actor.id, released_at: ctx.now },
      run: { open_slips: E.max(ctx.run.slips - ctx.run.empty_slips, 0), payment_code: "" },
      payment: { allocated: E.dec("0.00"), reversed: true, closed_code: ctx.payment.code },
      account: { quantity: E.min(ctx.account.quantity + ctx.payment.quantity, E.dec("1000000000.000000")) },
      reversal: {
        provider: ctx.receiver, receiver: ctx.provider, resource: ctx.account, reverses: ctx.payment, code: ctx.input.code, action: "transfer_ownership", incoming: true, method: ctx.payment.method, occurred_at: ctx.now,
        quantity: ctx.payment.quantity, unit: null, currency: ctx.payment.currency, currency_code: ctx.payment.currency_code, is_refund: ctx.payment.is_refund, allocated: E.dec("0.00"), source_ref: ctx.input.source_ref,
        shift_code: "", confirmed_by: "", account_code: ctx.account.resource_code, card_code: "", shipment_code: "", paired_code: "", closed_code: "", is_fee: false, may_be_debt: false, order_code: "", claim_code: "", is_reversal: true, reverses_code: ctx.payment.code, reversed: false, recorded_by: ctx.actor.id,
      },
    },
  }),
})
export const closeEmptySlip = Norn.action(business, {
  id: "close_empty_slip",
  pins: { slip: PaySlip, run: PayRun },
  refusal: [RunNotOpen, NotTheTotal],
  decide: ctx => ({
    refuse: [Norn.refuseIf((ctx.run.status !== "approved" && ctx.run.status !== "paid") || ctx.run.payment_code !== "" || ctx.slip.nothing_due || ctx.slip.settled_by !== "" || ctx.slip.dropped_code !== "", RunNotOpen), Norn.refuseIf(Norn.declassify(ctx.slip.net !== noPay, "business.pay", "nothing_to_pay"), NotTheTotal)],
    write: { slip: { nothing_due: true }, run: { open_slips: E.max(ctx.run.open_slips - 1, 0), empty_slips: E.min(ctx.run.empty_slips + 1, 100000) } },
  }),
})
export const finishRun = Norn.action(business, {
  id: "finish_run",
  pins: { run: PayRun },
  refusal: [RunNotOpen],
  decide: ctx => ({
    refuse: [Norn.refuseIf(ctx.run.status !== "approved", RunNotOpen), Norn.refuseIf(ctx.run.open_slips > 0, RunNotOpen)],
    write: { run: { status: "paid" } },
  }),
})
export const statePay = Norn.action(business, {
  id: "state_pay",
  pins: { run: PayRun, period: Period },
  produces: { value: BookValue },
  input: { part: T.enum(["gross", "tax", "insurance", "other", "employer", "advances"]), amount: T.decimal({ scale: 2, lo: "0.00", hi: "10000000000.00" }), evidence: Key },
  refusal: [MissingValue, PeriodClosed, RunNotOpen, NotTheTotal],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(E.len(E.trim(ctx.input.evidence)) === 0 || (ctx.input.part !== "gross" && ctx.input.amount === noPay), MissingValue),
      Norn.refuseIf(ctx.run.period.closed, PeriodClosed),
      Norn.refuseIf(ctx.run.status !== "approved" && ctx.run.status !== "paid", RunNotOpen),
      Norn.refuseIf(Norn.declassify(ctx.input.amount !== E.if(ctx.input.part === "gross", ctx.run.total_gross, E.if(ctx.input.part === "tax", ctx.run.total_tax, E.if(ctx.input.part === "insurance", ctx.run.total_insurance,
        E.if(ctx.input.part === "other", ctx.run.total_other, E.if(ctx.input.part === "advances", ctx.run.total_advances, ctx.run.total_employer))))), "business.pay", "stated_is_total"), NotTheTotal),
    ],
    write: { period: { pay_open: ctx.input.part === "gross" ? E.max(ctx.period.pay_open - 1, 0) : ctx.period.pay_open }, run: { touched: true }, value: {
      observation_id: ctx.run.code, source_system: "pay", source_record: ctx.run.code, occurred_at: ctx.run.period.starts_at, observed_at: ctx.now, observable_property: "pay_total",
      payload_digest: ctx.input.evidence, amount: E.round(ctx.input.amount, 6, "half_even"), currency_code: ctx.run.currency_code, stated_by: ctx.actor.id, owner_code: ctx.run.employer_code, item_code: "",
      provider_code: ctx.run.employer_code, receiver_code: ctx.run.employer_code, action: "consume", is_reversal: false, reverses_code: "", event: E.if(ctx.input.part === "gross", "pay_earned", E.if(ctx.input.part === "tax", "pay_tax", E.if(ctx.input.part === "insurance", "pay_insurance",
        E.if(ctx.input.part === "other", "pay_other_withheld", E.if(ctx.input.part === "advances", "advance_taken_back", "employer_insurance"))))),
    } },
  }),
})
