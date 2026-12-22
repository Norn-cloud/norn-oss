export type PlanGoal = "cost" | "served" | "changes"
export type PlanProblem = {
  paths: readonly (readonly number[])[]
  current: readonly number[]
  most: readonly number[]
  locked: readonly boolean[]
  perUnit: number
  unitCost: number
  changeCost: number
  maxChange: number
}
export type PlanScore = { units: readonly number[]; cost: number; changes: number; uncovered: number; worst: number; covered: number }
export type PlanLimits = { maxCost: number; minCovered: number }
export type PlanFix = { kind: "budget" | "weeks" | "change" | "unlock"; value: number }

export const planLimit = 256
export const planKey = (units: readonly number[]) => units.join("-")

export function scorePlan(problem: PlanProblem, units: readonly number[]): PlanScore {
  const changes = units.reduce((sum, unit, day) => sum + Math.abs(unit - problem.current[day]!), 0)
  const cost = units.reduce((sum, unit) => sum + unit, 0) * problem.unitCost + changes * problem.changeCost
  let uncovered = 0, worst = 0, covered = 0
  for (const path of problem.paths) {
    const short = path.reduce((sum, count, day) => sum + Math.max(0, count - units[day]! * problem.perUnit), 0)
    uncovered += short
    worst = Math.max(worst, short)
    if (!short) covered++
  }
  if (!Number.isSafeInteger(cost) || !Number.isSafeInteger(uncovered)) throw RangeError("The plan is too large")
  return { units, cost, changes, uncovered, worst, covered }
}

const middle = (values: readonly number[]) => [...values].sort((a, b) => a - b)[Math.ceil(values.length / 2) - 1]!
const eightOfTen = (misses: readonly number[]) => [...misses].sort((a, b) => a - b)[Math.min(misses.length, Math.ceil((misses.length + 1) * 8 / 10)) - 1] ?? 0
export type PlanRange = { spread: number; tested: number; inside: number; byStep: { tested: number; inside: number }[] }

export function rangeFrom(paths: readonly (readonly number[])[]): PlanRange {
  const byStep = (paths[0] ?? []).map(() => ({ tested: 0, inside: 0 })), misses: number[] = []
  for (let week = 3; week < paths.length; week++) {
    const spread = eightOfTen(misses), now = byStep.map((_, step) => Math.abs(paths[week]![step]! - middle(paths.slice(0, week).map(path => path[step]!))))
    if (misses.length) now.forEach((miss, step) => {
      byStep[step]!.tested++
      if (miss <= spread) byStep[step]!.inside++
    })
    misses.push(...now)
  }
  return { spread: eightOfTen(misses), tested: byStep.reduce((sum, step) => sum + step.tested, 0), inside: byStep.reduce((sum, step) => sum + step.inside, 0), byStep }
}

export const beats = (a: PlanScore, b: PlanScore) => a.cost <= b.cost && a.changes <= b.changes && a.uncovered <= b.uncovered && a.worst <= b.worst && a.covered >= b.covered &&
  (a.cost < b.cost || a.changes < b.changes || a.uncovered < b.uncovered || a.worst < b.worst || a.covered > b.covered)

export function planChoices(problem: PlanProblem): PlanScore[] {
  const { paths, current, most, locked, perUnit } = problem
  const days = current.map((_, day) => day)
  if (!paths.length || paths.length > 8 || paths.some(path => path.length !== current.length) || most.length !== current.length || locked.length !== current.length)
    throw RangeError("The plan needs up to 8 past periods of the same length")
  const low = days.map(day => locked[day] ? current[day]! : Math.max(0, current[day]! - problem.maxChange))
  const high = days.map(day => locked[day] ? current[day]! : Math.min(Math.max(most[day]!, current[day]!), current[day]! + problem.maxChange))
  const fit = (value: number, day: number) => Math.min(high[day]!, Math.max(low[day]!, value))
  const found = new Map<string, PlanScore>()
  const add = (units: readonly number[]) => { if (!found.has(planKey(units))) found.set(planKey(units), scorePlan(problem, units)) }
  add(current)
  for (let mask = 1; mask < 1 << paths.length; mask++) {
    const need = days.map(day => Math.ceil(paths.reduce((top, path, i) => mask >> i & 1 ? Math.max(top, path[day]!) : top, 0) / perUnit))
    add(need.map((units, day) => problem.changeCost >= problem.unitCost ? fit(Math.max(units, current[day]!), day) : fit(units, day)))
    add(need.map((units, day) => fit(Math.max(units, current[day]!), day)))
  }
  const all = [...found.values()]
  if (all.length <= planLimit) return all
  const kept = all.filter(plan => !all.some(other => beats(other, plan)))
  const rest = all.filter(plan => !kept.includes(plan)).sort((a, b) => a.cost - b.cost)
  return [all[0]!, ...[...kept, ...rest].filter(plan => plan !== all[0])].slice(0, planLimit)
}

export type PlanProof = { sets: number; gap: number }

export function provePlan(problem: PlanProblem, goal: PlanGoal, limits: PlanLimits, plan: PlanScore): PlanProof | undefined {
  const { paths, current, most, locked, perUnit, unitCost, changeCost, maxChange } = problem
  let cost = Infinity, covered = -1, changes = Infinity
  for (let mask = 1; mask < 1 << paths.length; mask++) {
    const weeks = paths.filter((_, week) => mask >> week & 1)
    let least = 0, moved = 0
    for (const [day, now] of current.entries()) {
      const floor = locked[day] ? now : Math.max(0, now - maxChange), top = locked[day] ? now : Math.min(Math.max(most[day]!, now), now + maxChange)
      let dayCost = Infinity, dayMoves = Infinity
      for (let units = floor; units <= top; units++) {
        if (weeks.some(path => path[day]! > units * perUnit)) continue
        dayCost = Math.min(dayCost, units * unitCost + Math.abs(units - now) * changeCost)
        dayMoves = Math.min(dayMoves, Math.abs(units - now))
      }
      least += dayCost
      moved += dayMoves
    }
    if (weeks.length < limits.minCovered || least > limits.maxCost) continue
    cost = Math.min(cost, least)
    covered = Math.max(covered, weeks.length)
    changes = Math.min(changes, moved)
  }
  if (covered < 0) return undefined
  return { sets: (1 << paths.length) - 1, gap: goal === "cost" ? plan.cost - cost : goal === "served" ? covered - plan.covered : plan.changes - changes }
}

const orders: Record<PlanGoal, readonly ((plan: PlanScore) => number)[]> = {
  cost: [plan => plan.cost, plan => plan.uncovered, plan => plan.changes],
  served: [plan => -plan.covered, plan => plan.uncovered, plan => plan.cost, plan => plan.changes],
  changes: [plan => plan.changes, plan => plan.cost, plan => plan.uncovered],
}

export function pickPlan<P extends PlanScore>(plans: readonly P[], goal: PlanGoal): P | undefined {
  return [...plans].sort((a, b) => {
    for (const measure of orders[goal]) if (measure(a) !== measure(b)) return measure(a) - measure(b)
    return planKey(a.units) < planKey(b.units) ? -1 : 1
  })[0]
}

export const fitsLimits = (plan: PlanScore, limits: PlanLimits) => plan.cost <= limits.maxCost && plan.covered >= limits.minCovered

export const bestPlans = (plans: readonly PlanScore[], limits: PlanLimits) => {
  const fitting = plans.filter(plan => fitsLimits(plan, limits))
  return fitting.filter(plan => !fitting.some(other => beats(other, plan)))
}

export function nearestPlan(plans: readonly PlanScore[], limits: PlanLimits): PlanScore | undefined {
  const paid = plans.filter(plan => plan.cost <= limits.maxCost)
  return paid.length ? pickPlan(paid, "served") : pickPlan(plans, "cost")
}

export function planFixes(problem: PlanProblem, limits: PlanLimits, reach: number): PlanFix[] {
  const plans = planChoices(problem)
  const least = (values: number[]) => values.length ? Math.min(...values) : undefined
  const budget = least(plans.filter(plan => plan.covered >= limits.minCovered).map(plan => plan.cost))
  const weeks = plans.filter(plan => plan.cost <= limits.maxCost).reduce((top, plan) => Math.max(top, plan.covered), -1)
  let change: number | undefined
  for (let step = problem.maxChange + 1; step <= reach && change === undefined; step++)
    if (planChoices({ ...problem, maxChange: step }).some(plan => fitsLimits(plan, limits))) change = step
  return [
    ...budget === undefined ? [] : [{ kind: "budget" as const, value: budget }],
    ...weeks < 1 ? [] : [{ kind: "weeks" as const, value: weeks }],
    ...problem.locked.some(Boolean) && planChoices({ ...problem, locked: problem.locked.map(() => false) }).some(plan => fitsLimits(plan, limits)) ? [{ kind: "unlock" as const, value: 0 }] : [],
    ...change === undefined ? [] : [{ kind: "change" as const, value: change }],
  ]
}
