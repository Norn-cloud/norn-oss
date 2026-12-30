import { join } from "node:path"
import {
  type AppError,
  Effect,
  ScriptError,
  currentEnv,
  currentProcess,
  defaultTempRoot,
  existsSync,
  isRegularFile,
  readFileText,
  removePath,
  runInherit,
  runMain,
  withTempDir,
  writeFileText,
  writeLine,
} from "./lib/runtime.ts"
import { type CargoFeatureResolver, cargoArgs, shardPackages, workspacePackages } from "./affected.ts"
import { compilerReportEnv, defaultCargoTargetDir, ensureNextest, prepareInterop } from "./task-env.ts"
import { recordPath } from "./test-report.ts"
import { buildRustNextestFilter, resolveEffectiveTestTier, scanWorkspaceTests } from "./test-tiers.ts"

const PACKAGE_NAME_RE = /^[A-Za-z0-9][A-Za-z0-9_-]*$/

export interface NextestPlan {
  readonly scope: readonly string[]
  readonly activePackages: readonly string[]
  readonly packageFilter: string | null
}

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

export function buildPackageNextestFilter(packages: readonly string[]): Effect.Effect<string, ScriptError> {
  const unique = [...new Set(packages)].sort()
  if (unique.length === 0) {
    return Effect.fail(new ScriptError({ message: "nextest package filter requires at least one package", exitCode: 1 }))
  }
  for (const pkg of unique) {
    if (!PACKAGE_NAME_RE.test(pkg)) {
      return Effect.fail(new ScriptError({ message: `invalid package name for nextest filter: ${JSON.stringify(pkg)}`, exitCode: 1 }))
    }
  }
  return Effect.succeed(unique.map(pkg => `package(=${pkg})`).join(" | "))
}

export function combineNextestFilters(packageFilter: string | null, tierFilter: string | null): string | null {
  if (packageFilter === null) return tierFilter
  if (tierFilter === null) return packageFilter
  return `(${packageFilter}) & (${tierFilter})`
}

export function resolveNextestPlan(
  shard: "all" | "shard-1" | "shard-2",
  selectedCrates: string,
  root: string,
  opts?: { readonly resolveFeatures?: CargoFeatureResolver },
): Effect.Effect<NextestPlan, AppError> {
  return Effect.gen(function* () {
    const packages = yield* workspacePackages(root)
    const chosen = selectedCrates.trim() ? selectedCrates.trim().split(/\s+/) : []
    const pkgSet = new Set(packages)
    const unknown = [...new Set(chosen.filter(c => !pkgSet.has(c)))].sort()
    if (unknown.length > 0) {
      return yield* Effect.fail(
        new ScriptError({
          message: `NORN_CI_CRATES names packages outside the workspace: ${unknown.join(" ")}`,
          exitCode: 1,
        }),
      )
    }
    const activeSet = yield* shardPackages(new Set(chosen.length > 0 ? chosen : packages), shard)
    if (activeSet.size === 0) {
      return yield* Effect.fail(new ScriptError({ message: `nextest ${shard} was started without a package to test`, exitCode: 1 }))
    }
    const activePackages = [...activeSet].sort()
    const scope = yield* cargoArgs("", root, shard, opts)
    if (scope.length === 0) {
      return yield* Effect.fail(new ScriptError({ message: `nextest ${shard} was started without a package to test`, exitCode: 1 }))
    }
    const packageFilter = chosen.length > 0 ? yield* buildPackageNextestFilter(activePackages) : null
    return { scope, activePackages, packageFilter }
  })
}

export function buildNextestRunArgs(
  shard: "all" | "shard-1" | "shard-2",
  plan: NextestPlan,
  tierFilter: string | null,
): readonly [string, ...string[]] {
  const nextestProfile = shard === "shard-2" ? "ci" : "ci-rest-1"
  const effectiveFilter = combineNextestFilters(plan.packageFilter, tierFilter)
  const testArgs = ["--no-tests=fail"]
  if (effectiveFilter !== null) {
    testArgs.push("-E", effectiveFilter)
  }
  return [
    "cargo",
    "nextest",
    "--profile",
    nextestProfile,
    "run",
    "--no-fail-fast",
    ...testArgs,
    ...plan.scope,
    "--locked",
    "--ignore-default-filter",
  ]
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
        const plan = yield* resolveNextestPlan(shard, baseEnv.NORN_CI_CRATES ?? "", cwd)

        const { tier, profile } = yield* resolveEffectiveTestTier(
          baseEnv.NORN_TEST_TIER,
          baseEnv.NORN_TEST_PROFILE,
        )
        const inventory = tier === "all" ? null : yield* scanWorkspaceTests(cwd)
        const tierFilter =
          inventory === null ? null : buildRustNextestFilter(inventory, tier, plan.activePackages)

        if (baseEnv.NORN_CI_CRATES) {
          yield* writeLine(`::notice::nextest crates (${shard}): ${baseEnv.NORN_CI_CRATES}`)
        }
        if (tierFilter !== null) {
          yield* writeLine(
            `::notice::nextest ${shard} tier=${tier} profile=${profile} packages=${plan.activePackages.length}`,
          )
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

        const nextestProfile = shard === "shard-2" ? "ci" : "ci-rest-1"
        const junit = join(targetDir, "nextest", nextestProfile, "junit.xml")
        yield* removePath(junit)
        const cmd = buildNextestRunArgs(shard, plan, tierFilter)
        const code = yield* runInherit(cmd, { cwd, env })
        if (isRegularFile(junit)) {
          yield* writeFileText(yield* recordPath(cwd, shard === "shard-2" ? "rust:tests-2" : "rust:tests-1"), yield* readFileText(junit))
        }
        return code
      }),
    )
  })
}

if (import.meta.main) {
  await Effect.runPromise(runMain(runRustNextest(currentProcess().argv.slice(2))))
}
