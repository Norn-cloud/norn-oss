import {
  type AppError,
  Effect,
  ScriptError,
  currentEnv,
  currentProcess,
  runCapture,
  runInheritChecked,
  runMain,
  withTempDir,
  writeErrLine,
  writeLine,
} from "./lib/runtime.ts"
import { defaultCargoTargetDir, ensureNextest, prepareInterop, withNativeCache } from "./task-env.ts"

const CANONICAL_PKGS = ["norn-canonical", "norn-ir", "norn-checker", "norn-ui-checker"] as const
const DATAFUSION_PKGS = ["norn-olap-datafusion", "norn-cell", "norn-cell-do"] as const

const DATAFUSION_INPUTS = [
  "crates/norn-olap-datafusion/",
  "crates/norn-cell/src/analytics/",
  "crates/norn-cell/Cargo.toml",
  "crates/norn-cell-do/src/olap.rs",
  "crates/norn-cell-do/src/olap/",
  "crates/norn-cell-do/src/olapd.rs",
  "crates/norn-cell-do/src/olapd/",
  "crates/norn-cell-do/src/bin/norn-olapd.rs",
  "crates/norn-cell-do/src/analytics.rs",
  "crates/norn-cell-do/src/lib.rs",
  "crates/norn-cell-do/Cargo.toml",
  "Cargo.toml",
  "Cargo.lock",
  "scripts/ci/features.ts",
] as const

export function runFeatures(argv: readonly string[]): Effect.Effect<number, AppError> {
  return Effect.gen(function* () {
    const cwd = currentProcess().cwd()
    const env = currentEnv()
    const rawCrates = env.NORN_CI_CRATES ?? ""
    const cratesSet = new Set(rawCrates.trim() ? rawCrates.trim().split(/\s+/) : [])

    let runCanonical = false
    let runDatafusion = false
    if (!rawCrates) {
      runCanonical = true
      runDatafusion = true
    } else if (rawCrates !== "none") {
      runCanonical = CANONICAL_PKGS.some(pkg => cratesSet.has(pkg))
      runDatafusion = DATAFUSION_PKGS.some(pkg => cratesSet.has(pkg))
    }

    const featuresMode =
      env.NORN_CI_FEATURES_MODE ||
      (env.GITHUB_EVENT_NAME === "pull_request" ? "pr" : "full")

    if (featuresMode !== "pr" && featuresMode !== "ci" && featuresMode !== "full") {
      return yield* Effect.fail(
        new ScriptError({ message: `NORN_CI_FEATURES_MODE must be pr, ci, or full, not '${featuresMode}'`, exitCode: 2 }),
      )
    }

    if (featuresMode !== "full") {
      if (runCanonical) {
        yield* writeErrLine(`Skipping non-default canonical feature matrix in ${featuresMode} mode (covered in nightly.yml)`)
        runCanonical = false
      }
      if (env.NORN_CI_BASE && runDatafusion) {
        const baseRes = yield* runCapture(["git", "rev-parse", "--verify", `${env.NORN_CI_BASE}^{commit}`], { cwd, env })
        const baseSha = baseRes.exitCode === 0 ? baseRes.stdout.trim() : ""
        if (baseSha) {
          const diffRes = yield* runCapture(
            ["git", "diff", "--name-only", "--no-renames", `${baseSha}...HEAD`, "--", ...DATAFUSION_INPUTS],
            { cwd, env },
          )
          if (diffRes.exitCode === 0 && !diffRes.stdout.trim()) {
            yield* writeErrLine("DataFusion feature inputs unchanged; skipping datafusion feature matrix")
            runDatafusion = false
          }
        }
      }
    }

    if (argv[0] === "--plan") {
      yield* writeLine(runCanonical || runDatafusion ? "run" : "skip")
      return 0
    }
    if (argv[0] === "--key") {
      yield* writeLine(`canonical=${runCanonical},datafusion=${runDatafusion}`)
      return 0
    }

    const taskEnv = { ...env, CARGO_TARGET_DIR: defaultCargoTargetDir(cwd, env) }
    return yield* withTempDir("norn-moon.", upstream =>
      Effect.gen(function* () {
        if (runCanonical) {
          yield* ensureNextest(taskEnv)
          const fixtureDir = yield* prepareInterop(upstream, { cwd, env: taskEnv })
          const runEnv = { ...taskEnv, NORN_UPSTREAM_FIXTURE_DIR: fixtureDir }
          yield* runInheritChecked(
            [
              "cargo", "nextest", "--profile", "ci", "run", "--locked", "--ignore-default-filter", "--no-fail-fast",
              "-p", "norn-canonical", "-p", "norn-checker", "-p", "norn-ui-checker",
              "--features", "norn-canonical/preserve-order-probe",
            ],
            { cwd, env: runEnv },
          )
          yield* runInheritChecked(
            [
              "cargo", "nextest", "--profile", "ci", "run", "--locked", "--ignore-default-filter", "--no-fail-fast",
              "-p", "norn-canonical", "-p", "norn-ir", "-p", "norn-checker", "-p", "norn-ui-checker",
              "--features", "serde_json/arbitrary_precision",
            ],
            { cwd, env: runEnv },
          )
          yield* runInheritChecked(
            ["cargo", "test", "--locked", "--doc", "-p", "norn-ir", "--features", "serde_json/arbitrary_precision"],
            { cwd, env: runEnv },
          )
        }

        if (runDatafusion) {
          const code = yield* withNativeCache(
            "datafusion-check",
            ["cargo", "check", "--locked", "-p", "norn-api", "--features", "datafusion", "-p", "norn-olap-datafusion"],
            { cwd, env: taskEnv },
          )
          if (code !== 0) return code
        }
        return 0
      }),
    )
  })
}

if (import.meta.main) {
  await Effect.runPromise(runMain(runFeatures(currentProcess().argv.slice(2))))
}
