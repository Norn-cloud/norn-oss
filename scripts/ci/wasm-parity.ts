import { join } from "node:path"
import {
  type AppError,
  Effect,
  type EnvMap,
  ScriptError,
  currentEnv,
  currentProcess,
  removePath,
  runInherit,
  runInheritChecked,
  runMain,
  withTempDir,
} from "./lib/runtime.ts"
import { checksCacheEnv, defaultCargoTargetDir, ensureTool, testRunEnv } from "./task-env.ts"

function buildThenTest(
  lane: string,
  cargo: readonly [string, ...string[]],
  testArgs: readonly string[],
  opts: { readonly cwd: string; readonly env: EnvMap },
): Effect.Effect<number, AppError> {
  return Effect.gen(function* () {
    const env = yield* checksCacheEnv(lane, opts)
    const built = yield* runInherit([...cargo, "--no-run"], { cwd: opts.cwd, env })
    if (built !== 0) return built
    return yield* runInherit([...cargo, ...testArgs], { cwd: opts.cwd, env: testRunEnv(env) })
  })
}

export function runWasmParity(argv: readonly string[]): Effect.Effect<number, AppError> {
  return Effect.gen(function* () {
    const cwd = currentProcess().cwd()
    const baseEnv = currentEnv()
    const profile = baseEnv.NORN_PARITY_PROFILE || "test"
    const mode = argv[0] ?? "all"

    const validModes = [
      "--checker",
      "--cell",
      "--compare-checker",
      "--compare-cell",
      "all",
    ] as const
    if (!(validModes as readonly string[]).includes(mode)) {
      return yield* Effect.fail(
        new ScriptError({
          message: "expected --checker, --cell or --compare-{checker,cell}",
          exitCode: 2,
        }),
      )
    }

    const env: Record<string, string | undefined> = {
      ...baseEnv,
      CI: "true",
      CARGO_TARGET_DIR: defaultCargoTargetDir(cwd, baseEnv),
    }

    return yield* withTempDir("norn-moon.", upstream =>
      Effect.gen(function* () {
        const out = mode === "all" ? upstream : join(cwd, "target/moon/native-parity")
        yield* ensureTool("wasm-bindgen-cli", "0.2.129", "wasm-bindgen", "wasm-bindgen", env)
        const checkerOut = join(out, "checker")
        const cellOut = join(out, "cell")
        const checkerPkg = join(cwd, "target/moon/wasm/checker")
        const runEnv = {
          ...env,
          NORN_CHECKER_WASM_PARITY_OUT: checkerOut,
          NORN_CELL_WASM_PARITY_OUT: cellOut,
          NORN_CHECKER_WASM_PKG: checkerPkg,
        }

        if (mode === "all" || mode === "--checker") {
          yield* removePath(checkerOut)
          const code = yield* buildThenTest(
            "checker",
            ["cargo", "test", "--locked", "--profile", profile, "-p", "norn-checker-wasm", "--test", "parity"],
            ["--", "--test-threads=1"],
            { cwd, env: runEnv },
          )
          if (code !== 0) return code
        }

        if (mode === "all" || mode === "--cell") {
          yield* removePath(cellOut)
          const code = yield* buildThenTest(
            "cell",
            ["cargo", "test", "--locked", "--profile", profile, "-p", "norn-cell-wasm"],
            [],
            { cwd, env: runEnv },
          )
          if (code !== 0) return code
        }

        if (mode === "all" || mode === "--compare-checker") {
          const code = yield* runInherit(
            ["node", "crates/norn-checker-wasm/tests/parity/parity.mjs", checkerPkg, checkerOut],
            { cwd, env: testRunEnv(runEnv) },
          )
          if (code !== 0) return code
        }

        if (mode === "all" || mode === "--compare-cell") {
          const code = yield* runInherit(
            [
              "node",
              "crates/norn-cell-wasm/tests/parity/parity.mjs",
              join(cwd, "target/moon/wasm/cell"),
              cellOut,
              join(cwd, "target/moon/wasm/cell-conformance"),
            ],
            { cwd, env: testRunEnv(runEnv) },
          )
          if (code !== 0) return code
        }

        return 0
      }),
    )
  })
}

if (import.meta.main) {
  await Effect.runPromise(runMain(runWasmParity(currentProcess().argv.slice(2))))
}
