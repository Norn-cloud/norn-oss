import { test } from "bun:test"
import assert from "node:assert/strict"
import { isBuiltin } from "node:module"
import { join } from "node:path"
import { readdirSync } from "../src/file-system.ts"
import { Effect, checkContract } from "./property.ts"

const BUILDER = join(import.meta.dir, "../src/builder")

test("no builder module reaches a Node or Bun builtin in a browser bundle", () => Effect.runPromise(checkContract(
  "every builder entry bundles for the browser without host modules",
  readdirSync(BUILDER).filter(file => file.endsWith(".ts")).sort(),
  file => Effect.promise(() => {
    const builtins = new Set<string>()
    return Bun.build({
      entrypoints: [join(BUILDER, file)],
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
    }).then(bundle => ({ bundle, builtins: [...builtins] }))
  }),
  (_file, { bundle, builtins }) => Effect.sync(() => {
    assert(bundle.success && bundle.outputs.length > 0)
    assert.deepEqual(builtins, [])
  }),
)), 60_000)
