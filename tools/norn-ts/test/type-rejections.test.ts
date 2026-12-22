import { test } from "bun:test"
import assert from "node:assert/strict"
import { join } from "node:path"
import { Effect, checkProperty, constantFrom } from "./property.ts"
import { misspellings, occurrences } from "./type-rejections.ts"

const program = join(import.meta.dir, "names.types.ts")

test("one misspelled name anywhere in a valid app is a compile error", () => Effect.runPromise(Effect.gen(function* () {
  const compiled = yield* misspellings(join(import.meta.dir, "../tsconfig.json"), program)
  assert(compiled.control, compiled.output)
  yield* checkProperty("a misspelling of any occurrence is refused", constantFrom(occurrences(program).map((found, index) => ({ ...found, index }))), ({ index }) => Effect.sync(() => { assert(compiled.refused(index)) }))
})), 60_000)
