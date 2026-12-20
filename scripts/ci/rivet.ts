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
import { defaultCargoTargetDir, ensureTool, nativeCacheEnv, runGate, withNativeCache } from "./task-env.ts"
import { parseTestProfile } from "./test-tiers.ts"

interface Campaign {
  readonly seed: number
  readonly histories: number
  readonly frames: number
}

export function completeRivetCampaign(plan: Campaign, stdout: string, stderr: string): boolean {
  const marker = "RIVET_COVERAGE "
  const reports = stderr.split(/\r?\n/).filter(line => line.startsWith(marker))
  if (reports.length !== 1 || !/^test result: ok\. 1 passed; 0 failed;/m.test(stdout)) return false
  let value: unknown
  try {
    value = JSON.parse(reports[0]!.slice(marker.length))
  } catch {
    return false
  }
  if (!value || typeof value !== "object") return false
  const { seed, pages, publications, accepted, rejected } = value as Record<string, unknown>
  return plan.histories > 0 && plan.frames >= 8 && seed === plan.seed &&
    pages === plan.histories * 6 && publications === plan.histories * 6 &&
    typeof accepted === "number" && Number.isSafeInteger(accepted) && accepted >= plan.frames / 8 &&
    typeof rejected === "number" && Number.isSafeInteger(rejected) && rejected >= plan.frames / 2 &&
    accepted + rejected === plan.frames
}

function runActorHistories(cwd: string, base: EnvMap): Effect.Effect<number, AppError> {
  return Effect.gen(function* () {
    const env = yield* nativeCacheEnv("rivet-test", { cwd, env: base })
    const profile = yield* parseTestProfile(env.NORN_TEST_PROFILE)
    const deep = ["staging", "nightly", "release"].includes(profile)
    const seed = deep ? Number(env.GITHUB_RUN_ID ?? (env.GITHUB_ACTIONS ? NaN : 1)) : 1
    if (!Number.isSafeInteger(seed) || seed < 1) {
      yield* writeStderr("Invalid Rivet campaign seed\n")
      return 1
    }
    const plan = { seed, histories: deep ? 128 : 2, frames: deep ? 100_000 : 256 }
    const stdin = JSON.stringify(plan)
    yield* writeStdout(`RIVET_CAMPAIGN ${stdin}\n`)
    const result = yield* runAsyncCapture(
      ["cargo", "test", "--locked", "--test", "disaggregated_actors", "--",
        "--ignored", "--exact", "history::actor_histories", "--nocapture", "--test-threads=1"],
      { cwd, env, stdin },
    )
    yield* writeStdout(result.stdout)
    yield* writeStderr(result.stderr)
    if (result.exitCode !== 0) return result.exitCode
    if (!completeRivetCampaign(plan, result.stdout, result.stderr)) {
      yield* writeStderr("Missing or incomplete Rivet campaign coverage\n")
      return 1
    }
    return 0
  })
}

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

            const actions = ["clippy", "doc", "test"] as const
            for (const action of actions) {
              for (const extra of featureSets) {
                let code: number
                if (action === "clippy") {
                  code = yield* withNativeCache(
                    "rivet-clippy",
                    ["cargo", "clippy", "--locked", "--all-targets", ...extra, "--", "-D", "warnings"],
                    { cwd: rivetCwd, env: rivetEnv },
                  )
                } else if (action === "doc") {
                  code = yield* withNativeCache(
                    "rivet-doc",
                    ["cargo", "doc", "--locked", "--no-deps", ...extra],
                    { cwd: rivetCwd, env: { ...rivetEnv, RUSTDOCFLAGS: "-D warnings" } },
                  )
                } else {
                  code = yield* withNativeCache(
                    "rivet-test",
                    ["cargo", "test", "--locked", ...extra],
                    { cwd: rivetCwd, env: rivetEnv },
                  )
                }
                if (code !== 0) return code
              }
            }
            return yield* runActorHistories(rivetCwd, rivetEnv)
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
