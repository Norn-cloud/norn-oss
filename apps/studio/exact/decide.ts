import * as Schema from "effect/Schema"
import { readDocument } from "../src/lib/exact.ts"
import { chartData, type ChartData } from "./chart.ts"
import { fitsLimits, pickPlan, planChoices, planFixes, planKey, scorePlan, type PlanGoal, type PlanLimits, type PlanProblem, type PlanScore } from "./decide-plan.ts"
import type { GeneratedDecision } from "./generated-model.ts"
import { applyCapacity, capacityDecision, scopedPath } from "./installed.ts"
import { localDate } from "./record-model.ts"
import { currencyDigits, digest, isCurrency, minorUnits, money, type CellRow, type WorkAdapter } from "./work-items.ts"
import { currentWork, readRows, record, type Send } from "./work-session.ts"
import { decodeStrict } from "./studio-schema.ts"

const AskSchema = Schema.Struct({
  goal: Schema.Literals(["cost", "served", "changes"]),
  budget: Schema.String.check(Schema.isMaxLength(24)),
  weeks: Schema.Int.check(Schema.isBetween({ minimum: 0, maximum: 8 })),
  change: Schema.Int.check(Schema.isBetween({ minimum: 0, maximum: 60 })),
  locked: Schema.Array(Schema.String).check(Schema.isMaxLength(14)),
  chosen: Schema.String.check(Schema.isMaxLength(120)),
  locale: Schema.String.check(Schema.isPattern(/^[A-Za-z]{2,3}(?:-[A-Za-z0-9]{2,8}){0,3}$/)),
})
type Ask = typeof AskSchema.Type

const Count = Schema.Int.check(Schema.isGreaterThanOrEqualTo(0))
const Row = Schema.Array(Count)
const Errors = { predictions: Count, absoluteError: Count, seasonalNaiveError: Count, insideP10P90: Count }
const readAnswer = Schema.decodeUnknownSync(Schema.Struct({
  certificateId: Schema.String.check(Schema.isPattern(/^[0-9a-f]{64}$/)),
  viewId: Schema.String, population: Schema.String,
  blocker: Schema.NullOr(Schema.String),
  forecast: Schema.NullOr(Schema.Struct({
    through: Schema.Int, paths: Schema.Array(Row), p10: Row, p50: Row, p90: Row,
    validation: Schema.Struct(Errors), byStep: Schema.Array(Schema.Struct(Errors)),
    frontier: Schema.Array(Schema.Struct({ index: Count, cost: Count, changes: Count, uncovered: Count, worstShortfall: Count, coveredPaths: Count })),
    blocker: Schema.NullOr(Schema.Literals(["unqualified_forecast", "no_feasible_plan"])),
  })),
}))
type Answer = ReturnType<typeof readAnswer>
type Forecast = NonNullable<Answer["forecast"]>

export type PlanOption = { id: string; named: string[]; cost: string; covered: number; worst: number; uncovered: number; changes: number; shifts: number; current: boolean; chosen: boolean; fits: boolean }
export type PlanDay = { id: string; day: string; date: string; current: number; units: number; most: number; low: number; mid: number; high: number; serves: number; locked: boolean }
export type PlanFixView = { kind: string; shown: string; value: string; count: number }
export type PlanView = {
  state: "ready" | "nofit" | "unsure" | "missing"
  reason: string; proof: string; canApply: boolean; currency: string; weeks: number; checked: number; until: string
  options: PlanOption[]; days: PlanDay[]; fixes: PlanFixView[]; tradeoff: ChartData; schedule: ChartData
  error: string; simple: string; inside: string; perPerson: number; budgetBad: boolean
}
export type PlanResult = { status: string; receipt: string; code: string; message: string }

const unlimited = 4294967295
const blank = (): Pick<PlanView, "tradeoff" | "schedule"> => ({
  tradeoff: chartData({ kind: "scatter", series: [], axes: [{ label: "", format: { style: "number" } }, { label: "", format: { style: "number" } }], points: [] }),
  schedule: chartData({ kind: "range", format: { style: "number" }, series: [], points: [] }),
})
const without = (state: PlanView["state"], reason: string, more: Partial<PlanView> = {}): PlanView => ({
  state, reason, proof: "", canApply: false, currency: "", weeks: 0, checked: 0, until: "", options: [], days: [], fixes: [], error: "", simple: "", inside: "",
  perPerson: 0, budgetBad: false, ...blank(), ...more,
})

class Missing extends Error {}

const whole = (value: unknown) => {
  if (!Number.isSafeInteger(value) || Number(value) < 0 || Number(value) > 65535) throw Error("Invalid schedule number")
  return Number(value)
}
const dayNumber = (date: string) => Date.parse(date + "T00:00:00Z") / 86400000
const perStep = (total: number, count: number) => count ? (total / count).toFixed(1) : ""

function readCost(row: CellRow, key: string, currency: string) {
  const value = minorUnits(row.values[key], currency)
  if (value === undefined || value < 0n || value > BigInt(unlimited)) throw Error("Invalid rate")
  return Number(value)
}

async function openPlan(send: Send, adapters: readonly WorkAdapter[], page: string, pin: string, locale: string) {
  const active = await currentWork(send, adapters, pin, { locale })
  const decision = active.decisions.find(item => item.id === page)
  if (!decision) throw Error("Plan unavailable")
  const query = "orgId=" + encodeURIComponent(active.org) + "&environmentId=" + encodeURIComponent(active.env)
  const request: Send = (path, init) => send("/api/host" + scopedPath(path, query), {
    ...init, cache: "no-store", credentials: "same-origin", redirect: "error",
    headers: { ...init.headers, "x-norn-session": active.session, "x-norn-revision": active.revision } })
  const get = async (path: string) => {
    const response = await request(path, {})
    if (!response.ok) throw Error("Read unavailable")
    return response.text()
  }
  return { active, decision, request, get }
}

async function planFacts(open: Awaited<ReturnType<typeof openPlan>>) {
  const { decision, get, active } = open
  const scope = active.org + "/" + active.env
  const [days, rates, counted] = await Promise.all([readRows(get, scope, decision.plan.object), readRows(get, scope, decision.rates.object),
    get("/v1/views/" + decision.view + "?limit=1").then(raw => readDocument<unknown>(raw, "live").document)])
  if (days.incomplete || rates.incomplete) throw new Missing("hidden")
  if (rates.rows.length !== 1) throw new Missing("rate")
  if (!record(counted) || counted.viewId !== decision.view || !Array.isArray(counted.rows)) throw Error("Invalid history")
  const newest: unknown = counted.rows[0]
  if (!record(newest)) throw new Missing("history")
  const through = newest[decision.period]
  if (!Number.isSafeInteger(through)) throw Error("Invalid history")
  const byDay = new Map(days.rows.map(row => [row.values[decision.plan.period], row]))
  const steps = Array.from({ length: decision.horizon }, (_, step) => byDay.get(Number(through) + 1 + step))
  if (steps.some(row => !row)) throw new Missing("days")
  const schedule = (steps as CellRow[]).map(row => {
    const date = String(row.values[decision.plan.date])
    if (!/^\d{4}-\d\d-\d\d$/.test(date) || dayNumber(date) !== row.values[decision.plan.period]) throw new Missing("dates")
    return { id: row.id, date, units: whole(row.values[decision.plan.units]), most: whole(row.values[decision.plan.most]) }
  })
  const rate = rates.rows[0]!, currency = rate.values[decision.rates.currency]
  if (!isCurrency(currency)) throw Error("Invalid rate")
  return { through: Number(through), schedule, currency, perUnit: whole(rate.values[decision.rates.perUnit]),
    unitCost: readCost(rate, decision.rates.unitCost, currency), changeCost: readCost(rate, decision.rates.changeCost, currency) }
}
type Facts = Awaited<ReturnType<typeof planFacts>>

function goalFor(decision: GeneratedDecision, facts: Facts, locked: readonly boolean[], limits: PlanLimits, alternatives: readonly (readonly number[])[]) {
  return {
    target: { actionId: decision.action, ids: { [decision.binding]: facts.schedule[0]!.id }, input: decision.input },
    advance: false, recourse: [], population: decision.population, period: decision.period, count: decision.count, through: facts.through,
    horizon: decision.horizon, historyBlocks: decision.history, maxMae: facts.perUnit, minCoverageBps: Math.ceil(limits.minCovered * 10000 / decision.history),
    capacityPerUnit: facts.perUnit, unitCost: facts.unitCost, changeCost: facts.changeCost, maxCost: limits.maxCost,
    current: facts.schedule.map(day => day.units), committed: facts.schedule.map((day, step) => locked[step] ? day.units : null), alternatives,
  }
}

async function decide(send: Send, decision: GeneratedDecision, goal: ReturnType<typeof goalFor>) {
  const raw = await capacityDecision(send, decision.view, goal)
  if (record(raw) && raw.refusal !== undefined) throw Error("Planning is unavailable")
  const answer = readAnswer(raw)
  if (answer.viewId !== decision.view || answer.population !== decision.population) throw Error("Unexpected plan")
  const { forecast } = answer
  if (forecast && (forecast.through !== goal.through || forecast.byStep.length !== goal.horizon ||
      [forecast.p10, forecast.p50, forecast.p90, ...forecast.paths].some(row => row.length !== goal.horizon) ||
      forecast.frontier.some(item => item.index >= goal.alternatives.length))) throw Error("Unexpected plan")
  return answer
}

async function solve(open: Awaited<ReturnType<typeof openPlan>>, ask: Ask) {
  const { decision, request } = open
  const facts = await planFacts(open)
  const locked = facts.schedule.map(day => ask.locked.includes(day.id))
  const current = facts.schedule.map(day => day.units)
  const first = await decide(request, decision, goalFor(decision, facts, locked, { maxCost: unlimited, minCovered: 0 }, [current]))
  if (!first.forecast) throw new Missing("history")
  if (first.forecast.blocker === "unqualified_forecast") return { kind: "unsure" as const, facts, forecast: first.forecast }
  const entered = ask.budget.trim() ? minorUnits(ask.budget.trim().replaceAll(",", ""), facts.currency) : BigInt(unlimited)
  const budgetBad = entered === undefined || entered < 0n || entered > BigInt(unlimited)
  const limits: PlanLimits = { maxCost: budgetBad ? unlimited : Number(entered), minCovered: Math.min(ask.weeks, decision.history) }
  const problem: PlanProblem = { paths: first.forecast.paths, current, most: facts.schedule.map(day => day.most), locked, perUnit: facts.perUnit,
    unitCost: facts.unitCost, changeCost: facts.changeCost, maxChange: ask.change }
  const plans = planChoices(problem)
  const goal = goalFor(decision, facts, locked, limits, plans.map(plan => plan.units))
  const answer = await decide(request, decision, goal)
  if (!answer.forecast) throw new Missing("history")
  const allowed = answer.forecast.frontier.map(item => {
    const plan = plans[item.index]!
    if (plan.cost !== item.cost || plan.changes !== item.changes || plan.uncovered !== item.uncovered || plan.worst !== item.worstShortfall || plan.covered !== item.coveredPaths)
      throw Error("The plan does not match its check")
    return { ...plan, index: item.index }
  })
  return { kind: "solved" as const, facts, forecast: answer.forecast, limits, problem, plans, goal, allowed, budgetBad, certificateId: answer.certificateId }
}
type Solved = Extract<Awaited<ReturnType<typeof solve>>, { kind: "solved" }>

const chosenOf = (solved: Solved, ask: Ask) => solved.allowed.find(plan => planKey(plan.units) === ask.chosen) ?? pickPlan(solved.allowed, ask.goal)

function planDays(facts: Facts, forecast: Forecast, units: readonly number[], ask: Ask): PlanDay[] {
  const weekday = new Intl.DateTimeFormat(ask.locale, { weekday: "short", timeZone: "UTC" })
  return facts.schedule.map((day, step) => ({ id: day.id, day: weekday.format(new Date(day.date + "T00:00:00Z")), date: localDate(day.date, ask.locale), current: day.units, units: units[step]!,
    most: day.most, low: forecast.p10[step]!, mid: forecast.p50[step]!, high: forecast.p90[step]!, serves: units[step]! * facts.perUnit, locked: ask.locked.includes(day.id) }))
}

function scheduleChart(days: readonly PlanDay[]) {
  return chartData({ kind: "range", format: { style: "number" },
    series: [{ id: "expected", label: "Expected visits", tone: "sky" }, { id: "plan", label: "Visits this plan can serve", tone: "indigo" }],
    points: days.map(day => ({ id: day.id, label: day.day, values: [day.mid, day.serves], low: day.low, high: day.high })) })
}

function tradeoffChart(solved: Solved, chosen: PlanScore, current: PlanScore, name: (plan: PlanScore) => string) {
  const scale = 10 ** currencyDigits(solved.facts.currency)
  const front = solved.plans.filter(plan => !solved.plans.some(other => other.cost <= plan.cost && other.covered >= plan.covered && (other.cost < plan.cost || other.covered > plan.covered)))
  const shown = new Map([...front, ...solved.allowed, current, chosen].map(plan => [planKey(plan.units), plan]))
  const spots = new Map<string, PlanScore>()
  for (const plan of shown.values()) {
    const spot = plan.cost + ":" + plan.covered
    if (!spots.has(spot) || plan === chosen || (plan === current && spots.get(spot) !== chosen)) spots.set(spot, plan)
  }
  const kept = new Set(solved.allowed.map(plan => planKey(plan.units)))
  return chartData({ kind: "scatter",
    series: [{ id: "fits", label: "Fits your limits", tone: "indigo" }, { id: "breaks", label: "Breaks a limit", tone: "remainder" }, { id: "now", label: "Current schedule", tone: "amber" }],
    axes: [{ label: "Cost of the week", format: { style: "currency", currency: solved.facts.currency, digits: 0 } }, { label: "Past weeks fully served", format: { style: "number" }, whole: true }],
    points: [...spots.values()].map(plan => ({ id: planKey(plan.units), label: name(plan), series: plan === current ? "now" : kept.has(planKey(plan.units)) ? "fits" : "breaks",
      at: [plan.cost / scale, plan.covered] as const, shown: [money(plan.cost, solved.facts.currency), plan.covered + " / " + solved.problem.paths.length] as const, picked: plan === chosen })) })
}

function presented(open: Awaited<ReturnType<typeof openPlan>>, solved: Awaited<ReturnType<typeof solve>>, ask: Ask): PlanView {
  const { decision } = open, { facts, forecast } = solved
  const { validation } = forecast
  const common = { currency: facts.currency, weeks: decision.history, perPerson: facts.perUnit, until: localDate(new Date(facts.through * 86400000).toISOString().slice(0, 10), ask.locale),
    error: perStep(validation.absoluteError, validation.predictions), simple: perStep(validation.seasonalNaiveError, validation.predictions),
    inside: validation.predictions ? Math.round(validation.insideP10P90 * 100 / validation.predictions) + "%" : "" }
  if (solved.kind === "unsure") return without("unsure", "", common)
  const now = facts.schedule.map(day => day.units)
  const current = solved.plans.find(plan => planKey(plan.units) === planKey(now)) ?? scorePlan(solved.problem, now)
  const chosen = chosenOf(solved, ask)
  if (!chosen) return without("nofit", "", { ...common, checked: solved.plans.length, budgetBad: solved.budgetBad,
    fixes: planFixes(solved.problem, solved.limits, 60).map(fix => ({ kind: fix.kind, shown: fix.kind === "budget" ? money(fix.value, facts.currency) : String(fix.value),
      count: fix.value, value: fix.kind === "budget" ? money(fix.value, facts.currency).replace(/^[^\d]+/, "").replaceAll(",", "") : String(fix.value) })) })
  const best = (["cost", "served", "changes"] as const satisfies readonly PlanGoal[]).map(goal => [goal, pickPlan(solved.allowed, goal)!] as const)
  const listed = [...new Map([...best.map(([, plan]) => plan), chosen].map(plan => [planKey(plan.units), plan])).values()]
  const named = (plan: PlanScore) => best.filter(([, item]) => planKey(item.units) === planKey(plan.units)).map(([goal]) => goal)
  const option = (plan: PlanScore): PlanOption => ({ id: planKey(plan.units), named: named(plan), cost: money(plan.cost, facts.currency), covered: plan.covered, worst: plan.worst,
    uncovered: plan.uncovered, changes: plan.changes, shifts: plan.units.reduce((sum, unit) => sum + unit, 0), current: planKey(plan.units) === planKey(now),
    chosen: planKey(plan.units) === planKey(chosen.units), fits: fitsLimits(plan, solved.limits) })
  const options = [option(current), ...listed.filter(plan => planKey(plan.units) !== planKey(now)).sort((a, b) => a.cost - b.cost).map(option)]
  const days = planDays(facts, forecast, chosen.units, ask)
  return { ...without("ready", "", common), proof: solved.certificateId, canApply: decision.canApply, checked: solved.plans.length, budgetBad: solved.budgetBad, options, days,
    tradeoff: tradeoffChart(solved, chosen, current, plan => plan.units.join(" ")), schedule: scheduleChart(days) }
}

export async function loadPlan(send: Send, adapters: readonly WorkAdapter[], page: string, pin: string, raw: unknown): Promise<PlanView> {
  const ask = decodeStrict(AskSchema, raw)
  const open = await openPlan(send, adapters, page, pin, ask.locale)
  try {
    return presented(open, await solve(open, ask), ask)
  } catch (error) {
    if (error instanceof Missing) return without("missing", error.message)
    throw error
  }
}

const answered = (status: string, more: Partial<PlanResult> = {}): PlanResult => ({ status, receipt: "", code: "", message: "", ...more })

export async function applyPlan(send: Send, adapters: readonly WorkAdapter[], page: string, pin: string, raw: unknown, proof: string): Promise<PlanResult> {
  const ask = decodeStrict(AskSchema, raw)
  let started = false
  try {
    const open = await openPlan(send, adapters, page, pin, ask.locale)
    if (!open.decision.canApply) return answered("denied")
    const solved = await solve(open, ask).catch(error => { if (error instanceof Missing) return null; throw error })
    if (!solved || solved.kind === "unsure" || solved.certificateId !== proof) return answered("stale")
    const chosen = chosenOf(solved, ask)
    if (!chosen || planKey(chosen.units) !== ask.chosen) return answered("stale")
    const { decision } = open
    const token = await digest([proof, chosen.index, decision.action, solved.goal.target.ids])
    const submit: Send = (path, init) => { started = true; return open.request(path, init) }
    const result = await applyCapacity(submit, decision.action, solved.goal.target.ids, { [decision.input]: chosen.units[0]! }, token,
      { viewId: decision.view, certificateId: proof, goal: solved.goal, index: chosen.index })
    if (result.kind === "committed") return answered("confirmed", { receipt: result.receipt })
    if (result.kind === "unknown") return answered("unknown")
    if (/snapshot_moved|decision\.stale/.test(result.code)) return answered("stale")
    if (result.code === "action.permission_denied" || result.code.startsWith("authz.")) return answered("denied")
    const refusal = open.active.installed.map(adapter => adapter.refusalMessage?.(result.code)).find(Boolean)
    return answered("refused", { code: result.code, message: refusal ?? (result.message || result.explanation) })
  } catch {
    return answered(started ? "unknown" : "failed")
  }
}
