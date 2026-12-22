import { describe, expect, test } from "bun:test"
import { brokenLimit, limitsOf, type RuleLimit } from "../exact/rule-limits.ts"

type Op = Record<string, unknown>
const params = ["cost", "units", "from", "to", "base"]
const rule = (...ops: Op[]) => ({ program: { params: params.map(name => ({ name })), body: { result: ops.length - 1, lets: ops.map((op, id) => ({ id, op })) } } })
const param = (name: string) => ({ kind: "param", param: params.indexOf(name) })
const int = (value: number) => ({ kind: "const", value: { kind: "int", value } })
const yes = { kind: "const", value: { kind: "bool", value: true } }
const bin = (fun: string, lhs: number, rhs: number) => ({ kind: "bin", fun, lhs, rhs })
const not = (arg: number) => ({ kind: "un", fun: "not", arg })
const read = (property: string) => ({ kind: "read", path: { alias: "record", property } })
const types = new Map([["record", "shop.Order"]])
const range = () => ({ lo: 0n, hi: 1_000_000n })
const none = () => undefined
const only = (value: unknown): RuleLimit => {
  const found = limitsOf("shop.limit", value, types)
  expect(found).toHaveLength(1)
  return found[0]!
}

describe("limits read from a rule", () => {
  const spend = only(rule(param("cost"), param("units"), bin("mul", 0, 1), int(4_000_000), bin("gt", 2, 3)))

  test("name the value tried, the limit and the most that passes, exactly at the edge", () => {
    expect(brokenLimit(spend, { cost: 546, units: 8000 }, none, ["units"], range)).toEqual({ kind: "most", value: 4_368_000n, bound: 4_000_000n, pass: { input: "units", value: 7326n, most: true } })
    expect(brokenLimit(spend, { cost: 546, units: 7326 }, none, ["units"], range)).toBeNull()
    expect(brokenLimit(spend, { cost: 546, units: 7327 }, none, ["units"], range)?.value).toBe(4_000_542n)
    expect(brokenLimit(spend, { cost: 546, units: 8000 }, none, ["cost"], range)?.pass).toEqual({ input: "cost", value: 500n, most: true })
  })

  test("agree with the refusal for every form of comparison", () => {
    const outcomes = { gt: (a: number, b: number) => a > b, ge: (a: number, b: number) => a >= b, lt: (a: number, b: number) => a < b, le: (a: number, b: number) => a <= b }
    for (const [fun, refuses] of Object.entries(outcomes)) for (const negated of [false, true]) for (const swapped of [false, true]) {
      const compare = swapped ? bin(fun, 1, 0) : bin(fun, 0, 1)
      const limit = only(negated ? rule(param("units"), int(5), compare, not(2)) : rule(param("units"), int(5), compare))
      for (let units = 0; units <= 10; units++) {
        const refused = (swapped ? refuses(5, units) : refuses(units, 5)) !== negated
        const broken = brokenLimit(limit, { units }, none, [], range)
        expect(broken !== null).toBe(refused)
        if (broken) expect(brokenLimit(limit, { units: Number(broken.bound) }, none, [], range)).toBeNull()
      }
    }
  })

  test("find the edge through sums, subtraction and negative slopes", () => {
    const margin = only(rule(param("base"), param("cost"), param("units"), bin("mul", 1, 2), bin("sub", 0, 3), int(100), bin("lt", 4, 5)))
    for (const cost of [3, 7, 11]) for (const base of [100, 557, 1000]) for (let units = 1; units < 400; units += 13) {
      const broken = brokenLimit(margin, { base, cost, units }, none, ["units"], range)
      expect(broken !== null).toBe(base - cost * units < 100)
      if (broken?.pass?.input !== "units") continue
      const edge = Number(broken.pass.value)
      expect(base - cost * edge).toBeGreaterThanOrEqual(100)
      expect(base - cost * (edge + 1)).toBeLessThan(100)
      expect(broken.pass.most).toBe(true)
    }
  })

  test("compare dates and use the record's own values", () => {
    const early = only(rule(param("to"), param("from"), bin("lt", 0, 1)))
    expect(brokenLimit(early, { from: "2026-03-04", to: "2026-03-01" }, none, [], range)).toEqual({ kind: "earliest", value: "2026-03-01", bound: "2026-03-04", pass: null })
    expect(brokenLimit(early, { from: "2026-03-04", to: "2026-03-04" }, none, [], range)).toBeNull()
    const stock = only(rule(param("units"), read("left"), bin("gt", 0, 1)))
    expect(brokenLimit(stock, { units: 9 }, () => ({ left: 4 }), [], range)).toMatchObject({ kind: "most", value: 9n, bound: 4n })
    expect(brokenLimit(stock, { units: 9 }, () => ({}), [], range)).toBeNull()
  })

  test("say nothing when a rule is not a plain limit or a value is missing", () => {
    expect(limitsOf("shop.limit", rule(param("units"), int(5), bin("eq", 0, 1)), types)).toEqual([])
    expect(limitsOf("shop.limit", rule(param("units"), int(5), bin("gt", 0, 1), param("cost"), int(3), bin("gt", 3, 4), bin("and", 2, 5)), types)).toEqual([])
    expect(limitsOf("shop.limit", rule(yes, param("units"), int(5), bin("gt", 1, 2), bin("and", 0, 3)), types)).toHaveLength(1)
    expect(brokenLimit(spend, { cost: 546 }, none, [], range)).toBeNull()
  })
})
