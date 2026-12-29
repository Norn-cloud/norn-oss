import { describe, test } from "bun:test"
import assert from "node:assert/strict"
import { join } from "node:path"
import { Arbitrary, Effect, checkProperty, literals } from "../../tools/norn-ts/test/property.ts"
import { directives, lintBoundaries } from "./effect-boundaries.ts"
import { withTempDir, writeFileText } from "./lib/runtime.ts"

const cases = Arbitrary.all({
  linter: literals(["ox" + "lint", "es" + "lint", "ES" + "LINT"]),
  scope: literals(["", " norn-effect/boundaries", " -- reason"]),
  open: literals(["/* ", "/*", "/**\n * "]),
  code: literals(["export const run = async () => 1", "export function run() { throw 1 }"]),
})

describe("effect boundaries", () => {
  test("a lint directive is refused, whatever it would hide", () =>
    Effect.runPromise(checkProperty(
      "a file that disables the lint fails, and the same file without the directive has a finding",
      cases,
      ({ linter, scope, open, code }) => withTempDir("norn-boundaries.", root => Effect.gen(function* () {
        yield* writeFileText(join(root, "src/plain.ts"), code + "\n")
        assert.deepEqual(yield* directives(root, ["src"]), [])
        assert.deepEqual(Object.keys((yield* lintBoundaries(root, ["src"])).found), ["src/plain.ts"])
        yield* writeFileText(join(root, "src/hidden.ts"), `${open}${linter}-disable${scope} */\n${code}\n`)
        const refused = yield* directives(root, ["src"])
        assert.equal(refused.length, 1)
        assert(refused[0]!.startsWith("src/hidden.ts:"))
      })),
      { runs: 12 },
    )), 30_000)
})
