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
import { recordPath } from "./test-report.ts"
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
    const tests = [...selectTsTestFiles(inventory, "sdk")]
    if (tests.length === 0) {
      return yield* Effect.fail(new ScriptError({ message: `no sdk tests discovered`, exitCode: 1 }))
    }
    yield* writeLine(`::notice::sdk suite tier=${tier} profile=${profile} files=${tests.length}`)
    return yield* runInherit(["bun", "test", "--timeout", "60000", "--reporter=junit", `--reporter-outfile=${yield* recordPath(cwd, "sdk:test")}`, ...tests], {
      cwd: join(cwd, "packages/norn-sdk"),
      env,
    })
  })
}

if (import.meta.main) {
  await Effect.runPromise(runMain(runSdkTests(currentProcess().argv.slice(2))))
}
