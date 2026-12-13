import { Result } from "effect"
import { test } from "bun:test"
import assert from "node:assert/strict"
import { parseExactJson } from "../src/exact-json.ts"
import { Arbitrary, Effect, Schema, checkOracle, literals, matching, oneOf } from "../../../tools/norn-ts/test/property.ts"

const sourceNumbers = (wire: string) => {
  const model = Result.try(() => JSON.parse(wire, (_key: string, value: unknown, ctx: { source?: string }) => typeof value === "number" ? ctx.source : value))
  if (Result.isFailure(model)) assert(model.failure instanceof SyntaxError)
  return Result.isSuccess(model) ? model.success : undefined
}

const token = Arbitrary.map(Arbitrary.all({
  sign: literals(["", "-", "+"]),
  integer: oneOf(literals(["0", "01", "9007199254740993"]), matching(/^[0-9]{1,24}$/)),
  fraction: oneOf(literals(["", ".", ".500"]), matching(/^\.[0-9]{1,20}$/)),
  exponent: oneOf(literals(["", "e", "e400", "E-5"]), matching(/^[eE][+-]?[0-9]{1,4}$/)),
}), ({ sign, integer, fraction, exponent }) => sign + integer + fraction + exponent)

const documents = Arbitrary.map(Arbitrary.all({
  key: oneOf(literals(["__proto__", "constructor", "n", "é", "quoted\"key"]), Arbitrary.schema(Schema.String)),
  token,
  json: Arbitrary.schema(Schema.Json),
}), ({ key, token, json }) => ({ key, wire: `{${JSON.stringify(key)}:[${token},null,true,{"text":${JSON.stringify(token)}},${JSON.stringify(json)}]}` }))

test("exact documents follow JSON.parse with source-preserving numeric leaves", () => Effect.runPromise(checkOracle(
  "parseExactJson equals JSON.parse with a source-text reviver and builds own plain-object keys",
  documents,
  {
    oracle: ({ wire }) => Effect.sync(() => ({ value: sourceNumbers(wire), own: true })),
    subject: ({ key, wire }) => Effect.sync(() => {
      const value = parseExactJson(wire)
      return { value, own: value === undefined || (typeof value === "object" && value !== null && Object.hasOwn(value, key) && Object.getPrototypeOf(value) === Object.prototype) }
    }),
  },
  { runs: 400 },
)))
