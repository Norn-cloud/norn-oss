import { join } from "node:path"
import {
  type AppError,
  Effect,
  type EnvMap,
  currentEnv,
  currentProcess,
  defaultTempRoot,
  isExecutableFile,
  removePath,
  runAsyncCapture,
  runInherit,
  runMain,
  withTempDir,
  writeStderr,
  writeStdout,
} from "./lib/runtime.ts"
import { defaultCargoTargetDir, ensureTool, runGate, stripCacheCredentials, withNativeCache } from "./task-env.ts"

export function runRivetChecks(): Effect.Effect<number, AppError> {
  return Effect.gen(function* () {
    const cwd = currentProcess().cwd()
    const baseEnv = currentEnv()
    const targetDir = defaultCargoTargetDir(cwd, baseEnv)
    const env: EnvMap = {
      ...baseEnv,
      CARGO_TARGET_DIR: targetDir,
      NORN_UPSTREAM_FIXTURE_DIR:
        baseEnv.NORN_UPSTREAM_FIXTURE_DIR || join(defaultTempRoot(baseEnv), "norn-upstream-fixtures"),
    }
    yield* ensureTool("cargo-deny", "0.22.2", "cargo-deny", "cargo-deny", env)

    const gateArgs = [
      "rivetkit-channel",
      "--root",
      cwd,
      "--base",
      env.NORN_CI_BASE || "origin/main",
      "--require-lock",
    ]
    const prebuiltGate = join(cwd, "crates/norn-skeleton-guard/target/release/norn-gate")
    const hasHit = env.NORN_NATIVE_GATE_HIT === "true" && isExecutableFile(prebuiltGate)

    if (hasHit) {
      const gateCode = yield* runGate(gateArgs, { cwd, env })
      if (gateCode !== 0) return gateCode
    }

    return yield* withTempDir("norn-moon.", _upstream =>
      Effect.gen(function* () {
        const rivetCwd = join(cwd, "crates/norn-cell-rivet")
        const rivetTarget = join(targetDir, "rivet")
        const rivetEnv: EnvMap = { ...env, CARGO_TARGET_DIR: rivetTarget }

        const runRivetSuite = Effect.ensuring(
          Effect.gen(function* () {
            const denyCode = yield* runInherit(
              ["cargo", "deny", "--locked", "--config", "../../deny.toml", "check", "bans"],
              { cwd: rivetCwd, env: rivetEnv },
            )
            if (denyCode !== 0) return denyCode
            const fmtCode = yield* runInherit(["cargo", "fmt", "--check"], { cwd: rivetCwd, env: rivetEnv })
            if (fmtCode !== 0) return fmtCode

            const featureSets: readonly (readonly string[])[] = [[]]

            const actions = ["test", "clippy", "doc"] as const
            for (const action of actions) {
              for (const extra of featureSets) {
                let code: number
                if (action === "test") {
                  const buildCode = yield* withNativeCache(
                    "rivet",
                    ["cargo", "test", "--no-run", "--locked", ...extra],
                    { cwd: rivetCwd, env: rivetEnv },
                  )
                  code =
                    buildCode !== 0
                      ? buildCode
                      : yield* runInherit(["cargo", "test", "--locked", ...extra], {
                          cwd: rivetCwd,
                          env: stripCacheCredentials(rivetEnv),
                        })
                } else if (action === "clippy") {
                  code = yield* withNativeCache(
                    "rivet",
                    ["cargo", "clippy", "--locked", "--all-targets", ...extra, "--", "-D", "warnings"],
                    { cwd: rivetCwd, env: rivetEnv },
                  )
                } else {
                  code = yield* withNativeCache(
                    "rivet",
                    ["cargo", "doc", "--locked", "--no-deps", ...extra],
                    { cwd: rivetCwd, env: { ...rivetEnv, RUSTDOCFLAGS: "-D warnings" } },
                  )
                }
                if (code !== 0) return code
              }
            }
            return 0
          }),
          Effect.ignore(removePath(rivetTarget)),
        )

        if (hasHit) {
          return yield* runRivetSuite
        }

        const gateTask = runAsyncCapture(
          [
            "cargo", "run", "--locked", "--release",
            "--manifest-path", "crates/norn-skeleton-guard/Cargo.toml",
            "--target-dir", "crates/norn-skeleton-guard/target",
            "--bin", "norn-gate", "--", ...gateArgs,
          ],
          { cwd, env: { ...env, CARGO_BUILD_JOBS: "2" } },
        )

        const [rivetCode, gateRes] = yield* Effect.all([runRivetSuite, gateTask], { concurrency: "unbounded" })
        if (gateRes.stdout) yield* writeStdout(gateRes.stdout)
        if (gateRes.stderr) yield* writeStderr(gateRes.stderr)
        return rivetCode !== 0 ? rivetCode : gateRes.exitCode
      }),
    )
  })
}

if (import.meta.main) {
  await Effect.runPromise(runMain(runRivetChecks()))
}
