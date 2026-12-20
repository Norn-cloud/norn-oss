import { join } from "node:path"
import {
  type AppError,
  Effect,
  ScriptError,
  currentEnv,
  currentProcess,
  defaultTempRoot,
  ensureDir,
  existsSync,
  removePath,
  runChecked,
  runInherit,
  runMain,
  withTempDir,
  writeFileText,
  writeLine,
} from "./lib/runtime.ts"
import { compilerReportEnv, defaultCargoTargetDir, ensureNextest, prepareInterop } from "./task-env.ts"
import { buildRustNextestFilter, resolveEffectiveTestTier, scanWorkspaceTests } from "./test-tiers.ts"

export function activePackagesFromScope(
  allPackages: readonly string[],
  scopeArgs: readonly string[],
): readonly string[] {
  const excluded = new Set<string>()
  for (let i = 0; i < scopeArgs.length; i += 1) {
    if (scopeArgs[i] === "--exclude" && i + 1 < scopeArgs.length) {
      excluded.add(scopeArgs[++i]!)
    }
  }
  return allPackages.filter(pkg => !excluded.has(pkg))
}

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

        const { tier, profile } = yield* resolveEffectiveTestTier(
          baseEnv.NORN_TEST_TIER,
          baseEnv.NORN_TEST_PROFILE,
        )
        if (scope.length === 0) {
          if (tier === "heavy") {
            return yield* Effect.fail(new ScriptError({ message: `nextest ${shard} heavy tier has no packages`, exitCode: 1 }))
          }
          yield* writeLine(`::notice::nextest ${shard} has no packages in scope; skipping`)
          if (shard === "all" || shard === "shard-1") {
            const junitDir = join(targetDir, "nextest/ci-rest-1")
            yield* ensureDir(junitDir)
            yield* writeFileText(join(junitDir, "junit.xml"), "<testsuites/>\n")
          }
          return 0
        }

        const inventory = tier === "all" ? null : yield* scanWorkspaceTests(cwd)
        const activePackages =
          inventory === null ? undefined : activePackagesFromScope(inventory.rustPackages, scope)
        const tierFilter =
          inventory === null ? null : buildRustNextestFilter(inventory, tier, activePackages)

        const recoverySmoke = tier === "fast" && profile === "pr" && shard === "shard-1" && activePackages?.includes("norn-cell")
        if (tierFilter === "none()") {
          if (tier === "heavy" || recoverySmoke) {
            return yield* Effect.fail(new ScriptError({ message: `nextest ${shard} ${tier} tier selects no tests`, exitCode: 1 }))
          }
          yield* writeLine(
            `::notice::nextest ${shard} tier=${tier} profile=${profile} selects no tests in scope; skipping`,
          )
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
          if (tier === "all") testArgs.push("--no-tests=pass")
        }
        if (tierFilter !== null) {
          yield* writeLine(
            `::notice::nextest ${shard} tier=${tier} profile=${profile} packages=${activePackages?.length ?? 0}`,
          )
          if (tier === "fast") {
            testArgs.push(recoverySmoke ? "--no-tests=fail" : "--no-tests=pass")
          }
          if (tier === "heavy") {
            testArgs.push("--no-tests=fail", "--success-output=immediate")
          }
          testArgs.push("-E", tierFilter)
        }

        yield* ensureNextest(baseEnv)

        let env = compilerReportEnv(shard, baseEnv)
        if (shard === "all") {
          const defaultDir = join(defaultTempRoot(baseEnv), "norn-upstream-fixtures")
          const fixtureDir =
            baseEnv.NORN_UPSTREAM_FIXTURE_DIR ||
            (existsSync(defaultDir) ? defaultDir : yield* prepareInterop(upstream, { cwd, env }))
          env = { ...env, NORN_UPSTREAM_FIXTURE_DIR: fixtureDir }
        } else {
          const fixtureDir = yield* prepareInterop(upstream, { cwd, env })
          env = { ...env, NORN_UPSTREAM_FIXTURE_DIR: fixtureDir }
        }

        if (shard === "all" || shard === "shard-1") {
          yield* removePath(join(targetDir, "nextest/ci-rest-1/junit.xml"))
          const status = yield* runInherit(
            ["cargo", "nextest", "--profile", "ci-rest-1", "run", "--no-fail-fast", ...testArgs, ...selection],
            { cwd, env },
          )
          if (status !== 0 || !recoverySmoke) return status
          return yield* runInherit(
            ["python3", "-B", "scripts/ci/crash_recovery.py", "--smoke", ...scope],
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
