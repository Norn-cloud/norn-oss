import { describe, expect, test } from "bun:test"
import { forecastLine, resultOf, type BudgetLine } from "../exact/budget-plan.ts"
import { chartData } from "../exact/chart.ts"
import { provePlan, scorePlan, type PlanProblem } from "../exact/decide-plan.ts"
import { explainBudget, explainPlan, leastTested, pastMisses } from "../exact/explain.ts"

const months = ["2026-01-01", "2026-02-01", "2026-03-01", "2026-04-01", "2026-05-01", "2026-06-01"]
const line = (name: string, income: boolean, budget: bigint[], actual: bigint[], closed = 5): BudgetLine =>
  ({ line: name, label: name, position: 1, income, months: months.map((month, at) => ({ month, budget: budget[at]!, closed: at < closed, actual: at < closed ? actual[at]! : 0n })) })
const lines = [line("sales", true, [100n, 100n, 100n, 100n, 100n, 100n], [110n, 90n, 100n, 130n, 95n]), line("staff", false, [50n, 50n, 50n, 50n, 50n, 50n], [50n, 60n, 50n, 45n, 50n])]
const forecasts = [forecastLine(lines[0]!, 1000), forecastLine(lines[1]!, 0)], result = resultOf(lines, forecasts)
const about = (pick: { line: string; month: string }) => explainBudget({ pick, lines, forecasts, result, pages: { lines: "months", assumptions: "assumed" },
  records: lines.flatMap(item => item.months.map(month => ({ line: item.line, month: month.month, id: item.line + month.month }))), assumptions: [{ line: "sales", id: "a1", shown: "+10%" }, { line: "staff", id: "a2", shown: "0%" }],
  chart: (item, at) => chartData({ kind: "line", at, format: { style: "number" }, series: [{ id: "x", label: "x" }], points: item.months.map(month => ({ id: month.month, label: month.month, values: [Number(month.budget)] })) }),
  cash: String, exact: String, monthName: month => month })
const total = (rows: { value: string }[]) => rows.reduce((sum, row) => sum + BigInt(row.value.replace("−", "-").replace("+", "")), 0n)

describe("explaining a budget figure", () => {
  test("every split adds up to the difference it explains", () => {
    for (const pick of [{ line: "", month: "" }, { line: "sales", month: "" }, { line: "staff", month: "" }, ...months.map(month => ({ line: "", month }))]) {
      const found = about(pick)
      expect(total(found.parts)).toBe(BigInt(found.side) * BigInt(found.gap))
    }
    expect(about({ line: "sales", month: "" }).parts.map(part => part.id)).toEqual(["2026-04-01", "2026-01-01", "2026-02-01", "@ahead", "2026-05-01"])
  })
  test("a cost above budget is bad and an income above budget is good", () => {
    expect(about({ line: "staff", month: "2026-02-01" }).tone).toBe("bad")
    expect(about({ line: "sales", month: "2026-04-01" }).tone).toBe("good")
  })
  test("records are the months behind the figure, with the assumption only where it counts", () => {
    expect(about({ line: "sales", month: "" }).records.map(row => row.record)).toEqual([...months.map(month => "sales" + month), "a1"])
    expect(about({ line: "sales", month: "2026-02-01" }).records.map(row => row.record)).toEqual(["sales2026-02-01"])
    expect(about({ line: "sales", month: "2026-06-01" }).records.map(row => row.record)).toEqual(["sales2026-06-01", "a1"])
    expect(about({ line: "nobody", month: "" }).state).toBe("none")
    expect(about({ line: "sales", month: "2026-02-01" }).trend.at).toBe(1)
    expect(about({ line: "sales", month: "" }).trend.at).toBe(-1)
  })
  test("past misses compare the budget with repeating the month before on the same months", () => {
    expect(pastMisses(forecasts[0]!.months)).toEqual({ budget: 11n, before: 24n, tested: 4 })
    expect(pastMisses(forecastLine(line("sales", true, Array(6).fill(100n), Array(6).fill(90n), leastTested), 0).months)).toBeUndefined()
  })
})

describe("explaining a staff plan figure", () => {
  const problem: PlanProblem = { paths: [[8, 12], [10, 20]], current: [1, 1], most: [4, 4], locked: [false, false], perUnit: 10, unitCost: 5, changeCost: 2, maxChange: 3 }
  const current = scorePlan(problem, [1, 1]), plan = scorePlan(problem, [1, 2])
  const ask = (pick: string) => explainPlan({ pick, problem, plan, current, through: 20000, days: [{ id: "a", day: "Mon", low: 7, mid: 9, high: 11 }, { id: "b", day: "Tue", low: 11, mid: 16, high: 21 }],
    byStep: [{ predictions: 4, absoluteError: 6, seasonalNaiveError: 9 }, { predictions: 0, absoluteError: 0, seasonalNaiveError: 0 }], held: [{ tested: 4, inside: 3 }, { tested: 0, inside: 0 }],
    goal: "cost", proof: provePlan(problem, "cost", { maxCost: 1000, minCovered: 1 }, plan), pages: { days: "days", rates: "rates", visits: "" }, rate: "r1", cash: String, dateName: String, shortDate: String, average: (sum, count) => (sum / count).toFixed(1) })
  test("the cost is the staff of each day and the changes", () => {
    const found = ask("cost")
    expect(total(found.parts)).toBe(BigInt(plan.cost))
    expect(found.parts.map(part => part.id)).toEqual(["a", "b", "@changes"])
  })
  test("a plan names its data, how many choices were tried and its gap, and a day only its data", () => {
    expect(ask("cost").how).toEqual({ kind: "plan", from: "19997", to: "20000", weeks: 2, sets: 3, goal: "cost", gap: "0", proved: true })
    expect(ask("a").how).toMatchObject({ kind: "days", from: "19997", to: "20000", proved: false })
  })
  test("a day shows the same day of each past week, its range and its own past error", () => {
    const found = ask("a")
    expect(found.records.map(row => [row.label, row.value])).toEqual([["19999", "10"], ["19997", "8"]])
    expect([found.low, found.value, found.high, found.error, found.simple, found.percent]).toEqual(["7", "9", "11", "1.5", "2.3", "75%"])
    expect(ask("b").error).toBe("")
  })
  test("weeks agree with the plan score", () => {
    expect(ask("covered").value).toBe("2")
    expect(ask("worst").other).toBe("10")
    expect(ask("covered").records.every(row => row.count === 0)).toBe(true)
    expect(ask("elsewhere").state).toBe("none")
  })
})
