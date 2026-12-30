import { E, Norn, T } from "@norn/authoring/v2"
import { Actor, business, Code, Inactive, Key, MissingValue, Name, pay } from "./base.ts"
import { BookValue, Period } from "./books.ts"
import { Payment } from "./cash.ts"
import { Debt } from "./debts.ts"
import { Allocation } from "./invoices.ts"
import { Party, Place } from "./parties.ts"

const noPay = E.dec("0.00")
const mostPay = E.dec("10000000000.00")
const Wage = T.decimal({
  scale: 2, lo: "0.00", hi: "10000000000.00",
  currencySource: { property: "currency_code" }, additivity: { kind: "additive" },
})
const PlainWage = T.decimal({ scale: 2, lo: "0.00", hi: "10000000000.00" })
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
    end_reason: T.text({ maxBytes: 240 }),
    leave_left: Days,
    clocked_until: T.instant(),
  },
  links: { employer: T.link(Party, "one"), employee: T.link(Party, "one"), place: T.link(Place, "one") },
  unique: [["code"], ["employer_code", "employee_code", "ended_code"]],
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
      place_code: ctx.place.code, reports_to: ctx.input.reports_to, starts_on: ctx.input.starts_on, ends_on: null, ended_code: "", end_reason: "", leave_left: ctx.input.leave_days, clocked_until: ctx.input.starts_at,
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

export const endEmployment = Norn.action(business, {
  id: "end_employment",
  pins: { employment: Employment },
  input: { ends_on: T.date(), reason: T.text({ maxBytes: 240 }) },
  refusal: [MissingValue, NotEmployed],
  decide: ctx => ({
    refuse: [Norn.refuseIf(E.len(E.trim(ctx.input.reason)) === 0, MissingValue), Norn.refuseIf(ctx.employment.ended_code !== "" || ctx.input.ends_on < ctx.employment.starts_on, NotEmployed)],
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
    proposed_by: Actor,
    approved_by: T.option(Actor),
  },
  links: { employment: T.link(Employment, "one") },
  unique: [["code"], ["employment_code", "closed_code"]],
  lifecycle: { states: ["proposed", "in_use", "ended", "rejected"], initial: "proposed", endings: { ended: "completed", rejected: "cancelled" } },
})

export const RateDecided = Norn.refusal(business, { code: "rate_decided", status: "conflict", message: "This pay rate is not in a state that allows this." })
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
      currency_code: ctx.input.currency, starts_on: ctx.input.starts_on, ends_on: null, closed_code: ctx.input.code, proposed_by: ctx.actor.id, approved_by: null, status: "proposed",
    } },
  }),
})
export const approvePay = Norn.action(business, {
  id: "approve_pay",
  pins: { rate: PayRate },
  refusal: [RateDecided],
  decide: ctx => ({
    refuse: [Norn.refuseIf(ctx.rate.status !== "proposed", RateDecided)],
    write: { rate: { status: "in_use", closed_code: "", approved_by: ctx.actor.id } },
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
  pins: { rate: PayRate },
  input: { ends_on: T.date() },
  refusal: [RateDecided],
  decide: ctx => ({
    refuse: [Norn.refuseIf(ctx.rate.status !== "in_use", RateDecided), Norn.refuseIf(ctx.input.ends_on < ctx.rate.starts_on, RateDecided)],
    write: { rate: { status: "ended", ends_on: ctx.input.ends_on, closed_code: ctx.rate.code } },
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
  },
  links: { employment: T.link(Employment, "one") },
  unique: [["code"]],
  lifecycle: { states: ["requested", "approved", "rejected", "withdrawn"], initial: "requested", endings: { approved: "completed", rejected: "cancelled", withdrawn: "cancelled" } },
})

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
      days: ctx.input.days, requested_by: ctx.actor.id, decided_by: null, note: ctx.input.note, status: "requested",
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
      leave: { status: "approved", decided_by: ctx.actor.id },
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
    starts_at: T.named("core.time.instant", T.instant()),
    ends_at: T.named("core.time.instant", T.instant()),
    timezone: T.named("core.time.iana_timezone", T.text({ maxBytes: 64 })),
    minutes: T.int({ lo: 1, hi: 1440 }),
    break_minutes: T.int({ lo: 0, hi: 1440 }),
    decision: T.enum(["waiting", "accepted", "refused"]),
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
  input: { code: Key, work_code: Key, starts_at: T.instant(), ends_at: T.instant(), timezone: T.text({ maxBytes: 64 }), minutes: TimeEntry.properties.minutes, break_minutes: TimeEntry.properties.break_minutes },
  refusal: [MissingValue, NotEmployed, TimeOverlaps],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0, MissingValue),
      Norn.refuseIf(ctx.employment.ended_code !== "", NotEmployed),
      Norn.refuseIf(ctx.input.ends_at <= ctx.input.starts_at || ctx.input.starts_at < ctx.employment.clocked_until || ctx.input.ends_at > ctx.now, TimeOverlaps),
    ],
    write: {
      employment: { clocked_until: ctx.input.ends_at },
      entry: {
        employment: ctx.employment, code: ctx.input.code, employment_code: ctx.employment.code, work_code: ctx.input.work_code, starts_at: ctx.input.starts_at, ends_at: ctx.input.ends_at, timezone: ctx.input.timezone,
        minutes: ctx.input.minutes, break_minutes: ctx.input.break_minutes, decision: "waiting", billed_code: "", entered_by: ctx.actor.id, decided_by: null,
      },
    },
  }),
})
export const acceptTime = Norn.action(business, {
  id: "accept_time",
  pins: { entry: TimeEntry },
  refusal: [TimeDecided, OwnTime],
  decide: ctx => ({
    refuse: [Norn.refuseIf(ctx.entry.decision !== "waiting", TimeDecided), Norn.refuseIf(ctx.entry.entered_by === ctx.actor.id, OwnTime)],
    write: { entry: { decision: "accepted", decided_by: ctx.actor.id } },
  }),
})
export const refuseTime = Norn.action(business, {
  id: "refuse_time",
  pins: { entry: TimeEntry, employment: Employment },
  refusal: [TimeDecided, OwnTime],
  decide: ctx => ({
    refuse: [Norn.refuseIf(ctx.entry.decision !== "waiting", TimeDecided), Norn.refuseIf(ctx.entry.entered_by === ctx.actor.id, OwnTime)],
    write: {
      entry: { decision: "refused", decided_by: ctx.actor.id },
      employment: { clocked_until: ctx.employment.clocked_until === ctx.entry.ends_at ? ctx.entry.starts_at : ctx.employment.clocked_until },
    },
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
    slips: T.int({ lo: 0, hi: 100000 }),
    total_gross: T.protected(pay, Wage),
    total_tax: T.protected(pay, Wage),
    total_insurance: T.protected(pay, Wage),
    total_other: T.protected(pay, Wage),
    total_employer: T.protected(pay, Wage),
    total_advances: T.protected(pay, Wage),
    total_net: T.protected(pay, Wage),
    currency_code: T.currency(),
    payment_code: Key,
    prepared_by: Actor,
    approved_by: T.option(Actor),
  },
  links: { employer: T.link(Party, "one"), period: T.link(Period, "one") },
  unique: [["code"], ["employer_code", "period_code", "kind", "currency_code"]],
  lifecycle: { states: ["open", "approved", "paid", "cancelled"], initial: "open", endings: { paid: "completed", cancelled: "cancelled" } },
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
    prepared_by: Actor,
  },
  links: { run: T.link(PayRun, "one"), employment: T.link(Employment, "one") },
  unique: [["code"], ["run_code", "employment_code"]],
})

export const RunNotOpen = Norn.refusal(business, { code: "run_not_open", status: "conflict", message: "This pay run is not in a state that allows this." })
export const PayWrong = Norn.refusal(business, { code: "pay_wrong", status: "invalid", message: "The agreed rate, the additions, what is withheld and the net pay do not fit together, or an extra has no note." })
export const openRun = Norn.action(business, {
  id: "open_run",
  pins: { period: Period, employer: Party },
  produces: { run: PayRun },
  input: { code: Key, kind: PayRun.properties.kind, currency: T.currency() },
  refusal: [MissingValue, RunNotOpen],
  decide: ctx => ({
    refuse: [Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0, MissingValue), Norn.refuseIf(ctx.period.closed || ctx.period.owner_code !== ctx.employer.code, RunNotOpen)],
    write: { run: {
      employer: ctx.employer, period: ctx.period, code: ctx.input.code, employer_code: ctx.employer.code, period_code: ctx.period.code, kind: ctx.input.kind, slips: 0,
      total_gross: noPay, total_tax: noPay, total_insurance: noPay, total_other: noPay, total_employer: noPay, total_advances: noPay, total_net: noPay, currency_code: ctx.input.currency, payment_code: "", prepared_by: ctx.actor.id, approved_by: null, status: "open",
    } },
  }),
})
export const addSlip = Norn.action(business, {
  id: "add_slip",
  pins: { rate: PayRate, employment: Employment, run: PayRun },
  produces: { slip: PaySlip },
  input: { code: Key, units: T.decimal({ scale: 4, lo: "0.0000", hi: "1000.0000" }), base: PlainWage, extras: PlainWage, tax: PlainWage, insurance: PlainWage, other_withheld: PlainWage, employer_insurance: PlainWage, net: PlainWage, note: PaySlip.properties.note },
  refusal: [MissingValue, RunNotOpen, NotEmployed, PayWrong],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0, MissingValue),
      Norn.refuseIf(ctx.run.status !== "open", RunNotOpen),
      Norn.refuseIf(ctx.run.slips >= 100000, RunNotOpen),
      Norn.refuseIf(ctx.employment.employer_code !== ctx.run.employer_code || ctx.rate.employment_code !== ctx.employment.code || ctx.rate.status === "proposed" || ctx.rate.status === "rejected" ||
        ctx.rate.currency_code !== ctx.run.currency_code, NotEmployed),
      Norn.refuseIf(((ctx.input.extras > noPay || ctx.input.other_withheld > noPay) && E.len(E.trim(ctx.input.note)) === 0) || ctx.input.net + ctx.input.tax + ctx.input.insurance + ctx.input.other_withheld !== ctx.input.base + ctx.input.extras || (ctx.rate.basis === "month" && ctx.input.units > E.dec("1.0000")), PayWrong),
      Norn.refuseIf(Norn.declassify(ctx.input.base !== E.round(ctx.rate.amount * ctx.input.units, 2, "half_even"), "business.pay", "base_is_rate_times_units"), PayWrong),
    ],
    write: {
      run: {
        slips: E.min(ctx.run.slips + 1, 100000), total_gross: E.min(ctx.run.total_gross + ctx.input.base + ctx.input.extras, mostPay),
        total_tax: E.min(ctx.run.total_tax + ctx.input.tax, mostPay), total_insurance: E.min(ctx.run.total_insurance + ctx.input.insurance, mostPay),
        total_other: E.min(ctx.run.total_other + ctx.input.other_withheld, mostPay), total_employer: E.min(ctx.run.total_employer + ctx.input.employer_insurance, mostPay), total_net: E.min(ctx.run.total_net + ctx.input.net, mostPay),
      },
      slip: {
        run: ctx.run, employment: ctx.employment, code: ctx.input.code, run_code: ctx.run.code, employment_code: ctx.employment.code, employee_code: ctx.employment.employee_code,
        base: ctx.input.base, extras: ctx.input.extras, tax: ctx.input.tax, insurance: ctx.input.insurance, other_withheld: ctx.input.other_withheld, employer_insurance: ctx.input.employer_insurance, note: ctx.input.note, advance_taken: noPay, net: ctx.input.net, currency_code: ctx.run.currency_code, prepared_by: ctx.actor.id,
      },
    },
  }),
})
export const takeBackAdvance = Norn.action(business, {
  id: "take_back_advance",
  pins: { slip: PaySlip, run: PayRun, debt: Debt },
  input: { amount: T.decimal({ scale: 2, lo: "0.01", hi: "10000000000.00" }) },
  refusal: [RunNotOpen, NotEmployed, PayWrong],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(ctx.run.status !== "open", RunNotOpen),
      Norn.refuseIf(ctx.debt.kind !== "salary_advance" || ctx.debt.forgiven || ctx.debt.debtor_code !== ctx.slip.employee_code || ctx.debt.creditor_code !== ctx.run.employer_code ||
        ctx.debt.currency_code !== ctx.slip.currency_code, NotEmployed),
      Norn.refuseIf(ctx.debt.settled_amount + ctx.input.amount > ctx.debt.amount, PayWrong),
      Norn.refuseIf(Norn.declassify(ctx.input.amount > ctx.slip.net, "business.pay", "advance_fits_net"), PayWrong),
    ],
    write: {
      debt: { settled_amount: ctx.debt.settled_amount + ctx.input.amount },
      slip: { advance_taken: E.min(ctx.slip.advance_taken + ctx.input.amount, mostPay), net: E.max(ctx.slip.net - ctx.input.amount, noPay) },
      run: { total_net: E.max(ctx.run.total_net - ctx.input.amount, noPay), total_advances: E.min(ctx.run.total_advances + ctx.input.amount, mostPay) },
    },
  }),
})
export const approveRun = Norn.action(business, {
  id: "approve_run",
  pins: { run: PayRun },
  refusal: [RunNotOpen],
  decide: ctx => ({
    refuse: [Norn.refuseIf(ctx.run.status !== "open", RunNotOpen), Norn.refuseIf(ctx.run.slips === 0, RunNotOpen)],
    write: { run: { status: "approved", approved_by: ctx.actor.id } },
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
export const NotTheTotal = Norn.refusal(business, { code: "not_the_total", status: "conflict", message: "This is not the total of the pay run, or the payment is already used." })
export const payRun = Norn.action(business, {
  id: "pay_run",
  pins: { run: PayRun, payment: Payment },
  produces: { allocation: Allocation },
  input: { code: Key },
  refusal: [RunNotOpen, NotTheTotal],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(ctx.run.status !== "approved", RunNotOpen),
      Norn.refuseIf(ctx.payment.incoming || ctx.payment.is_refund || ctx.payment.reversed || ctx.payment.is_reversal || ctx.payment.allocated !== noPay || ctx.payment.provider.code !== ctx.run.employer_code ||
        ctx.payment.currency_code !== ctx.run.currency_code, NotTheTotal),
      Norn.refuseIf(Norn.declassify(ctx.payment.quantity !== ctx.run.total_net, "business.pay", "payment_is_total"), NotTheTotal),
    ],
    write: {
      run: { status: "paid", payment_code: ctx.payment.code },
      payment: { allocated: E.min(E.round(ctx.payment.quantity, 2, "half_even"), mostPay) },
      allocation: { kind: "payment", purpose: "wages", payment: ctx.payment, currency: ctx.payment.currency_code, code: ctx.input.code, amount: E.max(ctx.payment.quantity, E.dec("0.000001")), released: false, recorded_by: ctx.actor.id, released_by: null },
    },
  }),
})
export const statePay = Norn.action(business, {
  id: "state_pay",
  pins: { run: PayRun },
  produces: { value: BookValue },
  input: { part: T.enum(["gross", "tax", "insurance", "other", "employer", "advances"]), amount: T.decimal({ scale: 2, lo: "0.01", hi: "10000000000.00" }), evidence: Key },
  refusal: [MissingValue, RunNotOpen, NotTheTotal],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(E.len(E.trim(ctx.input.evidence)) === 0, MissingValue),
      Norn.refuseIf(ctx.run.status !== "approved" && ctx.run.status !== "paid", RunNotOpen),
      Norn.refuseIf(Norn.declassify(ctx.input.amount !== E.if(ctx.input.part === "gross", ctx.run.total_gross, E.if(ctx.input.part === "tax", ctx.run.total_tax, E.if(ctx.input.part === "insurance", ctx.run.total_insurance,
        E.if(ctx.input.part === "other", ctx.run.total_other, E.if(ctx.input.part === "advances", ctx.run.total_advances, ctx.run.total_employer))))), "business.pay", "stated_is_total"), NotTheTotal),
    ],
    write: { value: {
      observation_id: ctx.run.code, source_system: "pay", source_record: ctx.run.code, occurred_at: ctx.now, observed_at: ctx.now, observable_property: "pay_total",
      payload_digest: ctx.input.evidence, amount: E.round(ctx.input.amount, 6, "half_even"), currency_code: ctx.run.currency_code, stated_by: ctx.actor.id, owner_code: ctx.run.employer_code, item_code: "",
      provider_code: ctx.run.employer_code, receiver_code: ctx.run.employer_code, action: "consume", is_reversal: false, event: E.if(ctx.input.part === "gross", "pay_earned", E.if(ctx.input.part === "tax", "pay_tax", E.if(ctx.input.part === "insurance", "pay_insurance",
        E.if(ctx.input.part === "other", "pay_other_withheld", E.if(ctx.input.part === "advances", "advance_taken_back", "employer_insurance"))))),
    } },
  }),
})
