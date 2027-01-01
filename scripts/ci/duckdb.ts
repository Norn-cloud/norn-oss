import { join } from "node:path"
import {
  type AppError,
  Effect,
  currentEnv,
  currentProcess,
  defaultTempRoot,
  runInheritChecked,
  runMain,
} from "./lib/runtime.ts"
import { defaultCargoTargetDir, ensureNextest, testRunEnv } from "./task-env.ts"

export function runDuckdbChecks(): Effect.Effect<number, AppError> {
  return Effect.gen(function* () {
    const cwd = currentProcess().cwd()
    const baseEnv = currentEnv()
    yield* ensureNextest(baseEnv)

    const fixtureDir =
      baseEnv.NORN_UPSTREAM_FIXTURE_DIR || join(defaultTempRoot(baseEnv), "norn-upstream-fixtures")

    const env = {
      ...baseEnv,
      CARGO_TARGET_DIR: defaultCargoTargetDir(cwd, baseEnv),
      NORN_UPSTREAM_FIXTURE_DIR: fixtureDir,
    }

    yield* runInheritChecked(
      ["cargo", "check", "--locked", "-p", "norn-api", "--features", "datafusion", "-p", "norn-olap-datafusion"],
      { cwd, env },
    )
    for (const selection of [
      ["-p", "norn-olap-datafusion", "--lib"],
      ["-p", "norn-cell", "--lib", "--test", "suites"],
    ]) {
      const nextest = [
        "cargo", "nextest", "--profile", "ci", "run", "--locked", "--ignore-default-filter", ...selection, "--no-tests", "fail",
      ] as const
      yield* runInheritChecked([...nextest, "--no-run"], { cwd, env })
      yield* runInheritChecked([...nextest, "--no-fail-fast"], { cwd, env: testRunEnv(env) })
    }
    return 0
  })
}

if (import.meta.main) {
  await Effect.runPromise(runMain(runDuckdbChecks()))
}
