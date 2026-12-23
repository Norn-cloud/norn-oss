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

export function runReconcileTests(argv: readonly string[]): Effect.Effect<number, AppError> {
  return Effect.gen(function* () {
    if (argv.length > 0) {
      return yield* Effect.fail(new ScriptError({ message: "usage: reconcile-tests.ts", exitCode: 2 }))
    }
    const cwd = currentProcess().cwd()
    const env = currentEnv()
    const pkgDir = join(cwd, "packages/norn-reconcile")
    const { tier, profile } = yield* resolveEffectiveTestTier(env.NORN_TEST_TIER, env.NORN_TEST_PROFILE)
    const inventory = yield* scanWorkspaceTests(cwd)
    const tests = [...selectTsTestFiles(inventory, "reconcile")]
    if (tests.length === 0) {
      return yield* Effect.fail(new ScriptError({ message: `no reconcile tests discovered`, exitCode: 1 }))
    }
    yield* writeLine(`::notice::reconcile suite tier=${tier} profile=${profile} files=${tests.length}`)
    const typecheckExit = yield* runInherit(["bunx", "tsrs", "--noEmit"], {
      cwd: pkgDir,
      env,
    })
    if (typecheckExit !== 0) {
      return typecheckExit
    }
    return yield* runInherit(["bun", "test", "--timeout", "60000", "--reporter=junit", `--reporter-outfile=${yield* recordPath(cwd, "reconcile:test")}`, ...tests], {
      cwd: pkgDir,
      env,
    })
  })
}

if (import.meta.main) {
  await Effect.runPromise(runMain(runReconcileTests(currentProcess().argv.slice(2))))
}
