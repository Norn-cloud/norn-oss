import { join } from "node:path"
import {
  type AppError,
  Effect,
  currentEnv,
  currentProcess,
  defaultTempRoot,
  ensureDir,
  runInheritChecked,
  runMain,
} from "./lib/runtime.ts"
import { defaultCargoTargetDir, interopImporterCommand } from "./task-env.ts"

export function runFixtures(argv: readonly string[]): Effect.Effect<number, AppError> {
  return Effect.gen(function* () {
    const mode = argv[0] ?? ""
    const cwd = currentProcess().cwd()
    const baseEnv = currentEnv()
    const fixtureDir =
      baseEnv.NORN_UPSTREAM_FIXTURE_DIR || join(defaultTempRoot(baseEnv), "norn-upstream-fixtures")
    const env = {
      ...baseEnv,
      CARGO_TARGET_DIR: defaultCargoTargetDir(cwd, baseEnv),
      NORN_UPSTREAM_FIXTURE_DIR: fixtureDir,
    }
    yield* ensureDir(fixtureDir)
    if (mode !== "--core-only") {
      yield* runInheritChecked(interopImporterCommand(cwd, fixtureDir), { cwd, env })
      if (mode === "--interop-only") return 0
    }
    yield* runInheritChecked(
      [
        join(cwd, "target/moon/cli/norn"),
        "compile",
        "tools/norn-ts/fixtures/core",
        "--org",
        "org_demo",
        "--env",
        "dev",
        "--out",
        join(fixtureDir, "core-artifacts.json"),
      ],
      { cwd, env },
    )
    return 0
  })
}

if (import.meta.main) {
  await Effect.runPromise(runMain(runFixtures(currentProcess().argv.slice(2))))
}
