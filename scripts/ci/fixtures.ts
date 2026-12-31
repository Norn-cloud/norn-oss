import { join } from "node:path"
import {
  type AppError,
  type EnvMap,
  Effect,
  currentEnv,
  currentProcess,
  defaultTempRoot,
  ensureDir,
  runInheritChecked,
  runMain,
} from "./lib/runtime.ts"
import { defaultCargoTargetDir, defaultInteropCacheDir, interopImporterCommand } from "./task-env.ts"

export function runFixtures(argv: readonly string[]): Effect.Effect<number, AppError> {
  return Effect.gen(function* () {
    const mode = argv[0] ?? ""
    const cwd = currentProcess().cwd()
    const baseEnv = currentEnv()
    const fixtureDir =
      baseEnv.NORN_UPSTREAM_FIXTURE_DIR || join(defaultTempRoot(baseEnv), "norn-upstream-fixtures")
    const cacheDir = defaultInteropCacheDir(baseEnv)
    const env: EnvMap = {
      ...baseEnv,
      CARGO_TARGET_DIR: defaultCargoTargetDir(cwd, baseEnv),
      NORN_UPSTREAM_FIXTURE_DIR: fixtureDir,
      ...(cacheDir !== undefined ? { NORN_INTEROP_CACHE: cacheDir } : {}),
    }
    yield* ensureDir(fixtureDir)
    if (mode !== "--core-only") {
      yield* runInheritChecked(interopImporterCommand(cwd, fixtureDir), { cwd, env })
      if (mode === "--interop-only") return 0
    }
    const cli = join(cwd, "target/moon/cli/norn")
    const artifacts = join(fixtureDir, "core-artifacts.json")
    const scope = ["--org", "org_demo", "--env", "dev"]
    yield* runInheritChecked([cli, "compile", "fixtures/authoring_v2/stock", ...scope, "--out", artifacts], { cwd, env })
    yield* runInheritChecked([cli, "check", "--artifacts", artifacts, ...scope], { cwd, env })
    return 0
  })
}

if (import.meta.main) {
  await Effect.runPromise(runMain(runFixtures(currentProcess().argv.slice(2))))
}
