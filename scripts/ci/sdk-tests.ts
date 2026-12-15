import { join } from "node:path"
import {
  type AppError,
  Effect,
  ScriptError,
  currentEnv,
  currentProcess,
  runInherit,
  runMain,
  writeLine,
} from "./lib/runtime.ts"
import { resolveEffectiveTestTier, scanWorkspaceTests, selectTsTestFiles } from "./test-tiers.ts"

export function runSdkTests(argv: readonly string[]): Effect.Effect<number, AppError> {
  return Effect.gen(function* () {
    if (argv.length > 0) {
      return yield* Effect.fail(new ScriptError({ message: "usage: sdk-tests.ts", exitCode: 2 }))
    }
    const cwd = currentProcess().cwd()
    const env = currentEnv()
    const { tier, profile } = yield* resolveEffectiveTestTier(env.NORN_TEST_TIER, env.NORN_TEST_PROFILE)
    const inventory = yield* scanWorkspaceTests(cwd)
    const tests = [...selectTsTestFiles(inventory, "sdk", tier)]
    if (tests.length === 0) {
      if (tier === "fast") {
        yield* writeLine(`::notice::sdk suite tier=${tier} profile=${profile} selects no test files; skipping`)
        return 0
      }
      return yield* Effect.fail(new ScriptError({ message: `no sdk tests discovered for tier=${tier}`, exitCode: 1 }))
    }
    yield* writeLine(`::notice::sdk suite tier=${tier} profile=${profile} files=${tests.length}`)
    return yield* runInherit(["bun", "test", "--timeout", "60000", ...tests], {
      cwd: join(cwd, "packages/norn-sdk"),
      env,
    })
  })
}

if (import.meta.main) {
  await Effect.runPromise(runMain(runSdkTests(currentProcess().argv.slice(2))))
}
