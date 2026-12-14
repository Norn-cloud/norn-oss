import { join } from "node:path"
import {
  type AppError,
  Effect,
  ScriptError,
  currentEnv,
  currentProcess,
  removePath,
  runMain,
} from "./lib/runtime.ts"
import { compilerReportEnv, withChecksCache } from "./task-env.ts"

export function runWasmBuild(argv: readonly string[]): Effect.Effect<number, AppError> {
  return Effect.gen(function* () {
    const target = argv[0]
    if (target !== "checker" && target !== "cell" && target !== "cell-conformance") {
      return yield* Effect.fail(new ScriptError({ message: "supply checker, cell or cell-conformance", exitCode: 2 }))
    }
    const cwd = currentProcess().cwd()
    const profile = target.startsWith("cell") ? "wasm-cell" : "wasm-release"
    const baseEnv = compilerReportEnv(`wasm-${target}`, currentEnv())
    const baseTargetDir = baseEnv.CARGO_TARGET_DIR || join(cwd, "target")
    const env = {
      ...baseEnv,
      NORN_WASM_TARGET: target,
      CARGO_TARGET_DIR: join(baseTargetDir, profile),
      ...(baseEnv.NORN_CI_AUX_JOBS ? { CARGO_BUILD_JOBS: baseEnv.CARGO_BUILD_JOBS || baseEnv.NORN_CI_AUX_JOBS } : {}),
    }
    const out = join(cwd, "target/moon/wasm", target)
    yield* removePath(out)
    return yield* withChecksCache(profile, ["bun", "crates/norn-checker-wasm/scripts/build-pkg.ts", out], {
      cwd,
      env,
    })
  })
}

if (import.meta.main) {
  await Effect.runPromise(runMain(runWasmBuild(currentProcess().argv.slice(2))))
}
