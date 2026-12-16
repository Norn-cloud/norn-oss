import { expect, test } from "bun:test"
import { validateScreenRun } from "../scripts/check-screen-changes.ts"

test("screen scenario diagnostics distinguish native startup failures and empty reports", () => {
  expect(() => validateScreenRun(1,{ok:false,scenarios:[{startupError:"Invalid definition",passed:false,steps:[]}]})).toThrow("native startupError")
  expect(() => validateScreenRun(0,{ok:true,scenarios:[{passed:true,steps:[]}]})).toThrow("no steps")
  expect(() => validateScreenRun(0,{ok:true,scenarios:[]})).toThrow("no steps")
})

test("screen scenario diagnostics report the failing step and accept a complete run", () => {
  expect(() => validateScreenRun(1,{ok:false,scenarios:[{passed:false,steps:[{passed:true},{passed:false}]}]})).toThrow("step 1")
  expect(validateScreenRun(0,{ok:true,scenarios:[{passed:true,steps:[{passed:true},{passed:true}]}]})).toBe(2)
})
