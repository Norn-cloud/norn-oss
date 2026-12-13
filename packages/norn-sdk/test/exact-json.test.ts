import { Result } from "effect"
import { test } from "bun:test"
import assert from "node:assert/strict"
import { parseExactJson } from "../src/exact-json.ts"

test("exact documents follow JSON.parse with source-preserving numeric leaves", () => {
  for (const key of ["__proto__", "constructor", "n", "é", "quoted\"key"]) {
    for (const sign of ["", "-"]) for (const integer of ["0", "1", "9007199254740993", "01"]) {
      for (const fraction of ["", ".500", "."]) for (const exponent of ["", "e400", "E-5", "e"]) {
        const token = sign + integer + fraction + exponent
        const wire = `{${JSON.stringify(key)}:[${token},null,true,{"text":${JSON.stringify(token)}}]}`
        let model: unknown
        const modelResult = Result.try(() => JSON.parse(wire, (_key: string, value: unknown, ctx: { source?: string }) => typeof value === "number" ? ctx.source : value))
        if (Result.isFailure(modelResult)) {
          const error = modelResult.failure
          assert(error instanceof SyntaxError)
        } else { model = modelResult.success }
        const value = parseExactJson(wire)
        assert.deepEqual(value, model, wire)
        if (value) assert(typeof value === "object" && Object.hasOwn(value, key) && Object.getPrototypeOf(value) === Object.prototype)
      }
    }
  }
})
