import { test } from "bun:test"
import assert from "node:assert/strict"
import { Effect } from "effect"
import { isBuiltin } from "node:module"
import { join } from "node:path"

test("the builder reaches no Node module", () => Effect.runPromise(Effect.gen(function* () {
  const builtins = new Set<string>()
  const bundle = yield* Effect.promise(() => Bun.build({
    entrypoints: [join(import.meta.dir, "../src/builder/index.ts")],
    target: "browser",
    packages: "bundle",
    plugins: [{
      name: "browser-dependencies",
      setup(build) {
        build.onResolve({ filter: /.*/ }, ({ path }) => {
          if (isBuiltin(path) || path.startsWith("node:") || path.startsWith("bun:")) builtins.add(path)
        })
      },
    }],
  }))
  assert(bundle.success && bundle.outputs.length > 0)
  assert.deepEqual([...builtins], [])
})))
