import { Result } from "effect"
import { test } from "bun:test"
import assert from "node:assert/strict"
import { parseExactJson, readJson } from "../src/exact-json.ts"
import { parseDualJson } from "../src/exact-json-scanner.ts"
import { Arbitrary, Effect, Schema, checkContract, checkOracle, literals, matching, oneOf } from "../../../tools/norn-ts/test/property.ts"

const sourceNumbers = (wire: string) => {
  const model = Result.try(() => JSON.parse(wire, (_key: string, value: unknown, ctx: { source?: string }) => typeof value === "number" ? ctx.source : value))
  if (Result.isFailure(model)) assert(model.failure instanceof SyntaxError)
  return Result.isSuccess(model) ? model.success : undefined
}

const nativeValue = (wire: string) => {
  const model = Result.try(() => JSON.parse(wire))
  if (Result.isFailure(model)) assert(model.failure instanceof SyntaxError)
  return Result.isSuccess(model) ? { ok: true as const, value: model.success } : { ok: false as const }
}

const token = Arbitrary.map(Arbitrary.all({
  sign: literals(["", "-", "+"]),
  integer: oneOf(literals(["0", "01", "9007199254740993"]), matching(/^[0-9]{1,24}$/)),
  fraction: oneOf(literals(["", ".", ".500"]), matching(/^\.[0-9]{1,20}$/)),
  exponent: oneOf(literals(["", "e", "e400", "E-5"]), matching(/^[eE][+-]?[0-9]{1,4}$/)),
}), ({ sign, integer, fraction, exponent }) => sign + integer + fraction + exponent)

const documents = Arbitrary.map(Arbitrary.all({
  key: oneOf(literals(["__proto__", "constructor", "n", "é", "quoted\"key", "line\nbreak", "emoji🚀", "lone\uD800"]), Arbitrary.schema(Schema.String)),
  token,
  json: Arbitrary.schema(Schema.Json),
}), ({ key, token, json }) => ({ key, wire: `{${JSON.stringify(key)}:[${token},null,true,false,{"text":${JSON.stringify(token)}},${JSON.stringify(json)}]}` }))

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

const edgeCorpus: ReadonlyArray<string> = [
  "",
  "   ",
  "null",
  "true",
  "false",
  "0",
  "-0",
  "-0.0",
  "01",
  "-01",
  "+1",
  "1.",
  ".5",
  "1e",
  "1e+",
  "1e-",
  "1e309",
  "-1e-400",
  '""',
  '"plain ascii 123 !#$"',
  '"escaped \\" \\\\ \\/ \\b \\f \\n \\r \\t \\u0041 \\uD83D\\uDE80 \\uD800"',
  '"bad\\x20escape"',
  '"bad\\u123"',
  '"bad\\u123g"',
  '"raw\nnewline"',
  '"raw\u0000nul"',
  '"unterminated',
  '{"__proto__":{"polluted":true},"__proto__":2,"constructor":3}',
  '{"a":1,"b":[true,false,null,-0,10.100,{"c":"\\u00e9"}]}',
  '{"a":1} trailing',
  "tru",
  "fals",
  "nul",
  "{}",
  "[]",
  "[1,]",
  '{"a":1,}',
]

test("single-pass dual parsing matches JSON.parse and parseExactJson across valid and malformed inputs", () => Effect.runPromise(checkOracle(
  "parseDualJson returns identical exact and JS-number trees including -0 and own __proto__ keys",
  edgeCorpus,
  {
    oracle: wire => Effect.sync(() => {
      const plain = nativeValue(wire)
      if (!plain.ok) return undefined
      return { exact: sourceNumbers(wire), value: plain.value, negZero: typeof plain.value === "number" ? Object.is(plain.value, -0) : false }
    }),
    subject: wire => Effect.sync(() => {
      const parsed = parseDualJson(wire)
      if (parsed === undefined) return undefined
      if (typeof parsed.value === "object" && parsed.value !== null && !Array.isArray(parsed.value)) {
        assert.equal(Object.getPrototypeOf(parsed.value), Object.prototype)
        assert.equal(({} as Record<string, unknown>)["polluted"], undefined)
      }
      return { exact: parsed.exact, value: parsed.value, negZero: typeof parsed.value === "number" ? Object.is(parsed.value, -0) : false }
    }),
  },
)))

test("readJson enforces MAX_DEPTH and tracks paths for standard, default-param, and rest-param callbacks", () => Effect.runPromise(checkContract(
  "nesting up to 1000 succeeds, 1001 fails, and all readJson callback shapes receive exact member paths",
  [
    { depth: 1000, allowed: true },
    { depth: 1001, allowed: false },
  ] as const,
  ({ depth }) => Effect.sync(() => {
    const nested = "[".repeat(depth) + "1" + "]".repeat(depth)
    const sample = '{"rows":[{"amount":12.50},{"amount":3.00}]}'
    const paths: string[] = []
    const defaultPaths: string[] = []
    const restPaths: string[] = []
    const tracked = readJson(sample, (tok, p) => {
      paths.push(p.join("."))
      return tok
    })
    const defaultTracked = readJson(sample, (tok, p: readonly string[] = []) => {
      defaultPaths.push(p.join("."))
      return tok
    })
    const restTracked = readJson(sample, (...args) => {
      const [tok, p] = args
      restPaths.push(p.join("."))
      return tok
    })
    return {
      exact: parseExactJson(nested),
      dual: parseDualJson(nested),
      tracked,
      defaultTracked,
      restTracked,
      paths,
      defaultPaths,
      restPaths,
    }
  }),
  ({ allowed }, out) => Effect.sync(() => {
    assert.equal(out.exact !== undefined, allowed)
    assert.equal(out.dual !== undefined, allowed)
    const expected = { rows: [{ amount: "12.50" }, { amount: "3.00" }] }
    assert.deepEqual(out.paths, ["rows.0.amount", "rows.1.amount"])
    assert.deepEqual(out.defaultPaths, ["rows.0.amount", "rows.1.amount"])
    assert.deepEqual(out.restPaths, ["rows.0.amount", "rows.1.amount"])
    assert.deepEqual(out.tracked, expected)
    assert.deepEqual(out.defaultTracked, expected)
    assert.deepEqual(out.restTracked, expected)
  }),
)))
