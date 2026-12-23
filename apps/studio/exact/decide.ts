import * as Schema from "effect/Schema"
import { readDocument } from "../src/lib/exact.ts"
import { chartData, type ChartData } from "./chart.ts"
import { bestPlans, fitsLimits, nearestPlan, pickPlan, planChoices, planFixes, planKey, provePlan, rangeFrom, scorePlan, type PlanGoal, type PlanLimits, type PlanProblem, type PlanScore } from "./decide-plan.ts"
import { explainPlan, unexplained, type Explanation } from "./explain.ts"
import { generatedPageId, type GeneratedDecision } from "./generated-model.ts"
import { applyCapacity, capacityDecision, scopedPath } from "./installed.ts"
import { apart, localDate, localShortDate, readsRight } from "./record-model.ts"
import { currencyDigits, digest, isCurrency, minorUnits, money, type CellRow, type WorkAdapter } from "./work-items.ts"
import { currentWork, cutOff, readRows, readText, record, type Send } from "./work-session.ts"
import { decodeStrict } from "./studio-schema.ts"

export const localeText = Schema.String.check(Schema.isPattern(/^[A-Za-z]{2,3}(?:-[A-Za-z0-9]{2,8}){0,3}$/))

const goals = { "@cost": "cost", "@served": "served", "@changes": "changes" } as const satisfies Record<string, PlanGoal>
const AskSchema = Schema.Struct({
  goal: Schema.Literals(["@cost", "@served", "@changes"]),
  budget: Schema.String.check(Schema.isMaxLength(24)),
  weeks: Schema.Int.check(Schema.isBetween({ minimum: 1, maximum: 8 })),
  change: Schema.Int.check(Schema.isBetween({ minimum: 0, maximum: 60 })),
  locked: Schema.Array(Schema.String).check(Schema.isMaxLength(14)),
  chosen: Schema.String.check(Schema.isMaxLength(120)),
  why: Schema.String.check(Schema.isMaxLength(300)),
  locale: localeText,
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

export type PlanOption = {
  id: string; named: string[]; cost: string; covered: number; worst: number; changes: number; changeCost: string; current: boolean; chosen: boolean; fits: boolean
  costMore: string; costLess: string; weeksMore: number; weeksLess: number; missMore: number; missLess: number; overBudget: string; underWeeks: number
}
export type PlanDay = { id: string; day: string; date: string; current: number; units: number; most: number; low: number; mid: number; high: number; serves: number; locked: boolean }
export type PlanFixView = { kind: string; shown: string; value: string; count: number }
export type PlanBase = { state: "ready" | "unsure" | "missing"; reason: string; facts: string }
export type PlanView = {
  state: "ready" | "nofit" | "unsure" | "missing"; key: string; canApply: boolean; currency: string; weeks: number; checked: number; sets: number; until: string
  options: PlanOption[]; days: PlanDay[]; fixes: PlanFixView[]; tradeoff: ChartData; schedule: ChartData
  better: { id: string; cost: string; covered: number }[]; error: string; simple: string; inside: string; insideOf: number; narrow: boolean; wide: boolean; budgetBad: boolean
  budgetLow: number; budgetHigh: number; budgetStep: number; budgetAt: number; reach: number; counts: number[]; why: Explanation
}
export type PlanCheck = { status: string; key: string; proof: string }
export type PlanResult = { status: string; receipt: string; code: string; message: string; attempt: string }

const unlimited = 4294967295
const blank = (): Pick<PlanView, "tradeoff" | "schedule"> => ({
  tradeoff: chartData({ kind: "scatter", series: [], axes: [{ label: "", format: { style: "number" } }, { label: "", format: { style: "number" } }], points: [] }),
  schedule: chartData({ kind: "range", format: { style: "number" }, series: [], points: [] }),
})
const without = (state: PlanView["state"], more: Partial<PlanView> = {}): PlanView => ({
  state, key: "", canApply: false, currency: "", weeks: 0, checked: 0, sets: 0, until: "", options: [], days: [], fixes: [], better: [], error: "", simple: "", inside: "", insideOf: 0, narrow: false, wide: false,
  budgetBad: false, budgetLow: 0, budgetHigh: 1, budgetStep: 1, budgetAt: 1, reach: 0, counts: [], why: unexplained(), ...blank(), ...more,
})

export class Missing extends Error {}

const whole = (value: unknown) => {
  if (!Number.isSafeInteger(value) || Number(value) < 0 || Number(value) > 65535) throw Error("Invalid schedule number")
  return Number(value)
}
const dated = (day: number) => new Date(day * 86400000).toISOString().slice(0, 10)
const dayNumber = (date: string) => Date.parse(date + "T00:00:00Z") / 86400000
const perStep = (total: number, count: number) => count ? (total / count).toFixed(1) : ""

function readCost(row: CellRow, key: string, currency: string) {
  const value = minorUnits(row.values[key], currency)
  if (value === undefined || value < 0n || value > BigInt(unlimited)) throw Error("Invalid rate")
  return Number(value)
}

export async function openWork(send: Send, adapters: readonly WorkAdapter[], pin: string, locale: string) {
  const active = await currentWork(send, adapters, pin, { locale })
  const query = "orgId=" + encodeURIComponent(active.org) + "&environmentId=" + encodeURIComponent(active.env)
  const request: Send = (path, init) => send("/api/host" + scopedPath(path, query), {
    ...init, cache: "no-store", credentials: "same-origin", redirect: "error",
    headers: { ...init.headers, "x-norn-session": active.session, "x-norn-revision": active.revision } })
  const get = async (path: string) => readText(await request(path, {}), Error("Read unavailable"))
  return { active, send, request, get }
}

export type OpenWork = Awaited<ReturnType<typeof openWork>>

export async function refusalText(open: OpenWork, adapters: readonly WorkAdapter[], object: string, code: string, locale: string) {
  const worded = await currentWork(open.send, adapters, open.active.pin, { locale, page: generatedPageId(object) }).catch(() => open.active)
  return (await Promise.all(worded.installed.map(adapter => adapter.refusalMessage?.(code, locale)))).find(Boolean) ?? ""
}

function planOf(open: OpenWork, page: string) {
  const decision = open.active.decisions.find(item => item.id === page)
  if (!decision) throw Error("Plan unavailable")
  return { ...open, decision }
}

const openPlan = async (send: Send, adapters: readonly WorkAdapter[], page: string, pin: string, locale: string) => planOf(await openWork(send, adapters, pin, locale), page)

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
  return { through: Number(through), schedule, currency, rate: rate.id, perUnit: whole(rate.values[decision.rates.perUnit]),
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

const Basis = Schema.Struct({
  facts: Schema.Struct({ through: Schema.Int, currency: Schema.String, rate: Schema.String, perUnit: Count, unitCost: Count, changeCost: Count,
    schedule: Schema.Array(Schema.Struct({ id: Schema.String, date: Schema.String, units: Count, most: Count })) }),
  forecast: Schema.Struct({ paths: Schema.Array(Row), p10: Row, p50: Row, p90: Row, validation: Schema.Struct(Errors), byStep: Schema.Array(Schema.Struct(Errors)) }),
  pages: Schema.Struct({ days: Schema.String, rates: Schema.String, visits: Schema.String }),
  canApply: Schema.Boolean,
})
type Basis = typeof Basis.Type
const readBasis = (text: string): Basis => decodeStrict(Basis, JSON.parse(text))
const shortMoney = (value: number, currency: string) => money(value, currency).replace(/\.0+$/, "")
const shapeOf = ({ paths, p10, p50, p90, validation, byStep }: Forecast) => ({ paths, p10, p50, p90, validation, byStep })

function prepare({ facts, forecast }: Basis, ask: Ask) {
  const current = facts.schedule.map(day => day.units), locked = facts.schedule.map(day => ask.locked.includes(day.id))
  const entered = ask.budget.trim() ? minorUnits(ask.budget.trim().replaceAll(",", ""), facts.currency) : BigInt(unlimited)
  const budgetBad = entered === undefined || entered < 0n
  const limits: PlanLimits = { maxCost: budgetBad || entered > BigInt(unlimited) ? unlimited : Number(entered), minCovered: Math.min(ask.weeks, forecast.paths.length) }
  const problem: PlanProblem = { paths: forecast.paths, current, most: facts.schedule.map(day => day.most), locked, perUnit: facts.perUnit,
    unitCost: facts.unitCost, changeCost: facts.changeCost, maxChange: ask.change }
  const plans = planChoices(problem), allowed = bestPlans(plans, limits)
  const chosen = allowed.find(plan => planKey(plan.units) === ask.chosen) ?? pickPlan(allowed, goals[ask.goal])
  return { problem, limits, locked, plans, allowed, chosen, budgetBad, key: JSON.stringify([ask.budget.trim(), ask.weeks, ask.change, locked, ask.goal, chosen ? planKey(chosen.units) : ""]) }
}
type Prepared = ReturnType<typeof prepare>

async function openBasis(open: Awaited<ReturnType<typeof openPlan>>) {
  const { decision, request, active } = open, pageOf = (object: string) => active.pages.find(item => item.source === object)?.id ?? ""
  const facts = await planFacts(open)
  const answer = await decide(request, decision, goalFor(decision, facts, facts.schedule.map(() => false), { maxCost: unlimited, minCovered: 0 }, [facts.schedule.map(day => day.units)]))
  if (!answer.forecast) throw new Missing("history")
  return { unsure: answer.forecast.blocker === "unqualified_forecast", basis: { facts, forecast: shapeOf(answer.forecast), pages: { days: pageOf(decision.plan.object), rates: pageOf(decision.rates.object), visits: pageOf(decision.population) }, canApply: decision.canApply } }
}

async function verify(open: Awaited<ReturnType<typeof openPlan>>, basis: Basis, ask: Ask) {
  const { decision, request } = open
  const facts = await planFacts(open)
  if (JSON.stringify(readBasis(JSON.stringify({ ...basis, facts }))) !== JSON.stringify(basis)) return
  const made = prepare(basis, ask)
  if (!made.chosen) return
  const goal = goalFor(decision, facts, made.locked, made.limits, made.plans.map(plan => plan.units))
  const answer = await decide(request, decision, goal)
  if (!answer.forecast || answer.forecast.blocker || JSON.stringify(readBasis(JSON.stringify({ ...basis, forecast: shapeOf(answer.forecast) }))) !== JSON.stringify(basis)) return
  const { frontier } = answer.forecast
  const agreed = frontier.length === made.allowed.length && frontier.every(item => {
    const plan = made.plans[item.index]!
    return made.allowed.includes(plan) && plan.cost === item.cost && plan.changes === item.changes && plan.uncovered === item.uncovered && plan.worst === item.worstShortfall && plan.covered === item.coveredPaths
  })
  if (!agreed) throw Error("The plan does not match its check")
  return { chosen: made.chosen, index: made.plans.indexOf(made.chosen), key: made.key, goal, proof: answer.certificateId }
}

function planDays({ facts, forecast }: Basis, units: readonly number[], spread: number, ask: Ask): PlanDay[] {
  const weekday = new Intl.DateTimeFormat(ask.locale, { weekday: "short", timeZone: "UTC" })
  return facts.schedule.map((day, step) => ({ id: day.id, day: weekday.format(new Date(day.date + "T00:00:00Z")), date: localDate(day.date, ask.locale), current: day.units, units: units[step]!,
    most: day.most, low: Math.max(0, forecast.p50[step]! - spread), mid: forecast.p50[step]!, high: forecast.p50[step]! + spread, serves: units[step]! * facts.perUnit, locked: ask.locked.includes(day.id) }))
}

function scheduleChart(days: readonly PlanDay[]) {
  return chartData({ kind: "range", format: { style: "number" },
    series: [{ id: "expected", label: "Expected visits", tone: "violet" }, { id: "plan", label: "This plan can serve", tone: "indigo", shape: "line" }],
    points: days.map(day => ({ id: day.id, label: day.day, values: [day.mid, day.serves], low: day.low, high: day.high })) })
}

function tradeoffChart(basis: Basis, made: Prepared, chosen: PlanScore, current: PlanScore, name: (plan: PlanScore) => string) {
  const { currency } = basis.facts, scale = 10 ** currencyDigits(currency)
  const front = made.plans.filter(plan => !made.plans.some(other => other.cost <= plan.cost && other.covered >= plan.covered && (other.cost < plan.cost || other.covered > plan.covered)))
  const spots = new Map<string, PlanScore>()
  for (const plan of new Set([...front, ...made.allowed, current, chosen])) {
    const spot = plan.cost + ":" + plan.covered
    if (!spots.has(spot) || plan === chosen || (plan === current && spots.get(spot) !== chosen)) spots.set(spot, plan)
  }
  return chartData({ kind: "scatter",
    series: [{ id: "fits", label: "Fits your limits", tone: "indigo" }, { id: "breaks", label: "Breaks a limit", tone: "neutral", hollow: true, shape: "square" }, { id: "now", label: "Current schedule", tone: "violet", shape: "diamond" }],
    axes: [{ label: "Cost this week", format: { style: "currency", currency, digits: 0 } }, { label: "Past weeks fully served", format: { style: "number" }, whole: true }],
    points: [...spots.values()].map(plan => ({ id: planKey(plan.units), label: name(plan), series: plan === current ? "now" : fitsLimits(plan, made.limits) ? "fits" : "breaks",
      at: [plan.cost / scale, plan.covered] as const, shown: [shortMoney(plan.cost, currency), plan.covered + " / " + made.problem.paths.length] as const, picked: plan === chosen })) })
}

function budgetScale(basis: Basis, made: Prepared) {
  const scale = 10 ** currencyDigits(basis.facts.currency)
  const costs = planChoices({ ...made.problem, maxChange: 60, locked: made.locked.map(() => false) }).map(plan => plan.cost / scale)
  const low = Math.min(...costs), high = Math.max(...costs), budgetStep = 10 ** Math.max(0, Math.floor(Math.log10(Math.max(1, high))) - 2)
  const budgetLow = Math.floor(low / budgetStep) * budgetStep, budgetHigh = Math.max(budgetLow + budgetStep, Math.ceil(high / budgetStep) * budgetStep)
  return { budgetLow, budgetHigh, budgetStep, budgetAt: Math.min(budgetHigh, Math.max(budgetLow, Math.round(made.limits.maxCost / scale))) }
}

export function previewPlan(text: string, raw: unknown): PlanView {
  const ask = decodeStrict(AskSchema, raw)
  if (!text) return without("missing")
  const basis = readBasis(text), made = prepare(basis, ask), { facts, forecast } = basis, { validation } = forecast, weeks = forecast.paths.length, range = rangeFrom(forecast.paths)
  const now = facts.schedule.map(day => day.units), nowKey = planKey(now)
  const current = made.plans.find(plan => planKey(plan.units) === nowKey) ?? scorePlan(made.problem, now)
  const chosen = made.chosen ?? nearestPlan(made.plans, made.limits) ?? current
  const proof = made.chosen && provePlan(made.problem, goals[ask.goal], made.limits, made.chosen)
  const best = made.chosen ? (Object.keys(goals) as (keyof typeof goals)[]).map(goal => [goal, pickPlan(made.allowed, goals[goal])!] as const) : []
  const cash = (value: number) => value > 0 ? apart(shortMoney(value, facts.currency), ask.locale) : ""
  const option = (plan: PlanScore): PlanOption => ({ id: planKey(plan.units), named: best.filter(([, item]) => item === plan).map(([goal]) => goal), cost: apart(shortMoney(plan.cost, facts.currency), ask.locale),
    covered: plan.covered, worst: plan.worst, changes: plan.changes, changeCost: cash(plan.changes * facts.changeCost), current: planKey(plan.units) === nowKey, chosen: plan === chosen, fits: fitsLimits(plan, made.limits),
    costMore: cash(plan.cost - current.cost), costLess: cash(current.cost - plan.cost), weeksMore: Math.max(0, plan.covered - current.covered), weeksLess: Math.max(0, current.covered - plan.covered),
    missMore: Math.max(0, plan.worst - current.worst), missLess: Math.max(0, current.worst - plan.worst),
    overBudget: cash(plan.cost - made.limits.maxCost), underWeeks: Math.max(0, made.limits.minCovered - plan.covered) })
  const more = made.chosen && pickPlan(made.allowed, "served")
  const listed = [...new Set([...best.map(([, plan]) => plan), chosen])].filter(plan => planKey(plan.units) !== nowKey).sort((a, b) => a.cost - b.cost)
  const days = planDays(basis, chosen.units, range.spread, ask), dayName = days.map(day => day.day)
  const reach = facts.schedule.reduce((top, day) => Math.max(top, day.units, day.most - day.units), 1)
  const plain = (value: number) => shortMoney(value, facts.currency).replace(/^[^\d]+/, "").replaceAll(",", "")
  return {
    state: made.chosen ? "ready" : "nofit", key: made.key, canApply: basis.canApply, currency: facts.currency, weeks, checked: made.plans.length, sets: proof?.gap === 0 ? proof.sets : 0,
    until: localDate(dated(facts.through), ask.locale), budgetBad: made.budgetBad, ...budgetScale(basis, made), reach, counts: Array.from({ length: Math.max(weeks, reach) + 1 }, (_, i) => i),
    error: perStep(validation.absoluteError, validation.predictions), simple: perStep(validation.seasonalNaiveError, validation.predictions),
    inside: range.tested ? Math.round(range.inside * 100 / range.tested) + "%" : "", insideOf: range.tested, narrow: range.inside * 10 < range.tested * 8, wide: range.tested >= 20 && range.inside * 10 >= range.tested * 9,
    better: more && more.covered > chosen.covered && (more.cost - chosen.cost) * 10 <= chosen.cost ? [{ id: planKey(more.units), cost: cash(more.cost - chosen.cost), covered: more.covered }] : [],
    options: [option(current), ...listed.map(option)], days,
    fixes: made.chosen ? [] : planFixes(made.problem, made.limits, reach).map(fix => ({ kind: fix.kind, count: fix.value,
      shown: fix.kind === "budget" ? apart(shortMoney(fix.value, facts.currency), ask.locale) : String(fix.value), value: fix.kind === "budget" ? plain(fix.value) : String(fix.value) })),
    tradeoff: tradeoffChart(basis, made, chosen, current, plan => plan.units.map((units, day) => dayName[day] + " " + units).join(readsRight(ask.locale) ? "، " : ", ")), schedule: scheduleChart(days),
    why: ask.why === "" ? unexplained() : explainPlan({ pick: ask.why, problem: made.problem, plan: chosen, current, through: facts.through, days, byStep: forecast.byStep, held: range.byStep, pages: basis.pages, rate: facts.rate, goal: goals[ask.goal], proof,
      cash: value => apart(shortMoney(value, facts.currency), ask.locale), dateName: day => localDate(dated(day), ask.locale),
      shortDate: day => localShortDate(dated(day), ask.locale), average: perStep }),
  }
}

export async function basisOf(open: OpenWork, page: string): Promise<PlanBase> {
  const { unsure, basis } = await openBasis(planOf(open, page))
  return { state: unsure ? "unsure" : "ready", reason: "", facts: JSON.stringify(basis) }
}

export async function checkPlan(send: Send, adapters: readonly WorkAdapter[], page: string, pin: string, text: string, raw: unknown): Promise<PlanCheck> {
  if (!text) return { status: "waiting", key: "", proof: "" }
  const ask = decodeStrict(AskSchema, raw), basis = readBasis(text), made = prepare(basis, ask)
  if (!made.chosen) return { status: "nofit", key: made.key, proof: "" }
  const found = await verify(await openPlan(send, adapters, page, pin, ask.locale), basis, ask).catch(error => { if (error instanceof Missing) return; throw error })
  return found ? { status: "checked", key: found.key, proof: found.proof } : { status: "moved", key: made.key, proof: "" }
}

const moved = /^(?:Workspace changed|Application unavailable|Page duty is no longer assigned)$/
export const halted = (error: unknown) => {
  const message = error instanceof Error ? error.message : ""
  return cutOff(error) ? "offline" : message === "Session expired" ? "expired" : error instanceof Missing || moved.test(message) ? "stale" : "failed"
}


export async function applyPlan(send: Send, adapters: readonly WorkAdapter[], page: string, pin: string, text: string, raw: unknown, proof: string, earlier: string): Promise<PlanResult> {
  const answered = (status: string, more: Partial<PlanResult> = {}): PlanResult => earlier && (status === "stale" || status === "failed") ? answered("unknown", { ...more, attempt: earlier }) : ({ status, receipt: "", code: "", message: "", attempt: "", ...more })
  const attempt = earlier || crypto.randomUUID()
  const ask = decodeStrict(AskSchema, raw)
  let started = false
  try {
    const open = await openPlan(send, adapters, page, pin, ask.locale)
    if (!open.decision.canApply) return answered("denied")
    const found = await verify(open, readBasis(text), ask).catch(error => { if (error instanceof Missing) return; throw error })
    if (!found || found.proof !== proof || planKey(found.chosen.units) !== ask.chosen) return answered("stale")
    const { decision } = open, { chosen, index, goal } = found
    const token = await digest([attempt, proof, index, decision.action, goal.target.ids])
    const submit: Send = (path, init) => { started = true; return open.request(path, init) }
    const result = await applyCapacity(submit, decision.action, goal.target.ids, { [decision.input]: chosen.units[0]! }, token,
      { viewId: decision.view, certificateId: proof, goal, index })
    if (result.kind === "committed") return answered("confirmed", { receipt: result.receipt })
    if (result.kind === "unknown") return answered("unknown", { attempt })
    if (/snapshot_moved|decision\.stale/.test(result.code)) return answered("stale")
    if (result.code === "action.permission_denied" || result.code.startsWith("authz.")) return answered("denied")
    const refusal = await refusalText(open, adapters, decision.plan.object, result.code, ask.locale)
    return answered("refused", { code: result.code, message: refusal || result.message || result.explanation })
  } catch (error) {
    return answered(started ? "unknown" : halted(error), { attempt: started ? attempt : earlier })
  }
}
