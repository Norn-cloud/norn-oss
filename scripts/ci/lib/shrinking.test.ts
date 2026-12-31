import { describe, test } from "bun:test"
import assert from "node:assert/strict"
import { Arbitrary, Effect, between, checkOracle, literals } from "../../../tools/norn-ts/test/property.ts"
import { type Counts, compareBaseline, tally } from "./shrinking.ts"

const LIST = "list.json"
const rows = Arbitrary.array(
  Arbitrary.all({ file: literals(["a.ts", "b.ts"]), finding: literals(["throw", "async"]), count: between(1, 3) }),
  { minLength: 0, maxLength: 5 },
)
const build = (held: readonly { readonly file: string; readonly finding: string; readonly count: number }[]) =>
  tally(held.flatMap(({ file, finding, count }) => Array.from({ length: count }, () => [file, finding] as const)))
const at = (counts: Counts, file: string, finding: string) => counts[file]?.[finding] ?? 0

describe("shrinking baselines", () => {
  test("a baseline matches the tree exactly and never grows", () =>
    Effect.runPromise(checkOracle(
      "each finding is refused for being unlisted, stale or added since the comparison commit",
      Arbitrary.all({ found: rows, listed: rows, before: rows, first: literals([true, false]) }),
      {
        oracle: ({ found, listed, before, first }) => Effect.sync(() => {
          const [now, list, old] = [build(found), build(listed), build(before)]
          const cells = ["a.ts", "b.ts"].flatMap(file => ["throw", "async"].map(finding => [file, finding] as const))
          const count = (test: (file: string, finding: string) => boolean) => cells.filter(([file, finding]) => test(file, finding)).length
          return {
            unlisted: count((file, finding) => at(now, file, finding) > at(list, file, finding)),
            stale: count((file, finding) => at(now, file, finding) < at(list, file, finding)),
            added: first ? 0 : count((file, finding) => at(list, file, finding) > at(old, file, finding)),
          }
        }),
        subject: ({ found, listed, before, first }) => Effect.sync(() => {
          const problems = compareBaseline(LIST, build(found), build(listed), first ? undefined : build(before))
          const count = (text: string) => problems.filter(problem => problem.includes(text)).length
          const parts = { unlisted: count("not listed in"), stale: count("gone, so shrink"), added: count("which may only shrink") }
          assert.equal(problems.length, parts.unlisted + parts.stale + parts.added)
          return parts
        }),
      },
      { runs: 200 },
    )))
})
