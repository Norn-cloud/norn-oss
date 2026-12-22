import { test } from "bun:test"
import assert from "node:assert/strict"
import { Agg, Norn, T } from "../src/v2/index.ts"
import { Arbitrary, Effect, between, checkOracle, checkProperty, constantFrom, literals, matching, oneOf } from "./property.ts"

const desk = Norn.domain({ namespace: "desk", version: "1.0.0", scope: ["org", "environment"], access: "desk.read" })
const words = matching(/^[a-zاتذكر ]{0,12}$/)
const properties = { subject: T.text({ maxBytes: 80 }), rating: T.int({ lo: 1, hi: 5 }) }
const KEYS = ["title", "description", "titleProperty", "summaryColumns", "fields"] as const
const shown = Arbitrary.map(Arbitrary.all({
  given: Arbitrary.array(constantFrom(KEYS), { maxLength: 6 }), title: words, description: words, column: literals(["subject", "rating"]), label: words, technical: literals([true, false]),
}), ({ given, title, description, column, label, technical }) => {
  const all = { title, description, titleProperty: column, summaryColumns: [column] as const, fields: { [column]: { label, technical } } }
  return Object.fromEntries(KEYS.filter(key => given.includes(key)).map(key => [key, all[key]]))
})

test("an object, a view and a refusal carry exactly the words their author gave", () => Effect.runPromise(checkProperty(
  "presentation holds what was given and is absent when nothing was", Arbitrary.all({ shown, message: oneOf<string | undefined>(words, Arbitrary.Constant(undefined)) }),
  ({ shown: given, message }) => Effect.sync(() => {
    const expected = Object.keys(given).length === 0 ? {} : { presentation: given }
    const kept = (made: object) => Object.fromEntries(Object.entries(made).filter(([key]) => key === "presentation"))
    const ticket = Norn.object(desk, { name: "Ticket", properties, ...given })
    assert.deepEqual(kept(ticket), expected)
    assert.deepEqual(kept(Norn.view(desk, { id: "score", from: ticket, select: { subject: Agg.max("subject"), rating: Agg.avg("rating") }, ...given })), expected)
    const refusal = Norn.refusal(desk, { code: "closed", ...(message === undefined ? {} : { message }) })
    assert.deepEqual(Object.entries(refusal).filter(([key]) => key === "message"), message === undefined ? [] : [["message", message]])
  }), { runs: 300 },
)))

const part = matching(/^[a-z][a-z0-9_]{0,5}$/)
test("a refusal label needs a qualified code", () => Effect.runPromise(checkOracle("accepted exactly when every part is a plain name and there are at least two",
  Arbitrary.all({ parts: Arbitrary.array(part, { minLength: 1, maxLength: 3 }), at: between(0, 20), noise: literals(["", "", "A", "..", "-", " ", "\n", "é"]) }), {
    oracle: ({ parts, noise }) => Effect.succeed(noise === "" && parts.length > 1),
    subject: ({ parts, at, noise }) => Effect.sync(() => {
      const code = parts.join(".")
      const target = { kind: "refusal", code: `${code.slice(0, at)}${noise}${code.slice(at)}` as `${string}.${string}` } as const
      try {
        return Norn.lexicon(desk, { id: "reasons", entries: [{ target, label: { en: "Closed" } }] }).entries[0]?.target === target
      } catch (error) {
        assert.match(String(error), /qualified code/)
        return false
      }
    }),
  }, { runs: 400 })))
