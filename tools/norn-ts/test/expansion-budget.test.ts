import { test } from "bun:test"
import assert from "node:assert/strict"
import { BudgetExceeded, ExpansionBudget } from "../src/builder/budget.ts"
import { Arbitrary, Effect, between, checkProperty } from "./property.ts"

test("module work resets per module while pack output accumulates", () => Effect.runPromise(checkProperty(
  "work is bounded per module and output bytes across the pack",
  Arbitrary.all({ limit: between(16, 4096), modules: between(1, 6), first: between(0, 2048), second: between(0, 2048) }),
  ({ limit, modules, first, second }) => Effect.sync(() => {
    const budget = new ExpansionBudget({ maxWork: limit, maxOutputBytes: 1 << 20 })
    for (let n = 0; n < modules; n++) {
      budget.beginModule()
      budget.reserve(limit)
      assert.throws(() => budget.reserve(1), BudgetExceeded)
    }
    const pack = new ExpansionBudget({ maxWork: 1 << 20, maxOutputBytes: limit })
    const cost = (length: number) => length + 3
    const add = (length: number) => { pack.beginModule(); pack.addOutput("a".repeat(length)) }
    if (cost(first) > limit) return assert.throws(() => add(first), BudgetExceeded)
    add(first)
    if (cost(first) + cost(second) > limit) assert.throws(() => add(second), BudgetExceeded)
    else add(second)
  }),
)))
