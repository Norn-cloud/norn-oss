import { type as osType } from "node:os"
import { join } from "node:path"
import {
  type AppError,
  Effect,
  ScriptError,
  currentEnv,
  currentProcess,
  installExecutable,
  isRegularFile,
  removePath,
  runCapture,
  runChecked,
  runInherit,
  runInheritChecked,
  runMain,
  withTempDir,
  writeStderr,
  writeStdout,
} from "./lib/runtime.ts"
import { checksCacheEnv, defaultCargoTargetDir, ensureTool, withChecksCache } from "./task-env.ts"

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value)
}

function findSuitesExecutable(stdout: string): Effect.Effect<string, ScriptError> {
  const matches: string[] = []
  for (const line of stdout.split(/\r?\n/)) {
    const trimmed = line.trim()
    if (!trimmed.startsWith("{")) continue
    const parsed = Effect.runSync(
      Effect.result(
        Effect.try({
          try: () => JSON.parse(trimmed) as unknown,
          catch: () => "bad-json",
        }),
      ),
    )
    if (parsed._tag !== "Success" || !isRecord(parsed.success)) continue
    const item = parsed.success
    const target = isRecord(item.target) ? item.target : undefined
    const kind = Array.isArray(target?.kind) ? target.kind : []
    if (
      item.reason === "compiler-artifact" &&
      target?.name === "suites" &&
      kind.length === 1 &&
      kind[0] === "test" &&
      typeof item.executable === "string" &&
      item.executable.length > 0
    ) {
      matches.push(item.executable)
    }
  }
  if (matches.length !== 1) {
    return Effect.fail(
      new ScriptError({ message: `expected exactly one suites test executable, found ${matches.length}`, exitCode: 1 }),
    )
  }
  return Effect.succeed(matches[0]!)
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
      "--build-demo",
      "--demo",
      "--compare-checker",
      "--compare-cell",
      "all",
    ] as const
    if (!(validModes as readonly string[]).includes(mode)) {
      return yield* Effect.fail(
        new ScriptError({
          message: "expected --checker, --cell, --build-demo, --demo or --compare-{checker,cell}",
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
        const host = join(out, "host/suites")

        if (mode === "--build-demo") {
          if (!isRegularFile(join(cwd, "crates/norn-cell-do/tests/suites.rs"))) {
            return 0
          }
          yield* removePath(host)
          const demoEnv = yield* checksCacheEnv("demo", { cwd, env })
          const built = yield* runChecked(
            [
              "cargo", "test", "--locked", "--profile", profile,
              "-p", "norn-cell-do", "--test", "suites", "--no-run",
              "--message-format=json-render-diagnostics",
            ],
            { cwd, env: demoEnv },
          )
          if (built.stderr) yield* writeStderr(built.stderr)
          const binary = yield* findSuitesExecutable(built.stdout)
          yield* installExecutable(binary, host)
          if (env.GITHUB_ACTIONS === "true" && osType() === "Linux") {
            yield* runInheritChecked(["strip", "--strip-unneeded", host], { cwd, env })
          }
          return 0
        }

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
          const code = yield* withChecksCache(
            "checker",
            ["cargo", "test", "--locked", "--profile", profile, "-p", "norn-checker-wasm", "--test", "parity", "--", "--test-threads=1"],
            { cwd, env: runEnv },
          )
          if (code !== 0) return code
        }

        if (mode === "all" || mode === "--cell") {
          yield* removePath(cellOut)
          const code = yield* withChecksCache(
            "cell",
            ["cargo", "test", "--locked", "--profile", profile, "-p", "norn-cell-wasm"],
            { cwd, env: runEnv },
          )
          if (code !== 0) return code
        }

        if (mode === "all" || mode === "--compare-checker") {
          const code = yield* runInherit(
            ["node", "crates/norn-checker-wasm/tests/parity/parity.mjs", checkerPkg, checkerOut],
            { cwd, env: runEnv },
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
            { cwd, env: runEnv },
          )
          if (code !== 0) return code
        }

        if (mode === "all" || mode === "--demo") {
          if (!isRegularFile(join(cwd, "crates/norn-cell-do/tests/suites.rs"))) {
            return 0
          }
          const demoEnv = { ...runEnv, NORN_CELL_WASM_DEMO: join(cwd, "target/moon/wasm/cell") }
          if (mode === "all") {
            const code = yield* withChecksCache(
              "demo",
              ["cargo", "test", "--locked", "--profile", profile, "-p", "norn-cell-do", "--test", "suites", "v2_routes::", "--", "--nocapture"],
              { cwd, env: demoEnv },
            )
            if (code !== 0) return code
          } else {
            const res = yield* runCapture([host, "v2_routes::", "--nocapture"], {
              cwd: join(cwd, "crates/norn-cell-do"),
              env: demoEnv,
            })
            if (res.stdout) yield* writeStdout(res.stdout)
            if (res.stderr) yield* writeStderr(res.stderr)
            if (res.exitCode !== 0) return res.exitCode
            const matched = res.stdout.split(/\r?\n/).some(line => /^demo: offline .*hosted commit /.test(line))
            if (!matched) {
              return yield* Effect.fail(
                new ScriptError({ message: "demo output missing expected hosted commit confirmation", exitCode: 1 }),
              )
            }
          }
        }
        return 0
      }),
    )
  })
}

if (import.meta.main) {
  await Effect.runPromise(runMain(runWasmParity(currentProcess().argv.slice(2))))
}
