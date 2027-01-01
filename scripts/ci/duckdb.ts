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
import { defaultCargoTargetDir, ensureNextest } from "./task-env.ts"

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
    yield* runInheritChecked(
      [
        "cargo", "nextest", "--profile", "ci", "run", "--locked", "--ignore-default-filter", "--no-fail-fast",
        "-p", "norn-olap-datafusion", "--lib", "--no-tests", "fail",
      ],
      { cwd, env },
    )
    yield* runInheritChecked(
      [
        "cargo", "nextest", "--profile", "ci", "run", "--locked", "--ignore-default-filter", "--no-fail-fast",
        "-p", "norn-cell", "--lib", "--test", "suites", "--no-tests", "fail",
      ],
      { cwd, env },
    )
    return 0
  })
}

if (import.meta.main) {
  await Effect.runPromise(runMain(runDuckdbChecks()))
}
