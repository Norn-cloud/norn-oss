import { join } from "node:path"
import {
  type AppError,
  Effect,
  ScriptError,
  currentEnv,
  currentProcess,
  defaultTempRoot,
  ensureDir,
  removePath,
  runChecked,
  runInherit,
  runMain,
  withTempDir,
  writeFileText,
  writeLine,
} from "./lib/runtime.ts"
import { compilerReportEnv, defaultCargoTargetDir, ensureNextest, prepareInterop } from "./task-env.ts"

export function runRustNextest(argv: readonly string[]): Effect.Effect<number, AppError> {
  return Effect.gen(function* () {
    if (argv.length !== 1) {
      return yield* Effect.fail(new ScriptError({ message: "usage: rust-nextest.ts all|shard-1|shard-2", exitCode: 2 }))
    }
    const shard = argv[0]!
    if (shard !== "all" && shard !== "shard-1" && shard !== "shard-2") {
      return yield* Effect.fail(new ScriptError({ message: `unknown test shard: ${shard}`, exitCode: 1 }))
    }
    const cwd = currentProcess().cwd()
    const baseEnv: Record<string, string | undefined> = { ...currentEnv(), CARGO_TARGET_DIR: defaultCargoTargetDir(cwd) }
    const targetDir = baseEnv.CARGO_TARGET_DIR!

    return yield* withTempDir("norn-moon.", upstream =>
      Effect.gen(function* () {
        const scopeRes = yield* runChecked(["bun", "scripts/ci/affected.ts", "cargo-args", "--shard", shard], {
          cwd,
          env: baseEnv,
        })
        const scope = scopeRes.stdout
          .split(/\r?\n/)
          .map(line => line.trim())
          .filter(line => line.length > 0)

        if (scope.length === 0) {
          yield* writeLine(`::notice::nextest ${shard} has no packages in scope; skipping`)
          if (shard === "all" || shard === "shard-1") {
            const junitDir = join(targetDir, "nextest/ci-rest-1")
            yield* ensureDir(junitDir)
            yield* writeFileText(join(junitDir, "junit.xml"), "<testsuites/>\n")
          }
          return 0
        }

        const selection = [...scope, "--locked", "--ignore-default-filter"]
        const testArgs: string[] = []
        if (baseEnv.NORN_CI_CRATES) {
          yield* writeLine(`::notice::nextest crates (${shard}): ${baseEnv.NORN_CI_CRATES}`)
          testArgs.push("--no-tests=pass")
        }

        yield* ensureNextest(baseEnv)

        let env = compilerReportEnv(shard, baseEnv)
        if (shard === "all") {
          env = {
            ...env,
            NORN_UPSTREAM_FIXTURE_DIR:
              baseEnv.NORN_UPSTREAM_FIXTURE_DIR || join(defaultTempRoot(baseEnv), "norn-upstream-fixtures"),
          }
        } else {
          const fixtureDir = yield* prepareInterop(upstream, { cwd, env })
          env = { ...env, NORN_UPSTREAM_FIXTURE_DIR: fixtureDir }
        }

        if (shard === "all" || shard === "shard-1") {
          yield* removePath(join(targetDir, "nextest/ci-rest-1/junit.xml"))
          return yield* runInherit(
            ["cargo", "nextest", "--profile", "ci-rest-1", "run", "--no-fail-fast", ...testArgs, ...selection],
            { cwd, env },
          )
        }
        return yield* runInherit(
          ["cargo", "nextest", "--profile", "ci", "run", "--no-fail-fast", ...testArgs, ...selection],
          { cwd, env },
        )
      }),
    )
  })
}

if (import.meta.main) {
  await Effect.runPromise(runMain(runRustNextest(currentProcess().argv.slice(2))))
}
