import type { BudgetLine, LineForecast } from "./budget-plan.ts"
import type { PlanGoal, PlanProblem, PlanProof, PlanScore } from "./decide-plan.ts"
import { chartData, type ChartData } from "./chart.ts"

export type ExplainRow = { id: string; label: string; value: string; note: string; tone: "good" | "bad" | ""; pick: string; page: string; record: string; count: number }
export type ExplainHow = { kind: "days" | "plan" | "months" | ""; from: string; to: string; weeks: number; sets: number; goal: PlanGoal | ""; gap: string; proved: boolean }
export type Explanation = {
  state: "ready" | "none"; kind: string; label: string; when: string; value: string; exact: string; basis: "actual" | "estimate" | "mixed" | ""
  other: string; gap: string; side: number; tone: "good" | "bad" | ""; closed: number; open: number
  trend: ChartData; low: string; high: string; percent: string; error: string; simple: string; tested: number; held: number
  parts: ExplainRow[]; total: string; records: ExplainRow[]; more: number; page: string; how: ExplainHow
}
type Tone = ExplainRow["tone"]

const unasked: ExplainHow = { kind: "", from: "", to: "", weeks: 0, sets: 0, goal: "", gap: "", proved: false }
const beside = (chart: ChartData): ChartData => ({ ...chart, everyWide: chart.everyNarrow, everyMid: chart.everyNarrow })
const quiet = chartData({ kind: "line", format: { style: "number" }, series: [], points: [] })
export const unexplained = (more: Partial<Explanation> = {}): Explanation => ({
  state: "none", kind: "", label: "", when: "", value: "", exact: "", basis: "", other: "", gap: "", side: 0, tone: "", closed: 0, open: 0, trend: quiet, low: "", high: "", percent: "",
  error: "", simple: "", tested: 0, held: 0, parts: [], total: "", records: [], more: 0, page: "", how: unasked, ...more,
})
const entry = (id: string, label: string, value: string, more: Partial<ExplainRow> = {}): ExplainRow => ({ id, label, value, note: "", tone: "", pick: "", page: "", record: "", count: 0, ...more })
const size = (value: bigint) => value < 0n ? -value : value
const side = (value: bigint) => value > 0n ? 1 : value < 0n ? -1 : 0
const toneOf = (value: bigint): Tone => value > 0n ? "good" : value < 0n ? "bad" : ""

export type PastMisses = { budget: bigint; before: bigint; tested: number }
export const leastTested = 4

export function pastMisses(months: LineForecast["months"]): PastMisses | undefined {
  const closed = months.filter(month => month.actual !== null).map(month => ({ actual: month.actual!, budget: month.budget }))
  const tested = closed.length - 1
  if (tested < leastTested) return undefined
  const sum = (miss: (at: number) => bigint) => closed.reduce((all, _, at) => at === 0 ? all : all + size(miss(at)), 0n)
  const mean = (total: bigint) => (total * 2n + BigInt(tested)) / (BigInt(tested) * 2n)
  return { budget: mean(sum(at => closed[at]!.actual - closed[at]!.budget)), before: mean(sum(at => closed[at]!.actual - closed[at - 1]!.actual)), tested }
}

export type BudgetExplainInput = {
  pick: { line: string; month: string }
  lines: readonly BudgetLine[]; forecasts: readonly LineForecast[]; result: LineForecast
  records: readonly { line: string; month: string; id: string }[]
  assumptions: readonly { line: string; id: string; shown: string }[]
  pages: { lines: string; assumptions: string }
  chart: (item: LineForecast, at: number) => ChartData
  cash: (value: bigint) => string; exact: (value: bigint) => string; monthName: (month: string, long: boolean) => string
}

export const recordLimit = 12

export function explainBudget(input: BudgetExplainInput): Explanation {
  const { pick, lines, forecasts, result, cash, monthName, pages } = input
  const at = lines.findIndex(line => line.line === pick.line), item = pick.line === "" ? result : forecasts[at]
  if (!item) return unexplained()
  const month = pick.month === "" ? undefined : item.months.find(entry => entry.month === pick.month)
  if (pick.month !== "" && !month) return unexplained()
  const helps = (line: BudgetLine | undefined) => !line || line.income ? 1n : -1n
  const own = lines[at], closed = item.months.filter(entry => entry.actual !== null)
  const value = month ? month.actual ?? month.forecast! : item.year, budget = month ? month.budget : item.budget, gap = value - budget
  const signed = (amount: bigint) => (amount > 0n ? "+" : "−") + cash(size(amount))
  const amounts: { id: string; label: string; amount: bigint; good: bigint; pick: string; note: string; count: number }[] = pick.line === ""
    ? lines.map((line, i) => {
        const cell = forecasts[i]!.months.find(entry => entry.month === pick.month)
        const effect = (month ? (cell!.actual ?? cell!.forecast!) - cell!.budget : forecasts[i]!.year - forecasts[i]!.budget) * helps(line)
        return { id: line.line, label: line.label, amount: effect, good: effect, pick: line.line, note: "", count: 0 }
      })
    : month ? [] : [
        ...closed.map(entry => ({ id: entry.month, label: monthName(entry.month, true), amount: entry.actual! - entry.budget, good: (entry.actual! - entry.budget) * helps(own), pick: entry.month, note: "", count: 0 })),
        { id: "@ahead", label: "", amount: item.year - item.soFar - (item.budget - item.passed), good: (item.year - item.soFar - (item.budget - item.passed)) * helps(own), pick: "",
          note: input.assumptions.find(entry => entry.line === pick.line)?.shown ?? "", count: item.months.length - closed.length },
      ]
  const parts = amounts.filter(part => part.amount !== 0n).sort((a, b) => size(a.amount) === size(b.amount) ? 0 : size(a.amount) < size(b.amount) ? 1 : -1)
  if (amounts.length && parts.reduce((sum, part) => sum + part.amount, 0n) !== gap) throw Error("The parts do not add up to the difference")
  const past = pastMisses(item.months)
  const scope = lines.flatMap((line, i) => pick.line !== "" && line.line !== pick.line ? [] : forecasts[i]!.months.filter(entry => pick.month === "" || entry.month === pick.month).map(entry => ({ line, entry })))
  const shown = scope.length > recordLimit ? [] : scope
  const drafts = month?.actual !== null && month ? [] : input.assumptions.filter(entry => pick.line === "" || entry.line === pick.line)
  return {
    state: "ready", kind: pick.line === "" ? month ? "result-month" : "result" : month ? "line-month" : "line", label: own?.label ?? "", when: month ? monthName(month.month, true) : "",
    value: cash(value), exact: input.exact(value), basis: month ? month.actual === null ? "estimate" : "actual" : closed.length === item.months.length ? "actual" : closed.length === 0 ? "estimate" : "mixed",
    other: cash(budget), gap: cash(size(gap)), side: side(gap), tone: toneOf(gap * helps(own)), closed: closed.length, open: item.months.length - closed.length,
    trend: beside(input.chart(item, month ? item.months.indexOf(month) : -1)), low: "", high: "", percent: pick.line === "" ? "" : input.assumptions.find(entry => entry.line === pick.line)?.shown ?? "",
    error: past ? cash(past.budget) : "", simple: past ? cash(past.before) : "", tested: past?.tested ?? 0, held: 0,
    parts: parts.map(part => entry(part.id, part.label, signed(part.amount), { note: part.note, tone: toneOf(part.good), pick: part.pick, count: part.count })), total: gap === 0n ? "" : signed(gap),
    records: [
      ...shown.map(({ line, entry: cell }) => entry(line.line + "/" + cell.month, pick.line === "" ? line.label : monthName(cell.month, true), cell.actual === null ? "" : cash(cell.actual),
        { note: cash(cell.budget), page: pages.lines, record: pages.lines ? input.records.find(row => row.line === line.line && row.month === cell.month)?.id ?? "" : "" })),
      ...(shown.length ? drafts.map(draft => entry("@" + draft.line, pick.line === "" ? lines.find(line => line.line === draft.line)!.label : "", draft.shown, { page: pages.assumptions, record: pages.assumptions ? draft.id : "", note: "@assumption" })) : []),
    ],
    more: shown.length ? 0 : scope.length, page: pages.lines,
    how: closed.length === item.months.length || (month && month.actual !== null) ? unasked : { ...unasked, kind: "months", from: monthName(item.months[0]!.month, true), to: monthName(item.months.at(-1)!.month, true) },
  }
}

export type PlanExplainInput = {
  pick: string; problem: PlanProblem; plan: PlanScore; current: PlanScore; through: number
  days: readonly { id: string; day: string; low: number; mid: number; high: number }[]
  byStep: readonly { predictions: number; absoluteError: number; seasonalNaiveError: number }[]
  held: readonly { tested: number; inside: number }[]
  pages: { days: string; rates: string; visits: string }; rate: string; goal: PlanGoal; proof: PlanProof | undefined
  cash: (value: number) => string; dateName: (day: number) => string; shortDate: (day: number) => string; average: (total: number, count: number) => string
}

const missed = (path: readonly number[], units: readonly number[], perUnit: number) => path.reduce((sum, visits, step) => sum + Math.max(0, visits - units[step]! * perUnit), 0)

export function explainPlan(input: PlanExplainInput): Explanation {
  const { pick, problem, plan, current, through, days, pages, cash } = input
  const weeks = problem.paths.length, length = days.length, dayAt = (week: number, step: number) => through - (weeks - week) * length + step + 1
  const seen = { from: input.dateName(dayAt(0, 0)), to: input.dateName(through), weeks }
  const { goal, proof } = input
  const how: ExplainHow = proof ? { ...unasked, ...seen, kind: "plan", sets: proof.sets, goal, gap: goal === "cost" ? cash(proof.gap) : String(proof.gap), proved: proof.gap === 0 } : unasked
  const step = days.findIndex(day => day.id === pick)
  if (step >= 0) {
    const day = days[step]!, counts = problem.paths.map(path => path[step]!), last = counts[weeks - 1], errors = input.byStep[step], held = input.held[step], gap = last === undefined ? 0 : day.mid - last
    return unexplained({
      state: "ready", kind: "day", label: day.day, when: input.dateName(through + step + 1), value: String(day.mid), basis: "estimate", low: String(day.low), high: String(day.high),
      other: last === undefined ? "" : String(last), gap: String(Math.abs(gap)), side: Math.sign(gap),
      error: errors?.predictions ? input.average(errors.absoluteError, errors.predictions) : "", simple: errors?.predictions ? input.average(errors.seasonalNaiveError, errors.predictions) : "", tested: errors?.predictions ?? 0, percent: held?.tested ? Math.round(held.inside * 100 / held.tested) + "%" : "", held: held?.tested ?? 0,
      trend: beside(chartData({ kind: "line", format: { style: "number" }, totals: false, series: [{ id: "visits", label: "Visits", tone: "indigo" }, { id: "expected", label: "Expected visits", tone: "violet", hollow: true, joins: "visits" }],
        points: [...counts.map((count, week) => ({ id: "w" + week, label: input.shortDate(dayAt(week, step)), values: [count, null] })), { id: "next", label: input.shortDate(through + step + 1), values: [null, day.mid] }] })),
      records: counts.map((count, week) => entry("w" + week, input.dateName(dayAt(week, step)), String(count))).reverse(), page: pages.visits, how: { ...unasked, ...seen, kind: "days" },
    })
  }
  if (pick === "cost") {
    const gap = plan.cost - current.cost, changes = plan.changes * problem.changeCost
    const parts = [...days.map((day, at) => ({ id: day.id, label: day.day, amount: plan.units[at]! * problem.unitCost, count: plan.units[at]!, note: cash(problem.unitCost) })),
      ...(changes ? [{ id: "@changes", label: "", amount: changes, count: plan.changes, note: cash(problem.changeCost) }] : [])]
    if (parts.reduce((sum, part) => sum + part.amount, 0) !== plan.cost) throw Error("The parts do not add up to the cost")
    return unexplained({
      state: "ready", kind: "cost", value: cash(plan.cost), other: cash(current.cost), gap: cash(Math.abs(gap)), side: Math.sign(gap), tone: gap > 0 ? "bad" : gap < 0 ? "good" : "",
      parts: parts.map(part => entry(part.id, part.label, cash(part.amount), { note: part.note, count: part.count })), total: cash(plan.cost),
      records: [...days.map((day, at) => entry(day.id, day.day, String(problem.current[at]!), { note: "@now", page: pages.days, record: pages.days ? day.id : "" })), entry("@rate", "", cash(problem.unitCost), { note: "@rate", page: pages.rates, record: pages.rates ? input.rate : "" })],
      page: pages.days, how,
    })
  }
  if (pick === "covered" || pick === "worst") {
    const now = problem.paths.map(path => missed(path, current.units, problem.perUnit)), then = problem.paths.map(path => missed(path, plan.units, problem.perUnit))
    const full = then.filter(count => count === 0).length, worst = Math.max(0, ...then)
    if (full !== plan.covered) throw Error("The weeks do not match the plan")
    const value = pick === "covered" ? full : worst, before = pick === "covered" ? now.filter(count => count === 0).length : Math.max(0, ...now)
    return unexplained({
      state: "ready", kind: pick, value: String(value), other: String(before), gap: String(Math.abs(value - before)), side: Math.sign(value - before), tone: value === before ? "" : (value > before) === (pick === "covered") ? "good" : "bad", closed: weeks,
      trend: beside(chartData({ kind: "grouped", format: { style: "number" }, totals: false, series: [{ id: "now", label: "Current schedule", tone: "neutral" }, { id: "plan", label: "This plan", tone: "indigo" }],
        points: then.map((count, week) => ({ id: "w" + week, label: input.shortDate(dayAt(week, 0)), values: [now[week]!, count] })) })),
      records: then.map((count, week) => entry("w" + week, input.dateName(dayAt(week, 0)) + " – " + input.dateName(dayAt(week, length - 1)), String(count), { count })).reverse(), page: pages.visits, how,
    })
  }
  return unexplained()
}
