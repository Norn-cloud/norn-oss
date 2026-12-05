import { expect, test } from "bun:test"
import { OPT, optimize } from "../src/builder/index.ts"

test("OPT lowers LP, MILP, and lexicographic wire contracts with canonical ordering", () => {
  expect(OPT).toBe(optimize)
  const lp = OPT.linearProgram({
    variables: [OPT.continuous("trend", 0), OPT.continuous("core", 0)],
    constraints: [OPT.le("otb", { trend: 1, core: 1 }, 100)],
    objective: OPT.maximize({ trend: 0.6, core: 0.25 }),
    cvarConstraints: [OPT.cvarConstraint({
      name: "cash_trough", alphaBps: 9500, maxTailLoss: 0,
      scenarios: [
        { scenarioId: "s2", probability: 0.2, coefficients: { trend: 1.5, core: 0.3 }, rhs: 60 },
        { scenarioId: "s1", probability: 0.8, coefficients: { core: 0.1, trend: 0.2 }, rhs: 25 },
      ],
    })],
    decisionEconomics: { decisionId: "otb_sizing", underageCost: 80, overageCost: 20 },
  })
  expect(lp.kind).toBe("lp")
  expect(lp.variables.map((v) => [v.name, v.lower, v.upper])).toEqual([["core", 0, "inf"], ["trend", 0, "inf"]])
  expect(lp.cvarConstraints?.[0]?.scenarios.map((s) => s.scenarioId)).toEqual(["s1", "s2"])
  expect(lp.decisionEconomics).toEqual({
    decisionId: "otb_sizing", kind: "newsvendor_quantile", underageCost: 80, overageCost: 20, criticalFractile: 0.8,
  })
  const roster = OPT.milp({
    variables: [OPT.binary("shift_a"), OPT.integer("extra", 0, 4)],
    constraints: [OPT.ge("coverage", { shift_a: 1, extra: 1 }, 2)],
    objective: OPT.minimize({ shift_a: 100, extra: 40 }),
  })
  expect(roster.kind).toBe("milp")
  expect(roster.variables[1]).toEqual({ name: "shift_a", kind: "binary", lower: 0, upper: 1 })
  const lex = OPT.lexicographic({
    variables: [OPT.continuous("profit", 0), OPT.continuous("care", 0, 60)],
    constraints: [OPT.le("cap", { care: 1, profit: 1 }, 100)],
    stages: [
      { tier: "operational_target", label: "profit", objective: OPT.maximize({ profit: 1 }), epsilonTolerance: 1 },
      { tier: "safety_harm_floor", label: "care", objective: OPT.maximize({ care: 1 }) },
    ],
  })
  expect(lex.stages.map((s) => s.tier)).toEqual(["safety_harm_floor", "operational_target"])
})

test("OPT fails closed on invalid bounds, undeclared asymmetric risk, and bad CVaR alphaBps", () => {
  expect(() => OPT.decisionEconomics({ decisionId: "unpriced" })).toThrow(/undeclared asymmetric risk/i)
  expect(OPT.decisionEconomics({ decisionId: "sepsis", falsePositiveCost: 10, falseNegativeCost: 90, safetyFloor: { tier: "safety_harm_floor", enforcedValue: 0.02, rationale: "clinical" } })).toEqual({
    decisionId: "sepsis", kind: "lexicographic_safety_floor", tier: "safety_harm_floor", enforcedValue: 0.02, overridesExpectedCostValue: 0.1, rationale: "clinical",
  })
  expect(() => OPT.linearProgram({ variables: [OPT.binary("x")], constraints: [], objective: OPT.minimize({ x: 1 }) })).toThrow(/use OPT\.milp/)
  expect(() => OPT.milp({ variables: [OPT.continuous("x", 5, 2)], constraints: [], objective: OPT.minimize({ x: 1 }) })).toThrow(/exceeds upper bound/)
  expect(() => OPT.cvarConstraint({ name: "bad", alphaBps: 10000, maxTailLoss: 0, scenarios: [{ scenarioId: "s1", probability: 1, coefficients: {}, rhs: 0 }] })).toThrow(/1\.\.=9999/)
  expect(() => OPT.lexicographic({ variables: [OPT.continuous("x", 0, 1)], constraints: [], stages: [{ tier: "constitutional_hard", label: "hard", objective: OPT.minimize({ x: 1 }), epsilonTolerance: 0.1 }] })).toThrow(/non-compensatory/)
})
