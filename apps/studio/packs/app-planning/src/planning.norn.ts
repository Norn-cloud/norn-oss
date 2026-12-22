import { E, Norn, T } from "@norn/authoring/v2"

export const planning = Norn.domain({
  namespace: "planning",
  version: "1.0.0",
  scope: ["org", "environment"],
  access: "planning.planning_reader",
  timezone: "UTC",
})

export const planningReader = Norn.access(planning, { id: "planning_reader", roles: ["planning_viewer", "planning_planner", "planning_approver", "planning_recorder"] })

const PlanningAmount = T.decimal({ scale: 2, lo: "0.00", hi: "1000000000.00", currencySource: { property: "currency" }, additivity: { kind: "additive" } })
const Change = T.int({ lo: -10000, hi: 10000 })
const PlanName = T.text({ maxBytes: 64 })
const Key = T.text({ maxBytes: 48 })
const Order = T.int({ lo: 0, hi: 1000 })
const Steps = T.list(T.int({ lo: 0, hi: 1024 }), { maxLen: 11 })
const epoch = E.date("1970-01-01")

export const PlanLine = Norn.object(planning, {
  name: "PlanLine",
  implements: ["core.Process"],
  properties: {
    line: Key, label: T.text({ maxBytes: 64 }), position: Order, income: T.bool(), month: T.date(), currency: T.currency(),
    budget: PlanningAmount, closed: T.bool(), actual: PlanningAmount,
  },
  unique: [["line", "month"]],
  invariants: {
    open_months_have_no_actual: row => row.closed || row.actual === E.dec("0.00"),
    month_is_a_first_day: row => E.eq(E.dateAddMonths(epoch, E.fold(E.list(Steps, [1024, 512, 256, 128, 64, 32, 16, 8, 4, 2, 1]), E.int(0), (found, step) =>
      E.if(E.le(E.dateAddMonths(epoch, found + step, "clamp"), row.month), found + step, found)), "clamp"), row.month),
  },
})

export const PlanVersion = Norn.object(planning, {
  name: "PlanVersion",
  implements: ["core.Process"],
  properties: {
    name: PlanName, position: Order, stage: T.text({ maxBytes: 16 }), locked: T.bool(),
    changed_by: T.text({ maxBytes: 256 }), changed_at: T.instant(),
  },
  unique: [["name"]],
  invariants: {
    known_stage: row => row.stage === "draft" || row.stage === "sent" || row.stage === "approved",
    sent_plans_are_locked: row => row.stage === "draft" || row.locked,
  },
})

export const PlanAssumption = Norn.object(planning, {
  name: "PlanAssumption",
  implements: ["core.Process"],
  properties: {
    version: PlanName, line: Key, currency: T.currency(), base: PlanningAmount, change: Change, low: Change, high: Change, forecast: PlanningAmount,
  },
  unique: [["version", "line"]],
  invariants: {
    change_in_range: row => row.low <= row.change && row.change <= row.high,
    forecast_is_calculated: row =>
      (row.forecast * 10000 - row.base * (row.change + 10000)) * 2 <= E.dec("100.00") &&
      (row.base * (row.change + 10000) - row.forecast * 10000) * 2 < E.dec("100.00"),
  },
})

export const PlanNote = Norn.object(planning, {
  name: "PlanNote",
  implements: ["core.Process"],
  properties: { version: PlanName, text: T.text({ maxBytes: 600 }), by: T.text({ maxBytes: 256 }), at: T.instant() },
})

export const PlanLocked = Norn.refusal(planning, { code: "plan_locked", status: "conflict" })
export const WrongStage = Norn.refusal(planning, { code: "wrong_stage", status: "conflict" })
export const OutOfRange = Norn.refusal(planning, { code: "out_of_range", status: "precondition" })
export const WrongForecast = Norn.refusal(planning, { code: "wrong_forecast", status: "conflict" })
export const SamePerson = Norn.refusal(planning, { code: "same_person", status: "permission" })
export const EmptyNote = Norn.refusal(planning, { code: "empty_note", status: "invalid" })
export const OtherPlan = Norn.refusal(planning, { code: "other_plan", status: "invalid" })
export const NoName = Norn.refusal(planning, { code: "name_missing", status: "invalid" })
export const MonthNotOver = Norn.refusal(planning, { code: "month_not_over", status: "precondition" })

const planners = "planning.planning_operations"

export const openLine = Norn.action(planning, {
  id: "open_line",
  access: planners,
  produces: { row: PlanLine },
  input: {
    line: PlanLine.properties.line, label: PlanLine.properties.label, position: PlanLine.properties.position, income: PlanLine.properties.income,
    month: PlanLine.properties.month, currency: PlanLine.properties.currency, budget: PlanLine.properties.budget, closed: PlanLine.properties.closed, actual: PlanLine.properties.actual,
  },
  refusal: [NoName, MonthNotOver],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(E.len(E.trim(ctx.input.line)) === 0 || E.len(E.trim(ctx.input.label)) === 0, NoName),
      Norn.refuseIf(ctx.input.closed && E.gt(E.dateAddMonths(ctx.input.month, 1, "clamp"), ctx.today), MonthNotOver),
    ],
    write: { row: {
      line: ctx.input.line, label: ctx.input.label, position: ctx.input.position, income: ctx.input.income, month: ctx.input.month,
      currency: ctx.input.currency, budget: ctx.input.budget, closed: ctx.input.closed, actual: ctx.input.actual,
    } },
  }),
})

export const openVersion = Norn.action(planning, {
  id: "open_version",
  access: planners,
  produces: { plan: PlanVersion },
  input: { name: PlanVersion.properties.name, position: PlanVersion.properties.position },
  refusal: [NoName],
  decide: ctx => ({
    refuse: [Norn.refuseIf(E.len(E.trim(ctx.input.name)) === 0, NoName)],
    write: { plan: { name: ctx.input.name, position: ctx.input.position, stage: "draft", locked: false, changed_by: ctx.actor.id, changed_at: ctx.now } },
  }),
})

export const openAssumption = Norn.action(planning, {
  id: "open_assumption",
  access: planners,
  pins: { plan: PlanVersion },
  produces: { assumption: PlanAssumption },
  input: {
    line: Key, currency: T.currency(), base: PlanAssumption.properties.base, low: Change, high: Change, change: Change, forecast: PlanAssumption.properties.forecast,
  },
  refusal: [NoName, PlanLocked],
  decide: ctx => ({
    refuse: [Norn.refuseIf(E.len(E.trim(ctx.input.line)) === 0, NoName), Norn.refuseIf(ctx.plan.locked, PlanLocked)],
    write: { assumption: {
      version: ctx.plan.name, line: ctx.input.line, currency: ctx.input.currency, base: ctx.input.base, low: ctx.input.low, high: ctx.input.high,
      change: ctx.input.change, forecast: ctx.input.forecast,
    } },
  }),
})

export const setAssumption = Norn.action(planning, {
  id: "set_assumption",
  access: planners,
  pins: { assumption: PlanAssumption, plan: PlanVersion },
  input: { change: Change, forecast: PlanAssumption.properties.forecast },
  refusal: [PlanLocked, OtherPlan, OutOfRange, WrongForecast],
  decide: ctx => ({
    refuse: [
      Norn.refuseIf(ctx.plan.locked, PlanLocked),
      Norn.refuseIf(ctx.assumption.version !== ctx.plan.name, OtherPlan),
      Norn.refuseIf(ctx.input.change < ctx.assumption.low || ctx.input.change > ctx.assumption.high, OutOfRange),
      Norn.refuseIf((ctx.input.forecast * 10000 - ctx.assumption.base * (ctx.input.change + 10000)) * 2 > E.dec("100.00") ||
        (ctx.assumption.base * (ctx.input.change + 10000) - ctx.input.forecast * 10000) * 2 >= E.dec("100.00"), WrongForecast),
    ],
    write: {
      assumption: { change: ctx.input.change, forecast: ctx.input.forecast },
      plan: { changed_by: ctx.actor.id, changed_at: ctx.now },
    },
  }),
})

export const lockPlan = Norn.action(planning, {
  id: "lock_plan",
  access: planners,
  pins: { plan: PlanVersion },
  refusal: [WrongStage],
  decide: ctx => ({
    refuse: [Norn.refuseIf(ctx.plan.stage !== "draft" || ctx.plan.locked, WrongStage)],
    write: { plan: { locked: true, changed_at: ctx.now } },
  }),
})

export const unlockPlan = Norn.action(planning, {
  id: "unlock_plan",
  access: planners,
  pins: { plan: PlanVersion },
  refusal: [WrongStage],
  decide: ctx => ({
    refuse: [Norn.refuseIf(ctx.plan.stage !== "draft" || !ctx.plan.locked, WrongStage)],
    write: { plan: { locked: false, changed_at: ctx.now } },
  }),
})

export const sendPlan = Norn.action(planning, {
  id: "send_plan",
  access: planners,
  pins: { plan: PlanVersion },
  refusal: [WrongStage],
  decide: ctx => ({
    refuse: [Norn.refuseIf(ctx.plan.stage !== "draft", WrongStage)],
    write: { plan: { stage: "sent", locked: true, changed_by: ctx.actor.id, changed_at: ctx.now } },
  }),
})

export const approvePlan = Norn.action(planning, {
  id: "approve_plan",
  access: "planning.approvals",
  pins: { plan: PlanVersion },
  refusal: [WrongStage, SamePerson],
  decide: ctx => ({
    refuse: [Norn.refuseIf(ctx.plan.stage !== "sent", WrongStage), Norn.refuseIf(ctx.plan.changed_by === ctx.actor.id, SamePerson)],
    write: { plan: { stage: "approved", changed_at: ctx.now } },
  }),
})

export const returnPlan = Norn.action(planning, {
  id: "return_plan",
  access: "planning.approvals",
  pins: { plan: PlanVersion },
  refusal: [WrongStage],
  decide: ctx => ({
    refuse: [Norn.refuseIf(ctx.plan.stage !== "sent", WrongStage)],
    write: { plan: { stage: "draft", locked: false, changed_at: ctx.now } },
  }),
})

export const addNote = Norn.action(planning, {
  id: "add_note",
  access: "planning.notes",
  pins: { plan: PlanVersion },
  produces: { note: PlanNote },
  input: { text: PlanNote.properties.text },
  refusal: [EmptyNote],
  decide: ctx => ({
    refuse: [Norn.refuseIf(E.eq(E.len(E.trim(ctx.input.text)), 0), EmptyNote)],
    write: { note: { version: ctx.plan.name, text: ctx.input.text, by: ctx.actor.id, at: ctx.now } },
  }),
})

export const planningOperations = Norn.access(planning, {
  id: "planning_operations",
  grants: { planning_planner: [setAssumption, lockPlan, unlockPlan, sendPlan], planning_recorder: [openLine, openVersion, openAssumption] },
})
export const approvals = Norn.access(planning, { id: "approvals", grants: { planning_approver: [approvePlan, returnPlan] } })
export const notes = Norn.access(planning, { id: "notes", grants: { planning_planner: [addNote], planning_approver: [addNote] } })
