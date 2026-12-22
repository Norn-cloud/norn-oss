import { expect, test } from "bun:test"
import highs from "highs"
import { breaks, greedy, score, type AssignCell, type AssignProblem } from "../exact/assign-plan.ts"
import { assignSolver } from "../scripts/assign-solver.ts"

const solve = assignSolver(await highs())
const hour = 60, length = 8 * hour
const place = (day: number, shift: number, skill: number) => ({ day, shift, starts: day * 1440 + 7 * hour + shift * length, ends: day * 1440 + 7 * hour + (shift + 1) * length, skill })
const person = (number: number, rate: number | null, contract = 16, most = 24, nights = 1) => ({ number, contract: contract * hour, most: most * hour, nights, rate, earliest: 0, latest: 20160 })
const small: AssignProblem = {
  people: [person(0, 1800), person(1, 2200), person(2, 2600, 16, 32, 2), person(3, 1500, 8, 16)],
  places: [place(0, 0, 0), place(0, 1, 1), place(0, 2, 0), place(1, 0, 0), place(1, 1, 0), place(1, 2, 1), place(2, 0, 0), place(5, 1, 0)],
  skills: [{ person: 0, skill: 0 }, { person: 1, skill: 0 }, { person: 1, skill: 1 }, { person: 2, skill: 0 }, { person: 2, skill: 1 }, { person: 3, skill: 0 }],
  away: [], offs: [], wishes: [{ person: 2, want: false, weekday: null, shift: 2, strength: 60 }], base: [],
  rest: 11 * hour, nightShift: 2, nightBonus: 2000, overtime: 5000, maxChanges: null,
}

function every(p: AssignProblem) {
  const found: AssignCell[][] = [], visit = (at: number, cells: AssignCell[]) => {
    if (at === p.places.length) { if (!breaks(p, cells).length) found.push(cells); return }
    for (const one of p.people) visit(at + 1, [...cells, { person: one.number, place: at }])
  }
  visit(0, [])
  return found
}
const cases: Record<string, Partial<AssignProblem>> = {
  plain: {},
  leave: { away: [{ person: 1, day: 0 }, { person: 1, day: 1 }] },
  unavailable: { offs: [{ person: 0, weekday: 1, shift: 0 }] },
  published: { base: [{ person: 2, place: 0 }, { person: 2, place: 3 }, { person: 1, place: 1 }, { person: 0, place: 2 }, { person: 0, place: 4 }, { person: 3, place: 6 }] },
  splitTimes: { places: small.places.flatMap((one, at) => at === 6 ? [{ ...one, ends: one.starts + 3 * hour }, { ...one, starts: one.starts + 15 * hour, ends: one.starts + 17 * hour }] : [one]) },
  weekEdge: { people: small.people.map(one => one.number === 3 ? { ...one, earliest: 2000 } : one) },
  longRest: { rest: 17 * hour },
}

test("the lowest cost, the fewest changes and the fairest share match a search of every schedule", () => {
  for (const [name, changed] of Object.entries(cases)) {
    const p = { ...small, ...changed }, all = every(p).map(cells => score(p, cells))
    const result = solve(p)
    expect([name, result.state]).toEqual([name, all.length ? "solved" : "impossible"])
    if (!all.length) continue
    const least = (key: "cost" | "changes" | "burden") => Math.min(...all.map(item => item[key]!)), by = Object.fromEntries(result.options.map(item => [item.id, item]))
    expect([name, by.cheapest!.score.cost, by.calmest!.score.changes, by.fairest!.score.burden]).toEqual([name, least("cost"), least("changes"), least("burden")])
    expect(by.cheapest!.score.changes).toBe(Math.min(...all.filter(item => item.cost === least("cost")).map(item => item.changes)))
    expect(by.calmest!.score.cost).toBe(Math.min(...all.filter(item => item.changes === least("changes")).map(item => item.cost!)))
    for (const option of result.options) {
      expect(option.standing).toBe("proved")
      expect(option.phases.every(phase => phase.status === "Optimal" && phase.gap === 0)).toBe(true)
      expect(breaks(p, option.cells)).toEqual([])
    }
  }
})

test("a limit on changes gives the cheapest schedule inside it", () => {
  const p = { ...small, ...cases.published }
  const schedules = every(p).map(cells => score(p, cells)), fewest = Math.min(...schedules.map(item => item.changes))
  for (const maxChanges of [0, 1, 2, 3, 4, 5]) {
    const all = schedules.filter(item => item.changes <= maxChanges), result = solve({ ...p, maxChanges })
    expect([result.state, ...result.fixes.map(fix => [fix.kind, fix.amount, fix.standing])]).toEqual(all.length ? ["solved"] : ["impossible", ["changes", fewest, "proved"]])
    if (all.length) expect(result.options[0]!.score.cost).toBe(Math.min(...all.map(item => item.cost!)))
  }
})

test("when nothing fits, the clash is real, every part of it matters and each fix works", () => {
  const p = { ...small, away: [1, 2].flatMap(person => [0, 1].map(day => ({ person, day }))) }, result = solve(p)
  expect(every(p)).toEqual([])
  expect(result.state).toBe("impossible")
  expect(result.irreducible).toBe(true)
  expect(result.conflict.map(item => item.rule)).toContain("not_away")
  const open = result.fixes.find(item => item.kind === "open")!
  expect(open.open.length).toBe(open.amount)
  expect(breaks(p, open.cells, open.open)).toEqual([])
})

test("without pay the solver works in overtime and never returns a cost", () => {
  const result = solve({ ...small, people: small.people.map(one => ({ ...one, rate: null })) })
  expect(result.options.map(item => item.score.cost)).toEqual([null, null, null])
  expect(result.options[0]!.phases[0]!.aim).toBe("overtime")
  expect(result.tradeoff).toEqual([])
})

test("filling each place with the cheapest free person never beats the solver", () => {
  const cells = greedy(small), made = score(small, cells)
  if (!made.open) expect(solve(small).options[0]!.score.cost!).toBeLessThanOrEqual(made.cost!)
  expect(breaks(small, cells).every(item => item.rule === "schedulesplace_counted")).toBe(true)
})
