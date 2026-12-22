import { expect, test } from "bun:test"
import { bestPlans, fitsLimits, nearestPlan, pickPlan, planChoices, planFixes, planKey, planLimit, provePlan, rangeFrom, scorePlan, type PlanProblem } from "../exact/decide-plan.ts"

const problem: PlanProblem = {
  paths: [[10, 22, 8], [12, 18, 9], [16, 30, 4]], current: [2, 2, 2], most: [5, 5, 5], locked: [false, false, false],
  perUnit: 8, unitCost: 100, changeCost: 10, maxChange: 3,
}

function every(p: PlanProblem) {
  const days = p.current.map((now, day) => {
    const low = p.locked[day] ? now : Math.max(0, now - p.maxChange), high = p.locked[day] ? now : Math.min(Math.max(p.most[day]!, now), now + p.maxChange)
    return Array.from({ length: high - low + 1 }, (_, i) => low + i)
  })
  return days.reduce<number[][]>((plans, units) => plans.flatMap(plan => units.map(unit => [...plan, unit])), [[]]).map(units => scorePlan(p, units))
}

test("a score adds pay and changes, and counts a week only when every day is served", () => {
  expect(scorePlan(problem, [2, 3, 1])).toEqual({ units: [2, 3, 1], cost: 620, changes: 2, uncovered: 7, worst: 6, covered: 1 })
  expect(scorePlan(problem, [2, 4, 2])).toMatchObject({ cost: 820, covered: 3, uncovered: 0, worst: 0 })
})

test("the cheapest and the calmest plan match a search of every schedule", () => {
  for (const changed of [{}, { changeCost: 150 }, { changeCost: 0 }, { locked: [false, true, false] }, { maxChange: 1 }, { current: [5, 0, 3] }, { most: [2, 3, 2] }]) {
    const p = { ...problem, ...changed }, all = every(p), found = planChoices(p)
    for (const plan of found) expect(all.map(item => planKey(item.units))).toContain(planKey(plan.units))
    for (let minCovered = 1; minCovered <= 3; minCovered++) {
      const limits = { maxCost: 10000, minCovered }
      const best = pickPlan(all.filter(plan => fitsLimits(plan, limits)), "cost"), mine = pickPlan(found.filter(plan => fitsLimits(plan, limits)), "cost")
      expect(mine?.cost).toBe(best?.cost)
      expect(pickPlan(found.filter(plan => fitsLimits(plan, limits)), "changes")?.changes).toBe(pickPlan(all.filter(plan => fitsLimits(plan, limits)), "changes")?.changes)
    }
  }
})

test("the proven gap never understates a search of every schedule, and is zero for the cheapest plan", () => {
  for (const changed of [{}, { changeCost: 150 }, { changeCost: 0 }, { locked: [false, true, false] }, { maxChange: 1 }, { current: [5, 0, 3] }, { most: [2, 3, 2] }]) {
    const p = { ...problem, ...changed }, all = every(p), found = planChoices(p)
    for (const maxCost of [500, 700, 820, 10000]) for (let minCovered = 1; minCovered <= 3; minCovered++) {
      const limits = { maxCost, minCovered }, fitting = all.filter(plan => fitsLimits(plan, limits)), mine = found.filter(plan => fitsLimits(plan, limits))
      expect(provePlan(p, "cost", limits, all[0]!) === undefined).toBe(fitting.length === 0)
      expect(mine.length === 0).toBe(fitting.length === 0)
      if (!mine.length) continue
      const cost = pickPlan(mine, "cost")!, served = pickPlan(mine, "served")!, changes = pickPlan(mine, "changes")!
      expect(provePlan(p, "cost", limits, cost)!.gap).toBe(0)
      expect(cost.cost).toBe(pickPlan(fitting, "cost")!.cost)
      expect(provePlan(p, "served", limits, served)!.gap).toBe(pickPlan(fitting, "served")!.covered - served.covered)
      expect(provePlan(p, "changes", limits, changes)!.gap).toBeGreaterThanOrEqual(changes.changes - pickPlan(fitting, "changes")!.changes)
      for (const plan of mine) expect(provePlan(p, "cost", limits, plan)!.gap).toBe(plan.cost - cost.cost)
    }
  }
})

test("the current schedule is always offered and the list stays inside the limit", () => {
  const paths = Array.from({ length: 8 }, (_, week) => Array.from({ length: 7 }, (_, day) => (week * 37 + day * 53 + week * day * 11) % 90))
  const plans = planChoices({ paths, current: [4, 4, 4, 4, 4, 4, 4], most: Array(7).fill(60), locked: Array(7).fill(false), perUnit: 1, unitCost: 10, changeCost: 3, maxChange: 60 })
  expect(plans.length).toBeLessThanOrEqual(planLimit)
  expect(planKey(plans[0]!.units)).toBe("4-4-4-4-4-4-4")
  expect(new Set(plans.map(plan => planKey(plan.units))).size).toBe(plans.length)
})

test("each suggested change gives a plan by itself", () => {
  const limits = { maxCost: 700, minCovered: 3 }
  expect(planChoices(problem).some(plan => fitsLimits(plan, limits))).toBe(false)
  const fixes = planFixes(problem, limits, 5)
  expect(fixes).toEqual([{ kind: "budget", value: 820 }, { kind: "weeks", value: 1 }])
  expect(planChoices(problem).some(plan => fitsLimits(plan, { ...limits, maxCost: 820 }))).toBe(true)
  expect(planChoices(problem).some(plan => fitsLimits(plan, { ...limits, minCovered: 1 }))).toBe(true)
  expect(planFixes({ ...problem, maxChange: 1 }, { maxCost: 10000, minCovered: 3 }, 5).find(fix => fix.kind === "change")).toEqual({ kind: "change", value: 2 })
})

test("history that does not match the schedule is refused", () => {
  expect(() => planChoices({ ...problem, paths: [[1, 2]] })).toThrow()
  expect(() => planChoices({ ...problem, paths: [] })).toThrow()
})

test("when nothing fits, the nearest plan stays inside the budget and serves the most", () => {
  const all = every(problem), limits = { maxCost: 700, minCovered: 3 }, near = nearestPlan(planChoices(problem), limits)!
  expect(bestPlans(planChoices(problem), limits)).toEqual([])
  expect(near.cost).toBeLessThanOrEqual(700)
  expect(near.covered).toBe(Math.max(...all.filter(plan => plan.cost <= 700).map(plan => plan.covered)))
  expect(nearestPlan(planChoices(problem), { maxCost: 0, minCovered: 0 })!.cost).toBe(Math.min(...planChoices(problem).map(plan => plan.cost)))
})

test("a kept day that blocks every plan is offered for release", () => {
  const kept = { ...problem, locked: [false, true, false] }, limits = { maxCost: 10000, minCovered: 3 }
  expect(planFixes(kept, limits, 5).map(fix => fix.kind)).toContain("unlock")
  expect(planFixes(problem, { maxCost: 700, minCovered: 3 }, 5).map(fix => fix.kind)).not.toContain("unlock")
})

test("the range is what 8 of 10 past misses stayed inside, and each week is tested only against earlier ones", () => {
  const flat = Array.from({ length: 8 }, () => [20, 40])
  expect(rangeFrom(flat)).toEqual({ spread: 0, tested: 8, inside: 8, byStep: [{ tested: 4, inside: 4 }, { tested: 4, inside: 4 }] })
  const paths = [[10], [10], [10], [14], [10], [16], [10]]
  expect(rangeFrom(paths)).toEqual({ spread: 6, tested: 3, inside: 2, byStep: [{ tested: 3, inside: 2 }] })
  const early = rangeFrom(paths.slice(0, 6)), late = rangeFrom([...paths.slice(0, 6), [90]])
  expect([late.tested - early.tested, late.inside - early.inside]).toEqual([1, 0])
  expect(rangeFrom(paths.slice(0, 3))).toEqual({ spread: 0, tested: 0, inside: 0, byStep: [{ tested: 0, inside: 0 }] })
})
