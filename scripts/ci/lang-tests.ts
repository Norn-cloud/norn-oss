import { join } from "node:path"
import {
  type AppError,
  Effect,
  ScriptError,
  currentEnv,
  currentProcess,
  getEnv,
  runInherit,
  runMain,
  writeLine,
} from "./lib/runtime.ts"
import { recordPath } from "./test-report.ts"
import { resolveEffectiveTestTier, scanWorkspaceTests, selectTsTestFiles } from "./test-tiers.ts"

export function runLangTests(argv: readonly string[]): Effect.Effect<number, AppError> {
  return Effect.gen(function* () {
    if (argv.length > 0) {
      return yield* Effect.fail(new ScriptError({ message: "usage: lang-tests.ts", exitCode: 2 }))
    }
    const cwd = currentProcess().cwd()
    const env = currentEnv()
    const pkgDir = join(cwd, "packages/norn-lang")
    const nornBin = getEnv("NORN_BIN") || join(cwd, "target/moon/native/norn")
    const testEnv = { ...env, NORN_BIN: nornBin }
    const { tier, profile } = yield* resolveEffectiveTestTier(env.NORN_TEST_TIER, env.NORN_TEST_PROFILE)
    const inventory = yield* scanWorkspaceTests(cwd)
    const tests = [...selectTsTestFiles(inventory, "lang")]
    if (tests.length === 0) {
      return yield* Effect.fail(new ScriptError({ message: "no lang tests discovered", exitCode: 1 }))
    }
    yield* writeLine(`::notice::lang suite tier=${tier} profile=${profile} files=${tests.length} norn=${nornBin}`)
    const typecheckExit = yield* runInherit(["bunx", "tsrs", "--noEmit"], {
      cwd: pkgDir,
      env: testEnv,
    })
    if (typecheckExit !== 0) {
      return typecheckExit
    }
    return yield* runInherit(
      ["bun", "test", "--timeout", "60000", "--reporter=junit", `--reporter-outfile=${yield* recordPath(cwd, "lang:test")}`, ...tests],
      {
        cwd: pkgDir,
        env: testEnv,
      },
    )
  })
}

if (import.meta.main) {
  await Effect.runPromise(runMain(runLangTests(currentProcess().argv.slice(2))))
}
