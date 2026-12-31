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
  runCapture,
  runInherit,
  runMain,
  withTempDir,
  writeFileText,
  writeLine,
} from "./lib/runtime.ts"
import { type CargoFeatureResolver, cargoArgs, shardPackages, workspacePackages } from "./affected.ts"
import { compilerReportEnv, defaultCargoTargetDir, ensureNextest, prepareInterop, stripCacheCredentials } from "./task-env.ts"
import { recordPath, shardExpectedPath, shardRecordPath } from "./test-report.ts"
import { buildRustNextestFilter, resolveEffectiveTestTier, scanWorkspaceTests } from "./test-tiers.ts"

const PACKAGE_NAME_RE = /^[A-Za-z0-9][A-Za-z0-9_-]*$/
const NEXTEST_SHARD_RE = /^([1-9]\d*)\/([1-9]\d*)$/

export interface NextestPartition {
  readonly index: number
  readonly total: number
}

export function parseNextestShard(raw: string | undefined): Effect.Effect<NextestPartition | null, ScriptError> {
  const trimmed = (raw ?? "").trim()
  if (!trimmed) return Effect.succeed(null)
  const m = NEXTEST_SHARD_RE.exec(trimmed)
  if (!m) {
    return Effect.fail(new ScriptError({ message: `invalid NORN_NEXTEST_SHARD ${JSON.stringify(raw)}; expected i/n`, exitCode: 2 }))
  }
  const index = Number.parseInt(m[1]!, 10)
  const total = Number.parseInt(m[2]!, 10)
  if (index < 1 || index > total) {
    return Effect.fail(new ScriptError({ message: `NORN_NEXTEST_SHARD index ${index} out of bounds for total ${total}`, exitCode: 2 }))
  }
  return Effect.succeed({ index, total })
}

export function parseNextestListIds(rawJson: string): Effect.Effect<readonly string[], ScriptError> {
  return Effect.gen(function* () {
    const parsed = yield* Effect.try({
      try: () => JSON.parse(rawJson) as unknown,
      catch: cause => new ScriptError({ message: `failed to parse cargo nextest list JSON: ${String(cause)}`, exitCode: 1 }),
    })
    if (typeof parsed !== "object" || parsed === null || Array.isArray(parsed)) {
      return yield* Effect.fail(new ScriptError({ message: "nextest list JSON must be an object", exitCode: 1 }))
    }
    const suites = (parsed as Record<string, unknown>)["rust-suites"]
    if (typeof suites !== "object" || suites === null || Array.isArray(suites)) {
      return yield* Effect.fail(new ScriptError({ message: "nextest list JSON missing rust-suites object", exitCode: 1 }))
    }
    const ids: string[] = []
    for (const [suiteKey, suiteVal] of Object.entries(suites as Record<string, unknown>)) {
      if (typeof suiteVal !== "object" || suiteVal === null || Array.isArray(suiteVal)) continue
      const suiteObj = suiteVal as Record<string, unknown>
      const binaryId = typeof suiteObj["binary-id"] === "string" ? suiteObj["binary-id"] : suiteKey
      const testcases = suiteObj["testcases"]
      if (typeof testcases !== "object" || testcases === null || Array.isArray(testcases)) continue
      for (const [testName, meta] of Object.entries(testcases as Record<string, unknown>)) {
        if (typeof meta !== "object" || meta === null || Array.isArray(meta)) continue
        const metaObj = meta as Record<string, unknown>
        if (metaObj.ignored === true) continue
        const matchObj = metaObj["filter-match"]
        if (typeof matchObj === "object" && matchObj !== null && !Array.isArray(matchObj)) {
          if ((matchObj as Record<string, unknown>).status !== "matches") continue
        }
        ids.push(`${binaryId} ${testName}`)
      }
    }
    return [...new Set(ids)].sort((a, b) => a.localeCompare(b))
  })
}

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

export function buildNextestListArgs(
  shard: "all" | "shard-1" | "shard-2",
  plan: NextestPlan,
  tierFilter: string | null,
): readonly [string, ...string[]] {
  const nextestProfile = shard === "shard-2" ? "ci" : "ci-rest-1"
  const effectiveFilter = combineNextestFilters(plan.packageFilter, tierFilter)
  const listArgs = ["--message-format", "json", "--no-tests=fail"]
  if (effectiveFilter !== null) {
    listArgs.push("-E", effectiveFilter)
  }
  return [
    "cargo",
    "nextest",
    "--profile",
    nextestProfile,
    "list",
    ...listArgs,
    ...plan.scope,
    "--locked",
    "--ignore-default-filter",
  ]
}

export function buildNextestBuildArgs(
  shard: "all" | "shard-1" | "shard-2",
  plan: NextestPlan,
  tierFilter: string | null,
): readonly [string, ...string[]] {
  const nextestProfile = shard === "shard-2" ? "ci" : "ci-rest-1"
  const effectiveFilter = combineNextestFilters(plan.packageFilter, tierFilter)
  const buildArgs = ["--no-run", "--no-tests=fail"]
  if (effectiveFilter !== null) {
    buildArgs.push("-E", effectiveFilter)
  }
  return [
    "cargo",
    "nextest",
    "--profile",
    nextestProfile,
    "run",
    ...buildArgs,
    ...plan.scope,
    "--locked",
    "--ignore-default-filter",
  ]
}

export function buildNextestRunArgs(
  shard: "all" | "shard-1" | "shard-2",
  plan: NextestPlan,
  tierFilter: string | null,
  partition: NextestPartition | null = null,
): readonly [string, ...string[]] {
  const nextestProfile = shard === "shard-2" ? "ci" : "ci-rest-1"
  const effectiveFilter = combineNextestFilters(plan.packageFilter, tierFilter)
  const testArgs = [partition ? "--no-tests=pass" : "--no-tests=fail"]
  if (effectiveFilter !== null) {
    testArgs.push("-E", effectiveFilter)
  }
  if (partition) {
    testArgs.push("--partition", `hash:${partition.index}/${partition.total}`)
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
        const partition = shard === "shard-2" ? yield* parseNextestShard(baseEnv.NORN_NEXTEST_SHARD) : null
        const junit = join(targetDir, "nextest", nextestProfile, "junit.xml")
        yield* removePath(junit)
        if (partition !== null) {
          const listRes = yield* runCapture(buildNextestListArgs(shard, plan, tierFilter), { cwd, env })
          if (listRes.exitCode !== 0) {
            if (listRes.stderr) yield* writeLine(listRes.stderr)
            return listRes.exitCode
          }
          const expectedIds = yield* parseNextestListIds(listRes.stdout)
          if (expectedIds.length === 0) {
            return yield* Effect.fail(new ScriptError({ message: "nextest list returned zero tests for partitioned shard-2", exitCode: 1 }))
          }
          const expectedFile = yield* shardExpectedPath(cwd, "rust:tests-2", partition.index, partition.total)
          yield* writeFileText(
            expectedFile,
            JSON.stringify({ shard: partition.index, total: partition.total, tests: expectedIds }),
          )
        } else {
          const buildCode = yield* runInherit(buildNextestBuildArgs(shard, plan, tierFilter), { cwd, env })
          if (buildCode !== 0) {
            return buildCode
          }
        }
        const cmd = buildNextestRunArgs(shard, plan, tierFilter, partition)
        const code = yield* runInherit(cmd, { cwd, env: stripCacheCredentials(env) })
        if (partition !== null) {
          const outPath = yield* shardRecordPath(cwd, "rust:tests-2", partition.index, partition.total)
          if (isRegularFile(junit)) {
            yield* writeFileText(outPath, yield* readFileText(junit))
          } else if (code === 0) {
            yield* writeFileText(outPath, "<testsuites/>\n")
          }
        } else if (isRegularFile(junit)) {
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
