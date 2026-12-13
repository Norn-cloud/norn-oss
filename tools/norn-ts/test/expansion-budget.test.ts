import { test } from "bun:test"
import assert from "node:assert/strict"
import { BudgetExceeded, ExpansionBudget } from "../src/builder/budget.ts"

test.each([64, 128, 512])("module work resets independently of cumulative pack output for %s", limit => {
  const budget = new ExpansionBudget({ maxWork: limit, maxOutputBytes: 1024 })
  for (let n = 0; n < 4; n++) {
    budget.beginModule()
    budget.reserve(limit)
    assert.throws(() => budget.reserve(1), BudgetExceeded)
  }
  const pack = new ExpansionBudget({ maxWork: 100000, maxOutputBytes: limit })
  const chunk = "a".repeat(Math.ceil(limit * 0.6))
  pack.addOutput(chunk)
  pack.beginModule()
  assert.throws(() => pack.addOutput(chunk), BudgetExceeded)
})
