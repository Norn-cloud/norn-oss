import { expect, test } from "bun:test"
import { aheadOf, changed, forecastLine, resultOf, shared, stepsBetween, type BudgetLine } from "../exact/budget-plan.ts"

const line = (id: string, income: boolean, budgets: number[], actuals: number[]): BudgetLine => ({ line: id, label: id, position: 0, income,
  months: budgets.map((budget, i) => ({ month: "2027-0" + (i + 1) + "-01", budget: BigInt(budget), closed: i < actuals.length, actual: BigInt(actuals[i] ?? 0) })) })
const lines = [line("sales", true, [10001, 9999, 10007, 10003], [9500, 10100]), line("pay", false, [6000, 6001, 6002, 6003], [6100, 6050])]

test("a changed amount passes the same rule the saved record enforces", () => {
  for (const base of [0n, 1n, 3n, 10007n, 99999999999n]) for (let change = -10000; change <= 10000; change += 37) {
    const forecast = changed(base, change), over = (forecast * 10000n - base * BigInt(change + 10000)) * 2n
    expect(over <= 10000n && over > -10000n).toBe(true)
  }
  expect(() => changed(1n, 10001)).toThrow()
  expect(() => changed(-1n, 0)).toThrow()
})

test("months always add up to the total", () => {
  for (const total of [0n, 1n, 7n, 100003n]) for (const weights of [[1n, 1n, 1n], [0n, 5n, 2n], [10007n, 3n, 999n]]) {
    const parts = shared(total, weights)
    expect(parts.reduce((a, b) => a + b, 0n)).toBe(total)
    expect(parts.every(part => part >= 0n)).toBe(true)
  }
  expect(shared(0n, [0n, 0n])).toEqual([0n, 0n])
  expect(() => shared(1n, [0n])).toThrow()
})

test("no change gives the budget for the open months", () => {
  for (const item of lines) {
    const made = forecastLine(item, 0)
    expect(made.ahead).toBe(aheadOf(item))
    expect(made.months.filter(month => month.forecast !== null).map(month => month.forecast)).toEqual(item.months.filter(month => !month.closed).map(month => month.budget))
    expect(made.year).toBe(made.soFar + made.ahead)
  }
})

test("the result is income less costs in every column and month", () => {
  const made = lines.map((item, at) => forecastLine(item, at ? -500 : 750)), result = resultOf(lines, made)
  expect(result.year).toBe(made[0]!.year - made[1]!.year)
  expect(result.year).toBe(result.months.reduce((sum, month) => sum + (month.actual ?? month.forecast ?? 0n), 0n))
  expect(result.budget).toBe(result.months.reduce((sum, month) => sum + month.budget, 0n))
  const early = line("late", false, [1, 2, 3, 4], [1])
  expect(() => resultOf([lines[0]!, early], [made[0]!, forecastLine(early, 0)])).toThrow("closed at the same time")
})

test("the steps between two plans add up to their difference", () => {
  const a = lines.map(item => forecastLine(item, 0)), b = lines.map((item, at) => forecastLine(item, at ? 1200 : -300))
  const steps = stepsBetween(lines, a.map(item => item.year), b.map(item => item.year))
  expect(steps.reduce((sum, step) => sum + step.value, 0n)).toBe(resultOf(lines, b).year - resultOf(lines, a).year)
  expect(steps.every(step => step.value < 0n)).toBe(true)
})
