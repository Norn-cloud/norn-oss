import { describe, test } from "bun:test"
import assert from "node:assert/strict"
import { basename, dirname, join, relative, resolve } from "node:path"
import {
  Arbitrary,
  Effect,
  Schema,
  between,
  checkContract,
  checkOracle,
  checkProperty,
  literals,
  matching,
  oneOf,
} from "../../tools/norn-ts/test/property.ts"
import {
  ALWAYS,
  ARCHIVE_SUBSETS,
  CHECKS_LINT,
  CRATE_SCOPED,
  CRATE_TAG,
  DOCS_ONLY_EXCLUDED_PREFIXES,
  GROUPS,
  NATIVE_TEST_SHARDS,
  type MoonProject,
  type MoonTask,
  type MoonTasksMap,
  Plan,
  REPO,
  SHARD_1_CRATES,
  affectedQueryEnv,
  assertCargoTreeFeatureParity,
  assertTransitiveWorkspaceFeatureParity,
  isExpectedNarrowedParityFailure,
  canUseDocsChecks,
  cargoArgs,
  compilerSessions,
  docsOnly,
  isDocsOnly,
  loadPlan,
  mbxBypassWarnings,
  mbxRemoteCacheWarning,
  parseCargoTreeFeatures,
  plannedSelection,
  privateSuiteOwner,
  readCompilerSessions,
  runAffected,
  shardPackages,
  splitLint,
  taskArchives,
  workerPlan,
  workspacePackages,
} from "./affected.ts"
import { resolveNextestPlan } from "./rust-nextest.ts"
import {
  CRATE_FILE_GROUPS,
  END as MOON_CRATES_END,
  lockDrift,
  plan as moonCratesPlan,
  runMoonCrates,
} from "./moon-crates.ts"
import { mbxNamespaceForGroup, stripMbxIncompatibleRustflags } from "./moon-group.ts"
import { assignStudioShards, parseShardSpec, selectStudioShard } from "./studio-shards.ts"
import { CACHE_CREDENTIAL_KEYS, checksCacheEnv, matchesWithNativeCache, nativeCacheEnv, runDocTests, stripCacheCredentials, testRunEnv } from "./task-env.ts"
import {
  chmodSync,
  type AppError,
  Result,
  ScriptError,
  cpuCount,
  currentEnv,
  defaultTempRoot,
  exactEnv,
  isRegularFile,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  rmSync,
  runCapture,
  which,
  writeFileSync,
} from "./lib/runtime.ts"

const BOOL = Arbitrary.schema(Schema.Boolean)
const CRATE_IDS = ["c0", "c1", "c2", "c3", "c4"] as const
const NATIVE2_MEMBERS = ["rust:tests-2", "rust:admission-doctests", "rivet-rust:check", "rust:features"] as const
const CHECKS_MEMBERS = [
  "rust:clippy",
  "guard:clippy",
  "wasm:target",
  "wasm:compare-checker",
  "wasm:compare-cell",
  "authoring:suite",
  "scripts:clients",
] as const
const ALL_TASKS = [
  "rust:format",
  "sdk:test",
  "rust:tests-1",
  ...NATIVE2_MEMBERS,
  ...CHECKS_MEMBERS,
  "rust:doc",
  "rust:doctest",
] as const

function withTempDir<A, E>(prefix: string, use: (dir: string) => Effect.Effect<A, E>): Effect.Effect<A, E> {
  return Effect.acquireUseRelease(
    Effect.sync(() => mkdtempSync(join(currentEnv().TMPDIR || "/tmp", prefix))),
    use,
    dir => Effect.sync(() => rmSync(dir, { recursive: true, force: true })),
  )
}

function writeFile(root: string, rel: string, content: string | Uint8Array): string {
  const target = join(root, rel)
  mkdirSync(dirname(target), { recursive: true })
  writeFileSync(target, content)
  return target
}

function gitRun(cwd: string, args: readonly string[]): Effect.Effect<string, AppError> {
  return Effect.flatMap(
    runCapture(["git", "-c", "user.name=CI", "-c", "user.email=ci@example.invalid", ...args], { cwd }),
    res =>
      res.exitCode === 0
        ? Effect.succeed(res.stdout.trim())
        : Effect.fail(new ScriptError({ message: `git ${args.join(" ")} failed: ${res.stderr}`, exitCode: res.exitCode })),
  )
}

const makeTask = (deps: readonly string[] = [], hasFiles: boolean = true, runInCI?: boolean): MoonTask => ({
  deps: deps.map(target => ({ target })),
  inputGlobs: hasFiles ? { "**/*": {} } : {},
  ...(runInCI !== undefined ? { options: { runInCI } } : {}),
})

const subsetFromMask = <T>(items: readonly T[], mask: number): T[] => items.filter((_, i) => (mask & (1 << i)) !== 0)

function buildSyntheticTasks(opts?: { readonly sharedRunInCI?: boolean; readonly sdkHasFiles?: boolean }): MoonTasksMap {
  return {
    scripts: {
      "core-checks": makeTask(["rust:format", "sdk:test"]),
      "native-1": makeTask(["rust:tests-1"]),
      "native-2": makeTask(NATIVE2_MEMBERS),
      checks: makeTask(CHECKS_MEMBERS),
      docs: makeTask(["rust:doc", "rust:doctest"]),
      clients: makeTask(),
    },
    rust: {
      format: makeTask(),
      shared: makeTask([], true, opts?.sharedRunInCI ?? true),
      "admission-doctests": makeTask(),
      features: makeTask(),
      ...Object.fromEntries([...CRATE_SCOPED].map(name => [name.split(":")[1]!, makeTask()])),
    },
    guard: { clippy: makeTask() },
    "rivet-rust": { check: makeTask() },
    sdk: { test: makeTask([], opts?.sdkHasFiles ?? true) },
    wasm: { target: makeTask(), "compare-checker": makeTask(), "compare-cell": makeTask() },
    authoring: { suite: makeTask() },
  }
}

function decodeDag(prodEdgeMask: number, devEdgeMask: number, changedMask: number) {
  const prodDeps = new Map<string, string[]>(CRATE_IDS.map(id => [id, []]))
  const devDeps = new Map<string, string[]>(CRATE_IDS.map(id => [id, []]))
  let bit = 0
  for (let i = 1; i < CRATE_IDS.length; i += 1) {
    for (let j = 0; j < i; j += 1) {
      if ((prodEdgeMask & (1 << bit)) !== 0) prodDeps.get(CRATE_IDS[i]!)!.push(CRATE_IDS[j]!)
      if ((devEdgeMask & (1 << bit)) !== 0) devDeps.get(CRATE_IDS[i]!)!.push(CRATE_IDS[j]!)
      bit += 1
    }
  }
  const reached = new Set<string>(subsetFromMask(CRATE_IDS, changedMask))
  let grew = true
  while (grew) {
    grew = false
    for (const id of CRATE_IDS) {
      if (!reached.has(id) && prodDeps.get(id)!.some(d => reached.has(d))) {
        reached.add(id)
        grew = true
      }
    }
  }
  return { prodDeps, devDeps, reached }
}

describe("SelectionCorrectness", () => {
  test("Plan crate and target selection matches graph reachability with no hidden work", () =>
    Effect.runPromise(
      withTempDir("aff-sel-", root => {
        for (const id of CRATE_IDS) writeFile(root, `crates/${id}/Cargo.toml`, `[package]\nname = "pkg-${id}"\n`)
        return checkOracle(
          "Plan crates, targets and groups agree with reachability, shard emptiness, file-input and runInCI rules",
          Arbitrary.all({
            full: BOOL,
            sharedAffected: BOOL,
            sharedRunInCI: BOOL,
            sdkHasFiles: BOOL,
            prodEdgeMask: between(0, (1 << 10) - 1),
            devEdgeMask: between(0, (1 << 10) - 1),
            changedMask: between(0, (1 << CRATE_IDS.length) - 1),
            fixtureMask: between(0, (1 << CRATE_IDS.length) - 1),
            shard1Mask: between(0, (1 << CRATE_IDS.length) - 1),
            untestedMask: between(0, (1 << CRATE_IDS.length) - 1),
            taskMask: between(0, (1 << ALL_TASKS.length) - 1),
            testOwnerIdx: between(-1, CRATE_IDS.length - 1),
          }),
          {
            oracle: input =>
              Effect.sync(() => {
                if (!input.full && !input.sharedRunInCI) return { refused: true as const }
                const { devDeps, reached } = decodeDag(input.prodEdgeMask, input.devEdgeMask, input.changedMask)
                const shard1 = new Set(subsetFromMask(CRATE_IDS, input.shard1Mask).map(id => `pkg-${id}`))
                const crates: string[] | null =
                  input.full || input.sharedAffected
                    ? null
                    : (() => {
                        const tested = new Set<string>(reached)
                        for (const id of subsetFromMask(CRATE_IDS, input.fixtureMask)) tested.add(id)
                        if (input.testOwnerIdx >= 0) tested.add(CRATE_IDS[input.testOwnerIdx]!)
                        for (const id of CRATE_IDS) if (devDeps.get(id)!.some(d => reached.has(d))) tested.add(id)
                        return [...tested].map(id => `pkg-${id}`).sort()
                      })()
                const affectedTasks = new Set<string>(subsetFromMask(ALL_TASKS, input.taskMask))
                const members: Readonly<Record<string, readonly string[]>> = {
                  core: ["rust:format", "sdk:test"],
                  "native-1": ["rust:tests-1"],
                  "native-2": NATIVE2_MEMBERS,
                  checks: CHECKS_MEMBERS,
                  docs: ["rust:doc", "rust:doctest"],
                }
                const targetsFor = (group: string): string[] => {
                  if (input.full) return [`scripts:${group}`]
                  const fixed = [...(ALWAYS[group] ?? [])]
                  const fixedSet = new Set(fixed)
                  const empty = new Set<string>()
                  if (crates !== null) {
                    const untested = new Set(subsetFromMask(CRATE_IDS, input.untestedMask).map(id => `pkg-${id}`))
                    const tested = crates.filter(crate => !untested.has(crate))
                    if (!tested.some(c => shard1.has(c))) empty.add("rust:tests-1")
                    if (!tested.some(c => !shard1.has(c))) empty.add("rust:tests-2")
                  }
                  return [
                    ...fixed,
                    ...members[group]!.filter(
                      t =>
                        !fixedSet.has(t) &&
                        !empty.has(t) &&
                        (affectedTasks.has(t) || (t === "sdk:test" && !input.sdkHasFiles)) &&
                        !(CRATE_SCOPED.has(t) && crates !== null && crates.length === 0),
                    ),
                  ]
                }
                const targets = Object.fromEntries(["core", ...GROUPS, "docs"].map(g => [g, targetsFor(g)]))
                return { refused: false as const, crates, targets, groups: GROUPS.filter(g => targets[g]!.length > 0) }
              }),
            subject: input =>
              Effect.gen(function* () {
                const { devDeps, reached } = decodeDag(input.prodEdgeMask, input.devEdgeMask, input.changedMask)
                const projects: MoonProject[] = CRATE_IDS.map(id => ({
                  id,
                  source: `crates/${id}`,
                  config: { tags: [CRATE_TAG], project: { metadata: { devDependsOn: devDeps.get(id)! } } },
                }))
                const tasks = buildSyntheticTasks({ sharedRunInCI: input.sharedRunInCI, sdkHasFiles: input.sdkHasFiles })
                const affectedTasks = new Set<string>(subsetFromMask(ALL_TASKS, input.taskMask))
                if (input.sharedAffected) affectedTasks.add("rust:shared")
                for (const id of subsetFromMask(CRATE_IDS, input.fixtureMask)) affectedTasks.add(`${id}:fixture-inputs`)
                const shard1Crates = new Set(subsetFromMask(CRATE_IDS, input.shard1Mask).map(id => `pkg-${id}`))
                const plan = new Plan(tasks, projects, input.full ? null : affectedTasks, input.full ? null : reached, {
                  root,
                  shard1Crates,
                  untested: new Set(subsetFromMask(CRATE_IDS, input.untestedMask).map(id => `pkg-${id}`)),
                  testOwner: input.testOwnerIdx >= 0 ? CRATE_IDS[input.testOwnerIdx]! : null,
                })
                assert(Result.isFailure(yield* Effect.result(plan.targets("unknown-group"))))
                const cratesRes = yield* Effect.result(plan.crates())
                if (Result.isFailure(cratesRes)) return { refused: true as const }
                const targets: Record<string, readonly string[]> = {}
                for (const g of ["core", ...GROUPS, "docs"]) targets[g] = yield* plan.targets(g)
                return { refused: false as const, crates: cratesRes.success, targets, groups: yield* plan.groups() }
              }),
          },
          { runs: 120 },
        )
      }),
    ))

  test("shard splits partition affected checks and full/affected native-2 targets without loss or duplication", () =>
    Effect.runPromise(
      withTempDir("aff-shards-", root => {
        writeFile(root, "crates/c0/Cargo.toml", '[package]\nname = "pkg-c0"\n')
        const projects: MoonProject[] = [{ id: "c0", source: "crates/c0", config: { tags: [CRATE_TAG] } }]
        const tasks = buildSyntheticTasks()
        const shouldSplitNative2 = (selected: readonly string[]): boolean =>
          selected.includes("rust:tests-2") &&
          (selected.includes("rivet-rust:check") || selected.includes("rust:features"))
        return Effect.gen(function* () {
          const moonYaml = readFileSync(join(REPO, "scripts/moon.yml"), "utf8")
          const native2Block = moonYaml.match(/^  native-2:\n(?:    [^\n]*\n)*?    deps:\n((?:      - "[^"]+"\n)+)/m)
          assert(native2Block, "scripts/moon.yml native-2 deps block must exist")
          const realNative2Deps = [...native2Block[1]!.matchAll(/^      - "([^"]+)"$/gm)].map(m => m[1]!)
          assert.deepEqual(realNative2Deps, [...NATIVE2_MEMBERS])

          for (let mask = 0; mask < 1 << NATIVE2_MEMBERS.length; mask += 1) {
            const fullNative2 = subsetFromMask(NATIVE2_MEMBERS, mask)
            const fullTasks: MoonTasksMap = {
              ...tasks,
              scripts: { ...tasks.scripts!, "native-2": makeTask(fullNative2) },
            }
            const fullPlan = new Plan(fullTasks, projects, null, null, { root })
            assert.deepEqual(yield* fullPlan.groups(), ["native-1", "native-2", "checks"])
            const split = shouldSplitNative2(fullNative2)
            assert.deepEqual(
              yield* fullPlan.groups({ splitChecks: true }),
              split ? ["native-1", "native-tests", "native-aux", "checks"] : ["native-1", "native-2", "checks"],
            )
            const native2Deps = fullPlan.deps("scripts:native-2")
            if (split) {
              const nativeShards = ["native-tests", "native-aux"] as const
              const shardTargets: string[] = []
              for (const shard of nativeShards) {
                const t = yield* fullPlan.targets(shard)
                assert(t.length > 0)
                assert.deepEqual(t, native2Deps.filter(x => t.includes(x)))
                shardTargets.push(...t)
              }
              assert.equal(new Set(shardTargets).size, shardTargets.length)
              assert.deepEqual([...shardTargets].sort(), [...native2Deps].sort())
              assert.deepEqual(shardTargets, [
                ...native2Deps.filter(t => t === "rust:tests-2"),
                ...native2Deps.filter(t => t !== "rust:tests-2"),
              ])
            } else {
              assert.deepEqual(yield* fullPlan.targets("native-2"), ["scripts:native-2"])
              if (!fullNative2.includes("rust:tests-2")) {
                assert(Result.isFailure(yield* Effect.result(fullPlan.targets("native-tests"))))
              }
              if (fullNative2.every(t => t === "rust:tests-2")) {
                assert(Result.isFailure(yield* Effect.result(fullPlan.targets("native-aux"))))
              }
            }
            for (const shard of ["checks-lint", "checks-runtime"]) {
              assert(Result.isFailure(yield* Effect.result(fullPlan.targets(shard))))
            }

            for (const pruneFeatures of [false, true] as const) {
              const plan = new Plan(tasks, projects, new Set(fullNative2), new Set(["c0"]), { root })
              if (pruneFeatures) yield* plan.pruneEmptyFeatures({ planRunner: () => Effect.succeed("skip") })
              const expectedNative2 = pruneFeatures ? fullNative2.filter(t => t !== "rust:features") : fullNative2
              const groups = yield* plan.groups({ splitChecks: true })
              const nativeGroups = groups.filter(g => g.startsWith("native-"))
              assert.deepEqual(
                nativeGroups,
                shouldSplitNative2(expectedNative2)
                  ? ["native-tests", "native-aux"]
                  : expectedNative2.length > 0
                    ? ["native-2"]
                    : [],
              )
              const collected: string[] = []
              for (const g of nativeGroups) {
                const t = yield* plan.targets(g)
                assert(t.length > 0)
                collected.push(...t)
              }
              assert.deepEqual(collected, expectedNative2)
            }
          }

          yield* checkProperty(
            "splitChecks partitions every affected subset of checks alongside native-2 preserving order and collapses when pruned",
            Arbitrary.all({
              checksMask: between(0, (1 << CHECKS_MEMBERS.length) - 1),
              native2Mask: between(0, (1 << NATIVE2_MEMBERS.length) - 1),
              pruneFeatures: BOOL,
            }),
            ({ checksMask, native2Mask, pruneFeatures }) =>
              Effect.gen(function* () {
                const checksSubset = subsetFromMask(CHECKS_MEMBERS, checksMask)
                const native2Subset = subsetFromMask(NATIVE2_MEMBERS, native2Mask)
                const affected = new Set([...checksSubset, ...native2Subset])
                const plan = new Plan(tasks, projects, affected, new Set(["c0"]), { root })
                if (pruneFeatures) yield* plan.pruneEmptyFeatures({ planRunner: () => Effect.succeed("skip") })
                const expectedNative2 = pruneFeatures ? native2Subset.filter(t => t !== "rust:features") : native2Subset
                const groups = yield* plan.groups({ splitChecks: true })
                const perGroup = new Map<string, readonly string[]>()
                for (const g of groups) {
                  const t = yield* plan.targets(g)
                  assert(t.length > 0)
                  perGroup.set(g, t)
                }
                const nativeGroups = groups.filter(g => g.startsWith("native-"))
                assert.deepEqual(
                  nativeGroups,
                  shouldSplitNative2(expectedNative2)
                    ? ["native-tests", "native-aux"]
                    : expectedNative2.length > 0
                      ? ["native-2"]
                      : [],
                )
                assert.deepEqual(nativeGroups.flatMap(g => perGroup.get(g)!), expectedNative2)
                const checkGroups = groups.filter(g => g.startsWith("checks"))
                const checkTargets = checkGroups.flatMap(g => perGroup.get(g)!)
                assert.equal(new Set(checkTargets).size, checkTargets.length)
                assert.deepEqual([...checkTargets].sort(), [...checksSubset].sort())
                for (const g of checkGroups) {
                  const shard = perGroup.get(g)!
                  assert.deepEqual(shard, checksSubset.filter(t => shard.includes(t)))
                }
                assert(checkGroups.length <= 2)
                if (checksSubset.length > 0 && checksSubset.every(t => CHECKS_LINT.has(t))) {
                  assert.deepEqual(checkGroups, ["checks-lint"])
                } else if (splitLint(checksSubset)) {
                  assert.deepEqual(checkGroups, ["checks-runtime", "checks-lint"])
                }
                if (checkGroups.includes("checks-lint")) {
                  assert.deepEqual(perGroup.get("checks-lint"), checksSubset.filter(t => CHECKS_LINT.has(t)))
                }
              }),
            { runs: 160 },
          )
        })
      }),
    ))

  test("cargoArgs and shardPackages partition active workspace crates and reject unknown packages", () =>
    Effect.runPromise(
      withTempDir("aff-cargo-", root => {
        const universe = ["norn-api", "norn-cell", "norn-checker", "norn-ir", "norn-cli"] as const
        for (const name of universe) writeFile(root, `crates/${name}/Cargo.toml`, `[package]\nname = "${name}"\n`)
        return checkOracle(
          "shard-1 and shard-2 disjointly partition active packages, cargoArgs excludes complement, unknown packages fail",
          Arbitrary.all({
            wsMask: between(1, (1 << universe.length) - 1),
            selMask: between(0, (1 << universe.length) - 1),
            shard: literals(["all", "shard-1", "shard-2"]),
            injectUnknown: BOOL,
          }),
          {
            oracle: ({ wsMask, selMask, shard, injectUnknown }) =>
              Effect.sync(() => {
                if (injectUnknown) return { refused: true as const }
                const ws = subsetFromMask(universe, wsMask).sort()
                const chosen = subsetFromMask(ws, selMask)
                const active = chosen.length > 0 ? chosen : ws
                const inShard = new Set(
                  active.filter(p => (shard === "all" ? true : shard === "shard-1" ? SHARD_1_CRATES.has(p) : !SHARD_1_CRATES.has(p))),
                )
                const args = inShard.size === 0 ? [] : ["--workspace", ...ws.filter(p => !inShard.has(p)).flatMap(p => ["--exclude", p])]
                return { refused: false as const, args, partitionCount: active.length }
              }),
            subject: ({ wsMask, selMask, shard, injectUnknown }) =>
              Effect.gen(function* () {
                const ws = subsetFromMask(universe, wsMask).sort()
                writeFile(root, "Cargo.toml", `[workspace]\nmembers = [${ws.map(n => JSON.stringify(`crates/${n}`)).join(", ")}]\n`)
                const chosen = subsetFromMask(ws, selMask)
                const res = yield* Effect.result(
                  cargoArgs((injectUnknown ? [...chosen, "no-such-crate"] : chosen).join(" "), root, shard, {
                    resolveFeatures: () => Effect.succeed(new Map(ws.map(p => [p, []]))),
                  }),
                )
                if (Result.isFailure(res)) return { refused: true as const }
                const activeSet = new Set(chosen.length > 0 ? chosen : ws)
                const s1 = yield* shardPackages(activeSet, "shard-1")
                const s2 = yield* shardPackages(activeSet, "shard-2")
                for (const p of s1) assert(!s2.has(p))
                assert.equal(s1.size + s2.size, activeSet.size)
                return { refused: false as const, args: [...res.success], partitionCount: s1.size + s2.size }
              }),
          },
          { runs: 100 },
        )
      }),
    ))

  test("parseCargoTreeFeatures and cargoArgs emit active-only features, skip cargo tree on full runs, and fail closed", () =>
    Effect.runPromise(
      withTempDir("aff-cargo-tree-", root =>
        Effect.gen(function* () {
          const parsed = yield* parseCargoTreeFeatures(
            [
              "norn-api v0.1.0 (/repo/crates/norn-api)|datafusion,default,http-server,native,scenario-harness",
              "",
              "norn-cell v0.1.0 (/repo/crates/norn-cell)|counters,default,fault-injection,native (*)",
              "norn-cli v0.1.0 (/repo/crates/norn-cli)|default",
              "norn-ir v0.1.0 (/repo/crates/norn-ir)|counters",
              "norn-checker v0.1.0 (/repo/crates/norn-checker)|",
              "norn-cell v0.1.0 (/repo/crates/norn-cell)|native,extra",
              "norn-pipe v0.1.0 (/tmp/pipe|path/a|b/crates/norn-pipe)|alpha,beta",
              "norn-pipe-empty v0.1.0 (/tmp/pipe|path/crates/norn-pipe-empty)|",
              "",
            ].join("\n"),
          )
          assert.deepEqual(parsed.get("norn-api"), ["datafusion", "default", "http-server", "native", "scenario-harness"])
          assert.deepEqual(parsed.get("norn-cell"), ["counters", "default", "extra", "fault-injection", "native"])
          assert.deepEqual(parsed.get("norn-cli"), ["default"])
          assert.deepEqual(parsed.get("norn-ir"), ["counters"])
          assert.deepEqual(parsed.get("norn-checker"), [])
          assert.deepEqual(parsed.get("norn-pipe"), ["alpha", "beta"])
          assert.deepEqual(parsed.get("norn-pipe-empty"), [])

          for (const bad of ["norn-api v0.1.0 without-pipe", "|only-features", "   |missing-pkg"]) {
            const badRes = yield* Effect.result(parseCargoTreeFeatures(bad))
            assert(Result.isFailure(badRes), `expected parseCargoTreeFeatures(${JSON.stringify(bad)}) to fail`)
          }

          const universe = ["norn-api", "norn-cell", "norn-cli", "norn-ir"] as const
          writeFile(
            root,
            "Cargo.toml",
            `[workspace]\nmembers = [${universe.map(n => JSON.stringify(`crates/${n}`)).join(", ")}]\n`,
          )
          for (const name of universe) {
            writeFile(root, `crates/${name}/Cargo.toml`, `[package]\nname = "${name}"\n`)
          }

          const devMap = new Map<string, readonly string[]>([
            ["norn-api", ["datafusion", "default", "http-server", "native", "scenario-harness"]],
            ["norn-cell", ["counters", "default", "fault-injection", "native"]],
            ["norn-cli", ["default"]],
            ["norn-ir", ["counters"]],
          ])
          const noDevMap = new Map<string, readonly string[]>([
            ["norn-api", ["datafusion", "default", "http-server", "native", "scenario-harness"]],
            ["norn-cell", ["default", "native"]],
            ["norn-cli", ["default"]],
            ["norn-ir", []],
          ])

          let calls = 0
          const resolver = (_r: string, includeDev: boolean) => {
            calls += 1
            return Effect.succeed(includeDev ? devMap : noDevMap)
          }

          const fullArgs = yield* cargoArgs("", root, "all", { resolveFeatures: resolver })
          assert.deepEqual(fullArgs, ["--workspace"])
          assert.equal(calls, 0)

          const apiDev = yield* cargoArgs("norn-api", root, "all", { includeDev: true, resolveFeatures: resolver })
          assert.equal(calls, 1)
          assert.deepEqual(apiDev, [
            "--workspace",
            "--exclude", "norn-cell",
            "--exclude", "norn-cli",
            "--exclude", "norn-ir",
            "--features", "norn-api/datafusion,norn-api/http-server,norn-api/native,norn-api/scenario-harness",
          ])

          const irDev = yield* cargoArgs("norn-ir", root, "all", { includeDev: true, resolveFeatures: resolver })
          assert.deepEqual(irDev.slice(-2), ["--features", "norn-ir/counters"])

          const irNoDev = yield* cargoArgs("norn-ir", root, "all", { includeDev: false, resolveFeatures: resolver })
          assert(!irNoDev.includes("--features"))

          const cliOnly = yield* cargoArgs("norn-cli", root, "all", { includeDev: true, resolveFeatures: resolver })
          assert(!cliOnly.includes("--features"))

          const missingCrate = yield* Effect.result(
            cargoArgs("norn-api", root, "all", {
              resolveFeatures: () => Effect.succeed(new Map([["norn-cli", ["default"]]])),
            }),
          )
          assert(Result.isFailure(missingCrate))

          const resolverFails = yield* Effect.result(
            cargoArgs("norn-api", root, "all", {
              resolveFeatures: () => Effect.fail(new ScriptError({ message: "boom", exitCode: 1 })),
            }),
          )
          assert(Result.isFailure(resolverFails))

          const badFlag = yield* Effect.result(runAffected(["cargo-args", "--unknown-flag"], { root, env: {} }))
          assert(Result.isFailure(badFlag))
          assert(badFlag.failure instanceof ScriptError)
          assert.equal(badFlag.failure.exitCode, 2)

          const seenIncludeDev: boolean[] = []
          const captureStdout = <A, E>(eff: Effect.Effect<A, E>) =>
            Effect.gen(function* () {
              let out = ""
              const origWrite = process.stdout.write.bind(process.stdout)
              process.stdout.write = ((chunk: string | Uint8Array) => {
                out += typeof chunk === "string" ? chunk : Buffer.from(chunk).toString("utf8")
                return true
              }) as typeof process.stdout.write
              const value = yield* Effect.ensuring(
                eff,
                Effect.sync(() => {
                  process.stdout.write = origWrite
                }),
              )
              return { value, stdout: out }
            })
          const cliDev = yield* captureStdout(
            runAffected(["cargo-args"], {
              root,
              env: { NORN_CI_CRATES: "norn-ir" },
              resolveFeatures: (_r, includeDev) => {
                seenIncludeDev.push(includeDev)
                return Effect.succeed(includeDev ? devMap : noDevMap)
              },
            }),
          )
          assert.equal(cliDev.value, 0)
          assert.deepEqual(cliDev.stdout.trim().split("\n"), [
            "--workspace",
            "--exclude",
            "norn-api",
            "--exclude",
            "norn-cell",
            "--exclude",
            "norn-cli",
            "--features",
            "norn-ir/counters",
          ])
          const cliNoDev = yield* captureStdout(
            runAffected(["cargo-args", "--no-dev"], {
              root,
              env: { NORN_CI_CRATES: "norn-ir" },
              resolveFeatures: (_r, includeDev) => {
                seenIncludeDev.push(includeDev)
                return Effect.succeed(includeDev ? devMap : noDevMap)
              },
            }),
          )
          assert.equal(cliNoDev.value, 0)
          assert.deepEqual(cliNoDev.stdout.trim().split("\n"), [
            "--workspace",
            "--exclude",
            "norn-api",
            "--exclude",
            "norn-cell",
            "--exclude",
            "norn-cli",
          ])
          assert.deepEqual(seenIncludeDev, [true, false])

          const expectedParityMap = new Map<string, readonly string[]>([
            ["norn-api", ["native"]],
            ["norn-ir", []],
            ["norn-cli", []],
          ])
          yield* assertCargoTreeFeatureParity(
            expectedParityMap,
            new Set(["norn-api", "norn-ir"]),
            new Map<string, readonly string[]>([
              ["norn-api", ["native"]],
              ["norn-ir", []],
            ]),
            "exact match",
          )
          const wrongMembership = yield* Effect.result(
            assertCargoTreeFeatureParity(
              expectedParityMap,
              new Set(["norn-api", "norn-ir"]),
              new Map<string, readonly string[]>([
                ["norn-api", ["native"]],
                ["norn-cli", []],
              ]),
              "equal cardinality wrong membership",
            ),
          )
          assert(Result.isFailure(wrongMembership))

          const withHeaders = yield* parseCargoTreeFeatures(
            [
              "norn-tests-runtime v0.1.0 (/repo/crates/norn-tests-runtime)|default,native",
              "[dev-dependencies]",
              "norn-cell v0.1.0 (/repo/crates/norn-cell)|counters,default,fault-injection,native",
              "[build-dependencies]",
              "cc v1.0.0|",
            ].join("\n"),
            { allowSectionHeaders: true },
          )
          assert.deepEqual(withHeaders.get("norn-cell"), ["counters", "default", "fault-injection", "native"])
          assert(Result.isFailure(yield* Effect.result(parseCargoTreeFeatures("[dev-dependencies]\nnorn-cell v0.1.0|"))))
        }),
      ),
    ))

  test("assertTransitiveWorkspaceFeatureParity and resolveNextestPlan preserve main shard scopes across shard-1 and shard-2", () =>
    Effect.runPromise(
      Effect.gen(function* () {
        const packages = yield* workspacePackages(REPO)
        const wsSet = new Set(["norn-api", "norn-authz", "norn-canonical", "norn-cell", "norn-ir"])
        const baseline = new Map<string, readonly string[]>([
          ["norn-api", ["datafusion", "default", "http-server", "native", "scenario-harness"]],
          ["norn-authz", ["cedar", "default"]],
          ["norn-canonical", ["counters"]],
          ["norn-cell", ["counters", "default", "fault-injection", "native"]],
          ["norn-ir", ["counters"]],
        ])

        const exactIgnored = yield* assertTransitiveWorkspaceFeatureParity(
          baseline,
          new Map<string, readonly string[]>([
            ["norn-canonical", ["counters"]],
            ["norn-cell", ["counters", "default", "fault-injection", "native"]],
            ["norn-ir", ["counters"]],
            ["serde", ["derive", "std"]],
          ]),
          wsSet,
          "matching transitive subset with external crates",
        )
        assert.deepEqual(exactIgnored, [])

        const defaultIgnored = yield* assertTransitiveWorkspaceFeatureParity(
          baseline,
          new Map<string, readonly string[]>([
            ["norn-authz", ["cedar"]],
            ["norn-canonical", ["counters"]],
            ["norn-ir", ["counters"]],
          ]),
          wsSet,
          "ignoreDefaultFeature tolerates default-only difference",
          { ignoreDefaultFeature: true },
        )
        assert.deepEqual(defaultIgnored, ["norn-authz"])

        const mismatched = yield* Effect.result(
          assertTransitiveWorkspaceFeatureParity(
            baseline,
            new Map<string, readonly string[]>([
              ["norn-canonical", []],
              ["norn-cell", ["fault-injection", "native"]],
              ["norn-ir", []],
            ]),
            wsSet,
            "narrowed shard-2 drift",
          ),
        )
        assert(Result.isFailure(mismatched))
        assert(mismatched.failure.message.includes("norn-canonical: got [], expected [counters]"))
        assert(mismatched.failure.message.includes("norn-cell: got [fault-injection,native], expected [counters,default,fault-injection,native]"))
        assert(mismatched.failure.message.includes("norn-ir: got [], expected [counters]"))
        assert.equal(isExpectedNarrowedParityFailure(mismatched.failure.message), true)

        const unrelatedMismatch = yield* Effect.result(
          assertTransitiveWorkspaceFeatureParity(
            baseline,
            new Map<string, readonly string[]>([["norn-authz", []]]),
            wsSet,
            "unrelated crate drift",
          ),
        )
        assert(Result.isFailure(unrelatedMismatch))
        assert.equal(isExpectedNarrowedParityFailure(unrelatedMismatch.failure.message), false)

        const missingFromBaseline = yield* Effect.result(
          assertTransitiveWorkspaceFeatureParity(
            new Map<string, readonly string[]>([["norn-ir", ["counters"]]]),
            new Map<string, readonly string[]>([["norn-canonical", ["counters"]]]),
            wsSet,
            "missing baseline crate",
          ),
        )
        assert(Result.isFailure(missingFromBaseline))
        assert.equal(isExpectedNarrowedParityFailure(missingFromBaseline.failure.message), false)

        const emptyWorkspace = yield* Effect.result(
          assertTransitiveWorkspaceFeatureParity(
            baseline,
            new Map<string, readonly string[]>([["serde", ["std"]]]),
            wsSet,
            "no workspace crates in actual",
          ),
        )
        assert(Result.isFailure(emptyWorkspace))
        assert.equal(isExpectedNarrowedParityFailure(emptyWorkspace.failure.message), false)

        const syntheticFeatures = new Map<string, readonly string[]>(
          packages.map(pkg => [
            pkg,
            pkg === "norn-cell"
              ? ["counters", "default", "fault-injection", "native"]
              : pkg === "norn-ir" || pkg === "norn-canonical"
                ? ["counters"]
                : pkg === "norn-api"
                  ? ["datafusion", "default", "http-server", "native", "scenario-harness"]
                  : [],
          ]),
        )
        const resolver = () => Effect.succeed(syntheticFeatures)
        const shard1Scope = yield* cargoArgs("", REPO, "shard-1", { includeDev: true, resolveFeatures: resolver })
        const shard2Scope = yield* cargoArgs("", REPO, "shard-2", { includeDev: true, resolveFeatures: resolver })
        const shard1Crates = packages.filter(p => SHARD_1_CRATES.has(p))
        const shard2Crates = packages.filter(p => !SHARD_1_CRATES.has(p))

        const subsetArb = (pool: readonly string[]) =>
          Arbitrary.array(BOOL, { minLength: pool.length, maxLength: pool.length }).pipe(
            Arbitrary.map(flags => {
              const picked = pool.filter((_, idx) => flags[idx] === true)
              return picked.length > 0 ? picked : [pool[0]!]
            }),
          )

        yield* checkProperty(
          "resolveNextestPlan keeps main shard-1 cargoArgs scope for every affected shard-1 subset",
          subsetArb(shard1Crates),
          picked =>
            Effect.gen(function* () {
              const plan = yield* resolveNextestPlan("shard-1", picked.join(" "), REPO, { resolveFeatures: resolver })
              assert.deepEqual(plan.scope, shard1Scope)
              assert.deepEqual(plan.activePackages, [...picked].sort())
            }),
          { runs: 16 },
        )

        yield* checkProperty(
          "resolveNextestPlan keeps main shard-2 cargoArgs scope for every affected shard-2 subset",
          subsetArb(shard2Crates),
          picked =>
            Effect.gen(function* () {
              const plan = yield* resolveNextestPlan("shard-2", picked.join(" "), REPO, { resolveFeatures: resolver })
              assert.deepEqual(plan.scope, shard2Scope)
              assert.deepEqual(plan.activePackages, [...picked].sort())
            }),
          { runs: 24 },
        )
      }),
    ))

  test("affectedQueryEnv strips task inputEnv keys, isDocsOnly enforces markdown exclusions, and loadPlan short-circuits shared", () =>
    Effect.runPromise(
      checkOracle(
        "affectedQueryEnv removes only declared inputEnv keys and isDocsOnly accepts only non-excluded markdown paths",
        Arbitrary.all({
          envKeys: Arbitrary.array(literals(["CI", "RUSTFLAGS", "NORN_CI_BASE", "PATH", "HOME", "GITHUB_ACTIONS"]), { minLength: 1, maxLength: 6 }),
          inputKeys: Arbitrary.array(literals(["CI", "RUSTFLAGS", "NORN_CI_BASE", "NORN_CI_TOOLCHAIN"]), { minLength: 0, maxLength: 4 }),
          paths: Arbitrary.array(
            oneOf(
              literals(["", "   "]),
              Arbitrary.map(matching(/^[a-z]{2,6}$/), s => `docs/${s}.md`),
              Arbitrary.map(matching(/^[a-z]{2,6}$/), s => `./crates/norn-ir/${s}.md`),
              Arbitrary.map(matching(/^[a-z]{2,6}$/), s => `docs\\nested\\${s}.md`),
              Arbitrary.map(literals(DOCS_ONLY_EXCLUDED_PREFIXES), p => `${p}README.md`),
              literals(["crates/norn-ir/src/lib.rs", "Cargo.toml", "moon.yml", "scripts/ci/affected.ts"]),
            ),
            { minLength: 0, maxLength: 6 },
          ),
        }),
        {
          oracle: ({ envKeys, inputKeys, paths }) =>
            Effect.sync(() => {
              const env = Object.fromEntries(envKeys.map(k => [k, `val-${k}`]))
              const stripped = new Set<string>(inputKeys)
              const filtered = Object.fromEntries(Object.entries(env).filter(([k]) => !stripped.has(k)))
              const nonEmpty = paths.map(p => p.trim()).filter(p => p.length > 0)
              const docs =
                nonEmpty.length > 0 &&
                nonEmpty.every(p => {
                  const norm = p.replaceAll("\\", "/").replace(/^(?:\.\/)+/, "")
                  return norm.endsWith(".md") && !DOCS_ONLY_EXCLUDED_PREFIXES.some(pref => norm.startsWith(pref))
                })
              return { filtered, docs }
            }),
          subject: ({ envKeys, inputKeys, paths }) =>
            Effect.gen(function* () {
              const env = Object.fromEntries(envKeys.map(k => [k, `val-${k}`]))
              const filtered = affectedQueryEnv(env, { rust: { check: { inputEnv: inputKeys } } })
              const docs = isDocsOnly(paths)
              const calls: string[] = []
              const baseTasks = buildSyntheticTasks()
              const sharedPlan = yield* loadPlan({
                env: { ...currentEnv(), NORN_CI_SCOPE: "affected", NORN_CI_BASE: "HEAD" },
                moonQuery: args => {
                  calls.push(args[0]!)
                  return Effect.succeed(
                    calls.length === 1
                      ? { tasks: baseTasks }
                      : { tasks: { rust: { shared: { target: "rust:shared" }, "tests-1": { target: "rust:tests-1" } } } },
                  )
                },
              })
              assert.deepEqual(calls, ["tasks", "tasks"])
              assert.equal(yield* sharedPlan.crates(), null)
              assert(Result.isFailure(yield* Effect.result(loadPlan({ env: { NORN_CI_SCOPE: "bogus" } }))))
              assert(
                Result.isFailure(
                  yield* Effect.result(loadPlan({ env: { NORN_CI_SCOPE: "affected" }, moonQuery: () => Effect.succeed({ tasks: baseTasks }) })),
                ),
              )
              return { filtered, docs }
            }),
        },
        { runs: 60 },
      ),
    ))

  test("privateSuiteOwner narrows only unshared single-file test edits and docsOnly respects scope and git diff", () =>
    Effect.runPromise(
      checkProperty(
        "privateSuiteOwner returns owner iff one unshared suite module changed; docsOnly requires affected scope and markdown-only diff",
        Arbitrary.all({
          modName: matching(/^[a-z]{3,7}$/),
          sharedRef: BOOL,
          extraEdit: BOOL,
          scope: literals(["affected", "full"]),
          docsCommit: BOOL,
        }),
        ({ modName, sharedRef, extraEdit, scope, docsCommit }) =>
          withTempDir("aff-git-", root =>
            Effect.gen(function* () {
              writeFile(root, "crates/mid/Cargo.toml", '[package]\nname = "pkg-mid"\n[[test]]\npath = "tests/suites.rs"\n')
              writeFile(root, "crates/mid/tests/suites.rs", `mod ${modName};\n`)
              writeFile(root, `crates/mid/tests/${modName}.rs`, "// base\n")
              writeFile(root, "crates/leaf/Cargo.toml", '[package]\nname = "pkg-leaf"\n')
              writeFile(root, "crates/leaf/src/lib.rs", sharedRef ? `#[path = "../../mid/tests/${modName}.rs"] mod ${modName};\n` : "pub fn ok() {}\n")
              writeFile(root, "README.md", "# Base\n")
              const projects: MoonProject[] = [
                { id: "mid", source: "crates/mid", config: { tags: [CRATE_TAG] } },
                { id: "leaf", source: "crates/leaf", config: { tags: [CRATE_TAG] } },
              ]
              yield* gitRun(root, ["init", "-q"])
              yield* gitRun(root, ["add", "."])
              yield* gitRun(root, ["commit", "-qm", "base"])
              const base = yield* gitRun(root, ["rev-parse", "HEAD"])
              if (docsCommit) {
                writeFile(root, "docs/guide.md", "# Guide\n")
              } else {
                writeFile(root, `crates/mid/tests/${modName}.rs`, "// updated\n")
                if (extraEdit) writeFile(root, "crates/leaf/src/extra.rs", "pub fn extra() {}\n")
              }
              yield* gitRun(root, ["add", "."])
              yield* gitRun(root, ["commit", "-qm", "change"])
              assert.equal(yield* privateSuiteOwner(base, projects, root), !docsCommit && !sharedRef && !extraEdit ? "mid" : null)
              assert.equal(yield* docsOnly(root, { NORN_CI_SCOPE: scope, NORN_CI_BASE: base }), scope === "affected" && docsCommit)
            }),
          ),
        { runs: 14 },
      ),
    ))
})

describe("CacheIsolationAndTrust", () => {
  test("the docs shortcut cannot skip any selected core task", () => {
    const guards = ["scripts:secrets", "scripts:guards"]
    assert(canUseDocsChecks(guards))
    for (const target of ["sdk:test", "reconcile:test", "rust:format", "other:test"]) {
      assert(!canUseDocsChecks([...guards, target]))
    }
  })

  test("workerPlan and plannedSelection bind PR selections to checkout and refuse tampering", () =>
    Effect.runPromise(
      withTempDir("aff-worker-", root =>
        Effect.gen(function* () {
          writeFile(root, "crates/c0/Cargo.toml", '[package]\nname = "pkg-c0"\n')
          yield* gitRun(root, ["init", "-q"])
          yield* gitRun(root, ["add", "."])
          yield* gitRun(root, ["commit", "-qm", "base"])
          const head = yield* gitRun(root, ["rev-parse", "HEAD"])
          const projects: MoonProject[] = [{ id: "c0", source: "crates/c0", config: { tags: [CRATE_TAG] } }]
          const tasks = buildSyntheticTasks()

          yield* checkContract(
            "plannedSelection accepts only untampered matching-checkout affected plans",
            Arbitrary.all({
              baseSha: matching(/^[0-9a-f]{12}$/),
              changedCrate: BOOL,
              withClippy: BOOL,
              withTests2: BOOL,
              mutation: literals(["valid", "full-scope", "wrong-head", "wrong-base", "drop-always", "bad-target", "bad-crates", "empty-targets", "bad-json"]),
            }),
            input =>
              Effect.gen(function* () {
                const affected = new Set<string>([...(input.withClippy ? ["rust:clippy"] : []), ...(input.withTests2 ? ["rust:tests-2"] : [])])
                const plan = new Plan(tasks, projects, affected, new Set(input.changedCrate ? ["c0"] : []), { root })
                const groups = yield* plan.groups()
                const baseEnv: Record<string, string> = { ...currentEnv(), NORN_CI_SCOPE: "affected", GITHUB_SHA: head, NORN_CI_BASE: input.baseSha }
                const rawSelection = yield* workerPlan(plan, groups, baseEnv)
                const parsed = JSON.parse(rawSelection) as { head: string; base: string; crates: string; targets: Record<string, string[]> }
                const envOverrides: Readonly<Record<typeof input.mutation, Record<string, string>>> = {
                  valid: {},
                  "full-scope": { NORN_CI_SCOPE: "full" },
                  "wrong-head": { NORN_CI_SELECTION: JSON.stringify({ ...parsed, head: "0".repeat(40) }) },
                  "wrong-base": { NORN_CI_BASE: "ffffffffffff" },
                  "drop-always": { NORN_CI_SELECTION: JSON.stringify({ ...parsed, targets: { ...parsed.targets, core: ["scripts:secrets"] } }) },
                  "bad-target": { NORN_CI_SELECTION: rawSelection.replace("scripts:guards", "--skip") },
                  "bad-crates": { NORN_CI_SELECTION: JSON.stringify({ ...parsed, crates: "pkg-c0;rm" }) },
                  "empty-targets": { NORN_CI_SELECTION: JSON.stringify({ ...parsed, targets: { ...parsed.targets, core: [] } }) },
                  "bad-json": { NORN_CI_SELECTION: "{truncated" },
                }
                const env: Record<string, string> = { ...baseEnv, NORN_CI_SELECTION: rawSelection, ...envOverrides[input.mutation] }
                const expectedCore = [parsed.crates, ...(yield* plan.targets("core"))]
                const coreResult = yield* Effect.result(plannedSelection("core", { env, root }))
                const groupResults: (readonly [Result.Result<readonly string[] | null, AppError>, readonly string[]])[] = []
                for (const g of groups) {
                  groupResults.push([yield* Effect.result(plannedSelection(g, { env, root })), [parsed.crates, ...(yield* plan.targets(g))]])
                }
                return { coreResult, expectedCore, groupResults }
              }),
            (input, out) =>
              Effect.sync(() => {
                if (input.mutation === "full-scope") {
                  assert(Result.isSuccess(out.coreResult) && out.coreResult.success === null)
                  return
                }
                if (input.mutation === "valid") {
                  assert(Result.isSuccess(out.coreResult))
                  assert.deepEqual(out.coreResult.success, out.expectedCore)
                  for (const [got, expected] of out.groupResults) {
                    assert(Result.isSuccess(got))
                    assert.deepEqual(got.success, expected)
                  }
                  return
                }
                assert(Result.isFailure(out.coreResult))
              }),
            { runs: 80 },
          )
        }),
      ),
    ))

  test("taskArchives isolates the lint subset and fails closed on corrupt state", () =>
    Effect.runPromise(
      checkOracle(
        "taskArchives selects only valid referenced outputs per subset and returns empty on full-cache state corruption",
        Arbitrary.all({
          entries: Arbitrary.array(
            Arbitrary.all({
              target: literals(["rust:clippy", "wasm:target", "wasm:cell-conformance", "wasm:cell", "rust:native", "scripts:guards"]),
              state: literals(["valid", "failed-exit", "wrong-target", "bad-hash", "missing-tar", "corrupt-json"]),
              digestSeed: oneOf(literals(["0000", "1111", "2222"]), matching(/^[0-9a-f]{4}$/)),
            }),
            { minLength: 1, maxLength: 8 },
          ),
          staleCount: between(0, 3),
        }),
        {
          oracle: ({ entries, staleCount }) =>
            Effect.sync(() => {
              const finalEntries = [...new Map(entries.map(e => [e.target, e])).values()]
              const anyCorrupt = finalEntries.some(e => e.state === "corrupt-json")
              const present = new Set([
                ...Array.from({ length: staleCount }, (_, i) => String(i).repeat(64)),
                ...finalEntries.filter(e => ["valid", "failed-exit", "wrong-target"].includes(e.state)).map(e => e.digestSeed.repeat(16)),
              ])
              const validFor = (subset?: "lint") => {
                if (!subset && anyCorrupt) return []
                return [
                  ...new Set(
                    finalEntries
                      .filter(e => !subset || ARCHIVE_SUBSETS[subset].has(e.target))
                      .filter(e => (e.state === "valid" || e.state === "missing-tar") && present.has(e.digestSeed.repeat(16)))
                      .map(e => `${e.digestSeed.repeat(16)}.tar.gz`),
                  ),
                ].sort()
              }
              return { all: validFor(), lint: validFor("lint") }
            }),
          subject: ({ entries, staleCount }) =>
            withTempDir("aff-arch-", root =>
              Effect.sync(() => {
                const cache = join(root, ".moon/cache")
                for (let i = 0; i < staleCount; i += 1) writeFile(cache, `outputs/${String(i).repeat(64)}.tar.gz`, "stale")
                for (const e of new Map(entries.map(item => [item.target, item])).values()) {
                  const [proj, task] = e.target.split(":") as [string, string]
                  const stateRel = `states/${proj}/${task}/lastRun.json`
                  const hash = e.digestSeed.repeat(16)
                  if (e.state === "corrupt-json") {
                    writeFile(cache, stateRel, "{corrupt")
                    continue
                  }
                  writeFile(
                    cache,
                    stateRel,
                    JSON.stringify({
                      exitCode: e.state === "failed-exit" ? 1 : 0,
                      target: e.state === "wrong-target" ? "other:task" : e.target,
                      hash: e.state === "bad-hash" ? "not-a-sha256" : hash,
                    }),
                  )
                  if (e.state !== "missing-tar" && e.state !== "bad-hash") writeFile(cache, `outputs/${hash}.tar.gz`, "archive")
                }
                return { all: taskArchives(cache), lint: taskArchives(cache, "lint") }
              }),
            ),
        },
        { runs: 80 },
      ),
    ))

  test("checksCacheEnv and nativeCacheEnv preserve permissions and gate namespace splits on base writers", () =>
    Effect.runPromise(
      withTempDir("aff-ns-", root =>
        Effect.gen(function* () {
          writeFile(root, "scripts/ci/task-env.ts", "// legacy\n")
          writeFile(root, "scripts/ci/wasm-build.ts", "// legacy\n")
          writeFile(root, "crates/norn-checker-wasm/moon.yml", "# legacy\n")
          writeFile(root, "scripts/ci/rivet.ts", "// legacy\n")
          writeFile(root, "scripts/ci/features.ts", "// legacy\n")
          yield* gitRun(root, ["init", "-q"])
          yield* gitRun(root, ["add", "."])
          yield* gitRun(root, ["commit", "-qm", "unseeded"])
          const unseeded = yield* gitRun(root, ["rev-parse", "HEAD"])

          writeFile(root, "scripts/ci/task-env.ts", "export function withChecksCache(\n")
          writeFile(root, "scripts/ci/wasm-build.ts", "withChecksCache(\n")
          writeFile(root, "crates/norn-checker-wasm/moon.yml", "with-checks-cache wasm-target\n")
          writeFile(root, "scripts/ci/rivet.ts", 'withNativeCache(\n  "rivet",\n)\n')
          writeFile(root, "scripts/ci/features.ts", 'withNativeCache(\n  "datafusion-check",\n)\n')
          yield* gitRun(root, ["add", "."])
          yield* gitRun(root, ["commit", "-qm", "seeded"])
          const seeded = yield* gitRun(root, ["rev-parse", "HEAD"])
          const hostEnoughCpus = cpuCount(currentEnv()) >= 8

          yield* checkProperty(
            "mbxNamespaceForGroup isolates native-aux from native-tests, shares checks across shards, and routes aux-only native-2 to native-aux",
            Arbitrary.all({
              requestedGroup: literals([
                "core",
                "native-1",
                "native-2",
                "native-tests",
                "native-aux",
                "checks",
                "checks-lint",
                "checks-runtime",
                "docs",
              ]),
              targets: Arbitrary.array(
                literals([
                  "scripts:native-2",
                  "rust:tests-2",
                  "rust:admission-doctests",
                  "rivet-rust:check",
                  "rust:features",
                  "rust:clippy",
                ]),
                { minLength: 0, maxLength: 4 },
              ),
            }),
            ({ requestedGroup, targets }) =>
              Effect.sync(() => {
                const ns = mbxNamespaceForGroup(requestedGroup, targets)
                const auxNs = mbxNamespaceForGroup("native-aux", targets)
                const testsNs = mbxNamespaceForGroup("native-tests", targets)
                assert.notEqual(auxNs, testsNs)
                if (
                  requestedGroup === "checks-lint" ||
                  requestedGroup === "checks-runtime"
                ) {
                  assert.equal(ns, mbxNamespaceForGroup("checks", targets))
                } else if (requestedGroup === "native-tests") {
                  assert.equal(ns, "norn-oss-native-2")
                } else if (requestedGroup === "native-aux") {
                  assert.equal(ns, "norn-oss-native-aux")
                } else if (requestedGroup === "native-2") {
                  const hasTests = targets.length === 0 || targets.includes("rust:tests-2") || targets.includes("scripts:native-2")
                  assert.equal(ns, hasTests ? testsNs : auxNs)
                } else {
                  assert.equal(ns, `norn-oss-${requestedGroup}`)
                }
              }),
            { runs: 80 },
          )

          yield* checkProperty(
            "cache env helpers never escalate mode, leave custom namespaces alone, and split CI namespaces iff full or seeded",
            Arbitrary.all({
              kind: literals(["checks", "native"]),
              checksLane: literals(["lint", "cell", "checker", "demo", "wasm-target", "wasm-release", "wasm-cell"]),
              nativeLane: literals(["rivet", "datafusion-check"]),
              nativeBaseNs: literals(["norn-oss-native-aux", "norn-oss-native-2"]),
              namespaceKind: literals(["ci", "custom", "empty"]),
              mode: literals(["read-only", "read-write"]),
              scope: literals(["full", "affected"]),
              baseKind: literals(["seeded", "unseeded", "missing"]),
              presetJobs: literals(["", "2"]),
              presetReport: BOOL,
            }),
            c =>
              Effect.gen(function* () {
                const isChecks = c.kind === "checks"
                const lane = isChecks ? c.checksLane : c.nativeLane
                const ciNs = isChecks ? "norn-oss-checks" : c.nativeBaseNs
                const namespace = c.namespaceKind === "ci" ? ciNs : c.namespaceKind === "custom" ? "custom-ns" : ""
                const baseVal = c.baseKind === "seeded" ? seeded : c.baseKind === "unseeded" ? unseeded : ""
                const reportsDir = join(root, "reports")
                const env: Record<string, string> = {
                  PATH: currentEnv().PATH ?? "",
                  MBX_REMOTE_MODE: c.mode,
                  NORN_CI_SCOPE: c.scope,
                  CARGO_TARGET_DIR: "custom-target",
                  NORN_CI_MBX_REPORTS: reportsDir,
                  ...(namespace ? { MBX_REMOTE_NAMESPACE: namespace } : {}),
                  ...(baseVal ? { NORN_CI_BASE: baseVal } : {}),
                  ...(c.presetJobs ? { CARGO_BUILD_JOBS: c.presetJobs } : {}),
                  ...(c.presetReport ? { MBX_STATS_REPORT: "/already/set.json" } : {}),
                }
                const res = yield* Effect.result(
                  isChecks ? checksCacheEnv(lane, { cwd: root, env }) : nativeCacheEnv(lane, { cwd: root, env }),
                )
                const needsBase = c.namespaceKind === "ci" && c.scope === "affected"
                if (needsBase && c.baseKind === "missing") {
                  assert(Result.isFailure(res))
                  return
                }
                assert(Result.isSuccess(res))
                const out = res.success
                assert.equal(out.MBX_REMOTE_MODE, c.mode)
                assert(c.presetReport ? out.MBX_STATS_REPORT === "/already/set.json" : Boolean(out.MBX_STATS_REPORT?.startsWith(`${reportsDir}/${lane}.`)))
                const shouldSplit = c.namespaceKind === "ci" && (c.scope !== "affected" || c.baseKind === "seeded")
                assert.equal(out.MBX_REMOTE_NAMESPACE ?? "", shouldSplit ? `${ciNs}/${lane}` : namespace)
                if (isChecks && c.namespaceKind === "ci" && (lane === "cell" || lane === "checker") && hostEnoughCpus) {
                  assert.equal(out.CARGO_TARGET_DIR, "custom-target/ci-oracles")
                  assert.equal(out.CARGO_BUILD_JOBS, c.presetJobs || "4")
                } else {
                  assert.equal(out.CARGO_TARGET_DIR, "custom-target")
                }
              }),
            { runs: 60 },
          )
        }),
      ),
    ))
})

describe("GraphDrift", () => {
  test("moon-crates synthesizes Cargo graphs, detects drift, preserves hand-written sections, and rejects broken markers", () =>
    Effect.runPromise(
      checkContract(
        "moon-crates matches Cargo production/dev edges, is idempotent, detects manifest drift, and fails closed on broken markers",
        Arbitrary.all({
          prodMask: between(0, (1 << 6) - 1),
          buildMask: between(0, (1 << 6) - 1),
          devMask: between(0, (1 << 6) - 1),
          useAlias: BOOL,
          customProjectId: BOOL,
          includeVendor: BOOL,
        }),
        input =>
          withTempDir("mc-graph-", root =>
            Effect.gen(function* () {
              const names = ["a", "b", "c", "d"] as const
              const pairs: (readonly [number, number])[] = []
              for (let i = 1; i < names.length; i += 1) for (let j = 0; j < i; j += 1) pairs.push([i, j])
              const members = [...names.map(n => `crates/${n}`), ...(input.includeVendor ? ["vendor/z"] : [])]
              writeFile(root, "Cargo.toml", `[workspace]\nmembers = [${members.map(m => JSON.stringify(m)).join(", ")}]\n`)
              if (input.includeVendor) writeFile(root, "vendor/z/Cargo.toml", '[package]\nname = "z"\n')
              const expectedProd = new Map<string, Set<string>>(names.map(n => [n, new Set()]))
              const expectedDev = new Map<string, Set<string>>(names.map(n => [n, new Set()]))
              for (const n of names) {
                const idx = names.indexOf(n)
                const depLines: string[] = []
                const buildLines: string[] = []
                const devLines: string[] = []
                for (let p = 0; p < pairs.length; p += 1) {
                  const [from, to] = pairs[p]!
                  if (from !== idx) continue
                  const target = names[to]!
                  if ((input.prodMask & (1 << p)) !== 0) {
                    expectedProd.get(n)!.add(target)
                    depLines.push(input.useAlias && p === 0 ? `renamed_${target} = { package = "${target}", path = "../${target}" }` : `${target} = { path = "../${target}" }`)
                  }
                  if ((input.buildMask & (1 << p)) !== 0) {
                    expectedProd.get(n)!.add(target)
                    buildLines.push(`${target} = { path = "../${target}" }`)
                  }
                  if ((input.devMask & (1 << p)) !== 0) {
                    if (!expectedProd.get(n)!.has(target)) expectedDev.get(n)!.add(target)
                    devLines.push(`${target} = { path = "../${target}" }`)
                  }
                }
                if (input.includeVendor && n === "a") depLines.push('z = { path = "../../vendor/z" }')
                const sections = [`[package]\nname = "${n}"`]
                if (depLines.length > 0) sections.push(`[dependencies]\n${depLines.join("\n")}`)
                if (buildLines.length > 0) sections.push(`[target.'cfg(unix)'.build-dependencies]\n${buildLines.join("\n")}`)
                if (devLines.length > 0) sections.push(`[dev-dependencies]\n${devLines.join("\n")}`)
                writeFile(root, `crates/${n}/Cargo.toml`, `${sections.join("\n")}\n`)
              }
              writeFile(root, "crates/c/moon.yml", "tasks:\n  keep:\n    command: noop\n")
              writeFile(root, ".moon/workspace.yml", input.customProjectId ? 'projects:\n  rust: "."\n  cee: "crates/c"\n' : 'projects:\n  rust: "."\n')

              const beforeCheck = yield* runMoonCrates(["--root", root, "--check"])
              const writeCode = yield* runMoonCrates(["--root", root])
              const afterCheck = yield* runMoonCrates(["--root", root, "--check"])
              const workspace = readFileSync(join(root, ".moon/workspace.yml"), "utf8")
              const moonFiles = Object.fromEntries(names.map(n => [n, readFileSync(join(root, `crates/${n}/moon.yml`), "utf8")]))
              writeFile(root, "crates/a/Cargo.toml", '[package]\nname = "a"\n[dev-dependencies]\nb = { path = "../b" }\n')
              const driftCheck = yield* runMoonCrates(["--root", root, "--check"])
              writeFile(root, "crates/a/moon.yml", moonFiles.a!.replace(MOON_CRATES_END, ""))
              const brokenCode = yield* runMoonCrates(["--root", root])
              return { beforeCheck, writeCode, afterCheck, driftCheck, brokenCode, workspace, moonFiles, expectedProd, expectedDev }
            }),
          ),
        (input, out) =>
          Effect.sync(() => {
            assert.deepEqual([out.beforeCheck, out.writeCode, out.afterCheck, out.driftCheck, out.brokenCode], [1, 0, 0, 1, 2])
            assert(!out.workspace.includes("vendor/z"))
            const idOf = (n: string) => (n === "c" && input.customProjectId ? "cee" : n)
            if (input.customProjectId) assert(!out.workspace.replace('cee: "crates/c"', "").includes('c: "crates/c"'))
            assert(out.moonFiles.c!.endsWith("\ntasks:\n  keep:\n    command: noop\n"))
            for (const n of ["a", "b", "c", "d"] as const) {
              const text = out.moonFiles[n]!
              assert(text.includes("tags: [rust-crate]\n"))
              const prod = [...out.expectedProd.get(n)!].map(idOf)
              const dev = [...out.expectedDev.get(n)!].map(idOf)
              assert(prod.length > 0 ? text.includes(`dependsOn:\n${prod.map(p => `  - ${p}`).join("\n")}\n`) : !text.includes("dependsOn:"))
              assert(dev.length > 0 ? text.includes(`project:\n  devDependsOn:\n${dev.map(d => `    - ${d}`).join("\n")}\n`) : !text.includes("devDependsOn:"))
            }
          }),
        { runs: 25 },
      ),
    ))

  test("lockDrift matches the workspace path-dependency oracle across root and nested lockfiles", () =>
    Effect.runPromise(
      checkOracle(
        "lockDrift reports exact missing members, missing path deps, and stale path deps while ignoring registry deps",
        Arbitrary.all({
          rootBHasA: BOOL,
          rootBHasC: BOOL,
          rootCHasA: BOOL,
          probeBHasA: BOOL,
          probeBHasZ: BOOL,
          probeBHasC: BOOL,
          probeBHasRegistryC: BOOL,
          probeMissingSelf: BOOL,
          versionedA: BOOL,
        }),
        {
          oracle: s =>
            Effect.sync(() =>
              [
                ...(!s.rootBHasA ? ["Cargo.lock: missing path dependency b -> a"] : []),
                ...(!s.rootBHasC ? ["Cargo.lock: missing path dependency b -> c"] : []),
                ...(!s.rootCHasA ? ["Cargo.lock: missing path dependency c -> a"] : []),
                ...(s.probeMissingSelf ? ["tools/probe/Cargo.lock: missing workspace member probe"] : []),
                ...(s.probeBHasC ? ["tools/probe/Cargo.lock: stale path dependency b -> c"] : []),
                ...(!s.probeBHasA ? ["tools/probe/Cargo.lock: missing path dependency b -> a"] : []),
              ].sort(),
            ),
          subject: s =>
            withTempDir("mc-lock-", root =>
              Effect.gen(function* () {
                writeFile(
                  root,
                  "Cargo.toml",
                  '[workspace]\nmembers = ["crates/a", "crates/b", "crates/c", "vendor/z"]\n[workspace.dependencies]\nrenamed = { package = "a", path = "crates/a" }\n',
                )
                writeFile(root, "crates/a/Cargo.toml", '[package]\nname = "a"\n[dependencies]\nz = { path = "../../vendor/z" }\n')
                writeFile(
                  root,
                  "crates/b/Cargo.toml",
                  '[package]\nname = "b"\n[dependencies]\nrenamed.workspace = true\nopt = { package = "z", path = "../../vendor/z", optional = true }\n[dev-dependencies]\nc = { path = "../c" }\n',
                )
                writeFile(
                  root,
                  "crates/c/Cargo.toml",
                  '[package]\nname = "c"\n[dependencies]\nb = { path = "../b" }\n[target.\'cfg(unix)\'.build-dependencies]\na = { path = "../a" }\n',
                )
                writeFile(root, "vendor/z/Cargo.toml", '[package]\nname = "z"\n')
                writeFile(root, "tools/probe/Cargo.toml", '[workspace]\n[package]\nname = "probe"\n[dependencies]\nb = { path = "../../crates/b" }\n')
                const renderLock = (edges: Record<string, readonly string[]>) =>
                  Object.entries(edges).map(([name, deps]) => `[[package]]\nname = "${name}"\ndependencies = ${JSON.stringify(deps)}\n`).join("")
                const aRef = s.versionedA ? "a 0.1.0" : "a"
                writeFile(
                  root,
                  "Cargo.lock",
                  renderLock({ a: ["z"], b: [...(s.rootBHasA ? [aRef] : []), "z", ...(s.rootBHasC ? ["c"] : [])], c: [...(s.rootCHasA ? [aRef] : []), "b"], z: [] }),
                )
                writeFile(
                  root,
                  "tools/probe/Cargo.lock",
                  renderLock({
                    ...(s.probeMissingSelf ? {} : { probe: ["b"] }),
                    b: [
                      ...(s.probeBHasA ? [aRef] : []),
                      ...(s.probeBHasZ ? ["z"] : []),
                      ...(s.probeBHasC ? ["c"] : []),
                      ...(s.probeBHasRegistryC ? ["c 1.0.0 (registry+https://example.invalid)"] : []),
                    ],
                    a: ["z"],
                    z: [],
                  }),
                )
                return [...(yield* lockDrift(root))].sort()
              }),
            ),
        },
        { runs: 60 },
      ),
    ))

  test("CRATE_FILE_GROUPS fileGroups match exact transitive closure globs", () =>
    Effect.runPromise(
      checkOracle(
        "generated fileGroups match production transitive closure, root dev-dep inclusion, and test exclusions",
        Arbitrary.all({ edgeMask: between(0, (1 << 10) - 1), devMask: between(0, (1 << 10) - 1) }),
        {
          oracle: ({ edgeMask, devMask }) =>
            Effect.sync(() => {
              const crates = ["norn-ir", "norn-api", "norn-cell", "norn-checker", "norn-cli"] as const
              const prod = new Map<string, Set<string>>(crates.map(c => [c, new Set()]))
              const dev = new Map<string, Set<string>>(crates.map(c => [c, new Set()]))
              let bit = 0
              for (let i = 1; i < crates.length; i += 1) {
                for (let j = 0; j < i; j += 1) {
                  if ((edgeMask & (1 << bit)) !== 0) prod.get(crates[i]!)!.add(crates[j]!)
                  else if ((devMask & (1 << bit)) !== 0) dev.get(crates[i]!)!.add(crates[j]!)
                  bit += 1
                }
              }
              const crateSet = new Set<string>(crates)
              const groups: Record<string, string[]> = {}
              for (const [group, spec] of Object.entries(CRATE_FILE_GROUPS)) {
                const seen = new Set<string>()
                const roots = new Set(spec.roots.filter(r => crateSet.has(r)))
                const queue = [...roots]
                while (queue.length > 0) {
                  const cur = queue.pop()!
                  if (seen.has(cur)) continue
                  seen.add(cur)
                  for (const dep of prod.get(cur)!) if (!seen.has(dep)) queue.push(dep)
                  if (spec.includeRootDev && roots.has(cur)) for (const dep of dev.get(cur)!) if (!seen.has(dep)) queue.push(dep)
                }
                const positives = [...new Set([...[...seen].map(c => `/crates/${c}/**/*`), ...spec.extra.filter(g => !g.startsWith("!"))])].sort()
                const positiveSet = new Set(positives)
                const negatives = [
                  ...new Set([...(spec.includeRootDev ? [] : [...seen].map(c => `!/crates/${c}/tests/**/*`)), ...spec.extra.filter(g => g.startsWith("!"))]),
                ]
                  .sort()
                  .filter(g => !positiveSet.has(g.slice(1)))
                const globs = [...positives, ...negatives]
                if (globs.length > 0) groups[group] = globs
              }
              return groups
            }),
          subject: ({ edgeMask, devMask }) =>
            withTempDir("mc-fg-", root =>
              Effect.gen(function* () {
                const crates = ["norn-ir", "norn-api", "norn-cell", "norn-checker", "norn-cli"] as const
                writeFile(root, "Cargo.toml", `[workspace]\nmembers = [${crates.map(c => JSON.stringify(`crates/${c}`)).join(", ")}]\n`)
                let bit = 0
                const prod = new Map<string, string[]>(crates.map(c => [c, []]))
                const dev = new Map<string, string[]>(crates.map(c => [c, []]))
                for (let i = 1; i < crates.length; i += 1) {
                  for (let j = 0; j < i; j += 1) {
                    if ((edgeMask & (1 << bit)) !== 0) prod.get(crates[i]!)!.push(crates[j]!)
                    else if ((devMask & (1 << bit)) !== 0) dev.get(crates[i]!)!.push(crates[j]!)
                    bit += 1
                  }
                }
                for (const c of crates) {
                  const sections = [`[package]\nname = "${c}"`]
                  if (prod.get(c)!.length > 0) sections.push(`[dependencies]\n${prod.get(c)!.map(d => `${d} = { path = "../${d}" }`).join("\n")}`)
                  if (dev.get(c)!.length > 0) sections.push(`[dev-dependencies]\n${dev.get(c)!.map(d => `${d} = { path = "../${d}" }`).join("\n")}`)
                  writeFile(root, `crates/${c}/Cargo.toml`, `${sections.join("\n")}\n`)
                }
                writeFile(root, ".moon/workspace.yml", 'projects:\n  rust: "."\n')
                writeFile(root, ".moon/tasks/all.yml", "fileGroups:\n  rust-shared:\n    - '/Cargo.toml'\n")
                const planned = yield* moonCratesPlan(root)
                const parsed = Bun.YAML.parse(planned.get(".moon/tasks/all.yml")!) as { fileGroups: Record<string, string[]> }
                return Object.fromEntries(Object.entries(parsed.fileGroups).filter(([k]) => k !== "rust-shared"))
              }),
            ),
        },
        { runs: 40 },
      ),
    ))

  test("mbxRemoteCacheWarning flags degraded remote cache sessions, renders two-line alerts, and tolerates bad report dirs", () =>
    Effect.runPromise(
      Effect.gen(function* () {
        assert.equal(
          mbxRemoteCacheWarning(
            [{ hits: 0, misses: 1000, downloadedBytes: 0, uploadedBytes: 0, remoteFailures: 1000, remoteSkipped: 0 }],
            { remoteEnabled: true, remoteMode: "read-only", namespace: "norn-oss-native-2" },
          ) !== null,
          true,
        )
        assert.equal(
          mbxRemoteCacheWarning(
            [{ hits: 100, misses: 1000, downloadedBytes: 0, uploadedBytes: 0, remoteFailures: 1000, remoteSkipped: 0 }],
            { remoteEnabled: true, remoteMode: "read-only", namespace: "norn-oss-native-2" },
          ) !== null,
          true,
        )
        assert.equal(
          mbxRemoteCacheWarning(
            [
              { hits: 0, misses: 5, downloadedBytes: 0, uploadedBytes: 0, remoteFailures: 1, remoteSkipped: 0 },
              { hits: 0, misses: 4, downloadedBytes: 0, uploadedBytes: 0, remoteFailures: 0, remoteSkipped: 0 },
            ],
            { remoteEnabled: true, remoteMode: "read-write", namespace: "norn-oss-checks" },
          ),
          null,
        )
        assert.equal(
          mbxRemoteCacheWarning(
            [
              { hits: 0, misses: 5, downloadedBytes: 0, uploadedBytes: 0, remoteFailures: 1, remoteSkipped: 0 },
              { hits: 0, misses: 5, downloadedBytes: 0, uploadedBytes: 0, remoteFailures: 0, remoteSkipped: 0 },
            ],
            { remoteEnabled: true, remoteMode: "read-write", namespace: "norn-oss-checks" },
          ) !== null,
          true,
        )
        assert.equal(
          mbxRemoteCacheWarning(
            [{ hits: 400, misses: 200, downloadedBytes: 1024, uploadedBytes: 2048, remoteFailures: 1, remoteSkipped: 0 }],
            { remoteEnabled: true, remoteMode: "read-write", namespace: "norn-oss-checks" },
          ),
          null,
        )
        assert.equal(
          mbxRemoteCacheWarning(
            [{ hits: 0, misses: 0, downloadedBytes: 0, uploadedBytes: 0, remoteFailures: 0, remoteSkipped: 500 }],
            { remoteEnabled: true, remoteMode: "read-write", namespace: "norn-oss-checks" },
          ),
          null,
        )
        assert.equal(
          mbxRemoteCacheWarning(
            [
              {
                hits: 0,
                misses: 0,
                unconsulted: 1187,
                downloadedBytes: 0,
                uploadedBytes: 4_033_000_000,
                remoteFailures: 1,
                remoteSkipped: 0,
              },
            ],
            { remoteEnabled: true, remoteMode: "read-write", namespace: "norn-oss-native-2" },
          ),
          null,
        )
        assert.equal(
          mbxRemoteCacheWarning(
            [
              {
                hits: 0,
                misses: 0,
                unconsulted: 1187,
                downloadedBytes: 0,
                uploadedBytes: 1_000_000,
                remoteFailures: 600,
                remoteSkipped: 0,
              },
            ],
            { remoteEnabled: true, remoteMode: "read-write", namespace: "norn-oss-native-2" },
          ) !== null,
          true,
        )
        assert.equal(
          mbxRemoteCacheWarning(
            [
              {
                hits: 0,
                misses: 0,
                unconsulted: 1187,
                downloadedBytes: 0,
                uploadedBytes: 0,
                remoteFailures: 1,
                remoteSkipped: 0,
              },
            ],
            { remoteEnabled: true, remoteMode: "read-write", namespace: "norn-oss-native-2" },
          ) !== null,
          true,
        )
        assert.equal(
          mbxRemoteCacheWarning(
            [
              {
                hits: 0,
                misses: 10,
                unconsulted: 500,
                downloadedBytes: 0,
                uploadedBytes: 0,
                remoteFailures: 8,
                remoteSkipped: 0,
              },
            ],
            { remoteEnabled: true, remoteMode: "read-only", namespace: "norn-oss-native-2" },
          ) !== null,
          true,
        )

        yield* checkProperty(
          "mbxRemoteCacheWarning is silent when disabled or failure-free and never emits control characters",
          Arbitrary.all({
            remoteEnabled: BOOL,
            readWrite: BOOL,
            hits: between(0, 50),
            misses: between(0, 50),
            remoteFailures: between(0, 20),
            remoteSkipped: between(0, 80),
            uploadedBytes: literals([0, 1024]),
          }),
          s =>
            Effect.sync(() => {
              const msg = mbxRemoteCacheWarning(
                [
                  {
                    hits: s.hits,
                    misses: s.misses,
                    downloadedBytes: 0,
                    uploadedBytes: s.uploadedBytes,
                    remoteFailures: s.remoteFailures,
                    remoteSkipped: s.remoteSkipped,
                  },
                ],
                {
                  remoteEnabled: s.remoteEnabled,
                  remoteMode: s.readWrite ? "read-write" : "read-only",
                  namespace: "norn-oss-native-2",
                },
              )
              if (!s.remoteEnabled || s.remoteFailures === 0) {
                assert.equal(msg, null)
              }
              if (msg !== null) {
                assert(!msg.includes("\n") && !msg.includes("\r") && !msg.includes("%"))
                assert(msg.includes("norn-oss-native-2"))
              }
            }),
          { runs: 200 },
        )

        yield* withTempDir("mbx-warn-", root =>
          Effect.sync(() => {
            assert.deepEqual(readCompilerSessions(join(root, "does-not-exist")), [])
            writeFile(root, "shard-2.100.json", "{not valid json")
            writeFile(
              root,
              "shard-2.101.json",
              JSON.stringify({
                version: 6,
                session_duration_ns: 1_500_000_000,
                hits: 0,
                misses: 0,
                unconsulted: 559,
                prefetched_actions: 0,
                downloaded_bytes: 0,
                uploaded_bytes: 0,
                predictions_loaded: 0,
                remote_manifest_lookups: 0,
                remote_failures: 5,
                remote_skipped: 1038,
              }),
            )
            const sessions = readCompilerSessions(root)
            assert.equal(sessions.length, 1)
            const withRemote = compilerSessions(root, {
              remoteEnabled: true,
              remoteMode: "read-write",
              namespace: "norn-oss-native-2\ninjected%0A",
            })
            const markerIdx = withRemote.indexOf("> [!WARNING]")
            assert(markerIdx >= 0)
            assert(
              withRemote[markerIdx + 1]!.startsWith(
                "> mbx remote cache degraded (norn-oss-native-2injected0A, mode=read-write):",
              ),
            )
            const withoutRemote = compilerSessions(root, { remoteEnabled: false })
            assert(!withoutRemote.some(line => line.includes("[!WARNING]")))
          }),
        )
      }),
    ))

  test("runCapture passes exact env so deleted keys stay unset, and stripMbxIncompatibleRustflags removes mold flags", () =>
    Effect.runPromise(
      Effect.gen(function* () {
        assert.equal(
          stripMbxIncompatibleRustflags("-C   linker-features=-lld   -C  link-arg=-fuse-ld=mold"),
          "",
        )
        assert.equal(
          stripMbxIncompatibleRustflags("-Clinker-features=-lld -C target-cpu=x86-64 -Clink-arg=-fuse-ld=mold"),
          "-C target-cpu=x86-64",
        )
        assert.equal(
          stripMbxIncompatibleRustflags("-Clink-arg=-fuse-ld=mold-custom -C link-arg=-fuse-ld=mold,-x"),
          "-Clink-arg=-fuse-ld=mold-custom -C link-arg=-fuse-ld=mold,-x",
        )
        assert.deepEqual(exactEnv({ A: "1", B: undefined, C: "3" }), { A: "1", C: "3" })

        yield* checkProperty(
          "exactEnv returns exactly the remaining defined keys after arbitrary deletions and undefined overrides",
          Arbitrary.all({
            presentMask: between(0, (1 << 8) - 1),
            deleteMask: between(0, (1 << 8) - 1),
            undefinedMask: between(0, (1 << 8) - 1),
            valSeed: between(0, 999),
          }),
          c =>
            Effect.sync(() => {
              const keys = ["K0", "K1", "K2", "K3", "K4", "K5", "K6", "K7"] as const
              const input: Record<string, string | undefined> = {}
              const expected: Record<string, string> = {}
              for (let i = 0; i < keys.length; i += 1) {
                const k = keys[i]!
                const present = ((c.presentMask >> i) & 1) === 1
                const del = ((c.deleteMask >> i) & 1) === 1
                const undef = ((c.undefinedMask >> i) & 1) === 1
                if (present) {
                  const val = `v${c.valSeed}_${i}`
                  input[k] = val
                  if (del) {
                    delete input[k]
                  } else if (undef) {
                    input[k] = undefined
                  } else {
                    expected[k] = val
                  }
                } else if (undef) {
                  input[k] = undefined
                }
              }
              assert.deepEqual(exactEnv(input), expected)
            }),
          { runs: 200 },
        )

        assert.equal(which("bun", {}), undefined)
        assert.notEqual(defaultTempRoot({ RUNNER_TEMP: undefined, TMPDIR: undefined }), "/nonexistent-runner-temp")

        const probeScript = [
          'import { Effect, currentEnv, defaultTempRoot, runCapture } from "./scripts/ci/lib/runtime.ts"',
          'const checkCmd = ["bun", "-e", "import { getEnv } from \\"./scripts/ci/lib/runtime.ts\\"; console.log(getEnv(\\"NORN_EXACT_ENV_SENTINEL\\") ?? \\"UNSET\\")"]',
          'const run = Effect.gen(function* () {',
          '  const viaDelete = { ...currentEnv() }',
          '  delete viaDelete.NORN_EXACT_ENV_SENTINEL',
          '  const r1 = yield* runCapture(checkCmd, { env: viaDelete })',
          '  const r2 = yield* runCapture(checkCmd, { env: { ...currentEnv(), NORN_EXACT_ENV_SENTINEL: undefined } })',
          '  const r3 = yield* runCapture(checkCmd)',
          '  const t = defaultTempRoot({})',
          '  console.log(JSON.stringify({ d: r1.stdout.trim(), u: r2.stdout.trim(), i: r3.stdout.trim(), t }))',
          '})',
          'await Effect.runPromise(run)',
        ].join("\n")

        const probe = yield* runCapture(["bun", "-e", probeScript], {
          cwd: REPO,
          env: {
            ...currentEnv(),
            NORN_EXACT_ENV_SENTINEL: "present",
            RUNNER_TEMP: "/nonexistent-runner-temp",
            TMPDIR: "/nonexistent-tmpdir",
          },
        })
        assert.equal(probe.exitCode, 0, probe.stderr)
        const parsed = JSON.parse(probe.stdout.trim()) as { d: string; u: string; i: string; t: string }
        assert.equal(parsed.d, "UNSET")
        assert.equal(parsed.u, "UNSET")
        assert.equal(parsed.i, "present")
        assert.notEqual(parsed.t, "/nonexistent-runner-temp")
        assert.notEqual(parsed.t, "/nonexistent-tmpdir")
      }),
    ))

  test("mbxBypassWarnings judges sessions individually, ignores routine probes, and renders summary alerts", () =>
    Effect.runPromise(
      Effect.gen(function* () {
        const mixed = mbxBypassWarnings(
          [
            { session: "wasm-cell", hits: 0, misses: 2, unconsulted: 116, bypasses: 4, topBypassReason: "unknown-codegen-option" },
            { session: "shard-1", hits: 0, misses: 0, unconsulted: 2, bypasses: 342, topBypassReason: "unknown-codegen-option" },
            { session: "clippy", hits: 403, misses: 180, unconsulted: 4, bypasses: 1090, topBypassReason: "unknown-codegen-option" },
            { session: "tiny", hits: 0, misses: 0, unconsulted: 0, bypasses: 9, topBypassReason: "unknown-codegen-option" },
            { session: "half", hits: 10, misses: 0, unconsulted: 0, bypasses: 10, topBypassReason: "unknown-codegen-option" },
            { session: "over-half", hits: 9, misses: 0, unconsulted: 0, bypasses: 10, topBypassReason: "unknown-codegen-option" },
          ],
          { namespace: "norn-oss-checks" },
        )
        assert.equal(mixed.length, 3)
        assert(mixed[0]!.includes("(shard-1, norn-oss-checks): 342/344 compilations bypassed (99.4%, top=unknown-codegen-option)"))
        assert(mixed[1]!.includes("(clippy, norn-oss-checks): 1090/1677 compilations bypassed (64.9%, top=unknown-codegen-option)"))
        assert(mixed[2]!.includes("(over-half, norn-oss-checks): 10/19 compilations bypassed (52.6%, top=unknown-codegen-option)"))

        yield* checkProperty(
          "mbxBypassWarnings warns iff bypasses >= 10 and strictly over half of session compilations, without control chars",
          Arbitrary.all({
            hits: between(0, 40),
            misses: between(0, 40),
            unconsulted: between(0, 40),
            bypasses: between(0, 60),
          }),
          s =>
            Effect.sync(() => {
              const out = mbxBypassWarnings(
                [{ session: "task\n1%0A", ...s, topBypassReason: "unknown-codegen-option\r%20" }],
                { namespace: "norn-oss-native-1" },
              )
              const total = s.hits + s.misses + s.unconsulted + s.bypasses
              const expected = s.bypasses >= 10 && s.bypasses * 2 > total
              assert.equal(out.length, expected ? 1 : 0)
              if (out[0]) {
                assert(!out[0].includes("\n") && !out[0].includes("\r") && !out[0].includes("%0A") && !out[0].includes("%20"))
              }
            }),
          { runs: 200 },
        )

        assert.deepEqual(
          mbxBypassWarnings([
            { session: "nan", hits: 0, misses: 0, unconsulted: 0, bypasses: Number.NaN, topBypassReason: null },
            { session: "frac", hits: 0, misses: 0, unconsulted: 0, bypasses: 12.5, topBypassReason: null },
            { session: "unavail", hits: 0, misses: 0, unconsulted: 0, bypasses: null, topBypassReason: null },
          ]),
          [],
        )

        yield* withTempDir("mbx-bypass-", root =>
          Effect.sync(() => {
            writeFile(
              root,
              "checker.100.json",
              JSON.stringify({
                version: 6,
                session_duration_ns: 1_000_000_000,
                hits: 0,
                misses: 15,
                unconsulted: 0,
                prefetched_actions: 0,
                downloaded_bytes: 0,
                uploaded_bytes: 0,
                predictions_loaded: 0,
                remote_manifest_lookups: 15,
                remote_failures: 12,
                remote_skipped: 0,
                bypasses: { "unknown-codegen-option": -1 },
              }),
            )
            writeFile(
              root,
              "cell.101.json",
              JSON.stringify({
                version: 6,
                session_duration_ns: 1_000_000_000,
                hits: 0,
                misses: 0,
                unconsulted: 1,
                prefetched_actions: 0,
                downloaded_bytes: 0,
                uploaded_bytes: 0,
                predictions_loaded: 0,
                remote_manifest_lookups: 0,
                remote_failures: 0,
                remote_skipped: 0,
                bypasses: {
                  "compiler-query": 50,
                  "standard-input": 10,
                  "cc-compiler-query": 20,
                  "cc-standard-input": 5,
                },
              }),
            )
            writeFile(
              root,
              "shard-1.102.json",
              JSON.stringify({
                version: 6,
                session_duration_ns: 2_000_000_000,
                hits: 0,
                misses: 0,
                unconsulted: 2,
                prefetched_actions: 0,
                downloaded_bytes: 0,
                uploaded_bytes: 2_600_000,
                predictions_loaded: 0,
                remote_manifest_lookups: 0,
                remote_failures: 5,
                remote_skipped: 100,
                bypasses: {
                  "compiler-query": 12,
                  "unknown-codegen-option": 342,
                },
              }),
            )
            const sessions = readCompilerSessions(root)
            assert.equal(sessions.length, 3)
            assert.equal(sessions[0]!.session, "cell")
            assert.equal(sessions[0]!.bypasses, 0)
            assert.equal(sessions[0]!.topBypassReason, null)
            assert.equal(sessions[1]!.session, "checker")
            assert.equal(sessions[1]!.bypasses, null)
            assert.equal(sessions[1]!.topBypassReason, null)
            assert.equal(sessions[1]!.remoteFailures, 12)
            assert(
              mbxRemoteCacheWarning([sessions[1]!], {
                remoteEnabled: true,
                remoteMode: "read-only",
                namespace: "norn-oss-checks",
              })?.includes("12 failures"),
            )
            assert.deepEqual(mbxBypassWarnings([sessions[1]!]), [])
            assert.equal(sessions[2]!.session, "shard-1")
            assert.equal(sessions[2]!.bypasses, 342)
            assert.equal(sessions[2]!.topBypassReason, "unknown-codegen-option")
            const summary = compilerSessions(root, { remoteEnabled: true, remoteMode: "read-write", namespace: "norn-oss-native-1" })
            assert(summary.some(line => line.includes("| checker | 1.0 | 0 | 15 | 0 | n/a |")))
            const markerIdx = summary.indexOf("> [!WARNING]")
            assert(markerIdx >= 0)
            assert(summary[markerIdx + 1]!.startsWith("> mbx remote cache degraded (norn-oss-native-1, mode=read-write):"))
            assert.equal(summary[markerIdx + 2], ">")
            assert(summary[markerIdx + 3]!.includes("mbx cache mostly bypassed (shard-1, norn-oss-native-1): 342/344"))
            assert(summary.some(line => line.includes("| No lookup | Bypassed | Prefetched |")))
          }),
        )
      }),
    ))

  test("cross-package Rust include_str!/include_bytes! and TypeScript imports are covered by Moon task inputs", () =>
    Effect.runPromise(
      Effect.gen(function* () {
        const blankExceptNewlines = (text: string): string => text.replace(/[^\n]/g, " ")

        const scanRust = (source: string): { readonly noComments: string; readonly codeOnly: string } => {
          let noComments = ""
          let codeOnly = ""
          let i = 0
          while (i < source.length) {
            const ch = source[i]!
            const next = source[i + 1]
            if (ch === "/" && next === "/") {
              const start = i
              while (i < source.length && source[i] !== "\n") i += 1
              const blanks = blankExceptNewlines(source.slice(start, i))
              noComments += blanks
              codeOnly += blanks
              continue
            }
            if (ch === "/" && next === "*") {
              const start = i
              let depth = 1
              i += 2
              while (i < source.length && depth > 0) {
                if (source[i] === "/" && source[i + 1] === "*") {
                  depth += 1
                  i += 2
                } else if (source[i] === "*" && source[i + 1] === "/") {
                  depth -= 1
                  i += 2
                } else {
                  i += 1
                }
              }
              const blanks = blankExceptNewlines(source.slice(start, i))
              noComments += blanks
              codeOnly += blanks
              continue
            }
            if (
              (ch === "r" || (ch === "b" && next === "r") || (ch === "c" && next === "r")) &&
              (i === 0 || !/[A-Za-z0-9_]/.test(source[i - 1]!))
            ) {
              const start = i
              let j = ch === "r" ? i + 1 : i + 2
              let hashes = 0
              while (j < source.length && source[j] === "#") {
                hashes += 1
                j += 1
              }
              if (source[j] === '"') {
                j += 1
                const closing = `"${"#".repeat(hashes)}`
                const end = source.indexOf(closing, j)
                const stop = end === -1 ? source.length : end + closing.length
                const rawLit = source.slice(start, stop)
                noComments += rawLit
                codeOnly += blankExceptNewlines(rawLit)
                i = stop
                continue
              }
            }
            if (ch === "'" || (ch === "b" && next === "'")) {
              const charMatch = /^b?'(?:[^'\\\n]|\\(?:.|x[0-9a-fA-F]{2}|u\{[0-9a-fA-F_]+\}))'/.exec(source.slice(i))
              if (charMatch) {
                noComments += charMatch[0]
                codeOnly += blankExceptNewlines(charMatch[0])
                i += charMatch[0].length
                continue
              }
            }
            if (ch === '"') {
              const start = i
              i += 1
              while (i < source.length) {
                const c = source[i]!
                i += 1
                if (c === "\\" && i < source.length) {
                  i += 1
                } else if (c === '"') {
                  break
                }
              }
              const lit = source.slice(start, i)
              noComments += lit
              codeOnly += blankExceptNewlines(lit)
              continue
            }
            noComments += ch
            codeOnly += ch
            i += 1
          }
          return { noComments, codeOnly }
        }

        const parseRustStringLiteral = (raw: string): string | null => {
          const trimmed = raw.trim()
          if (trimmed.startsWith('"') && trimmed.endsWith('"') && trimmed.length >= 2) {
            try {
              const parsed = JSON.parse(trimmed) as unknown
              return typeof parsed === "string" ? parsed : null
            } catch {
              return trimmed.slice(1, -1)
            }
          }
          const rawMatch = /^b?r(#*)"([\s\S]*)"\1$/.exec(trimmed)
          return rawMatch ? rawMatch[2]! : null
        }

        const splitTopLevelArgs = (argList: string): string[] => {
          const parts: string[] = []
          let current = ""
          let depth = 0
          let inString = false
          for (let i = 0; i < argList.length; i += 1) {
            const ch = argList[i]!
            if (inString) {
              current += ch
              if (ch === "\\" && i + 1 < argList.length) {
                i += 1
                current += argList[i]!
              } else if (ch === '"') {
                inString = false
              }
              continue
            }
            if (ch === '"') {
              inString = true
              current += ch
            } else if (ch === "(" || ch === "[" || ch === "{") {
              depth += 1
              current += ch
            } else if (ch === ")" || ch === "]" || ch === "}") {
              depth -= 1
              current += ch
            } else if (ch === "," && depth === 0) {
              if (current.trim().length > 0) parts.push(current.trim())
              current = ""
            } else {
              current += ch
            }
          }
          if (current.trim().length > 0) parts.push(current.trim())
          return parts
        }

        const isCfgTestPredicate = (expr: string): boolean => {
          const trimmed = expr.trim()
          if (trimmed === "test") return true
          const allMatch = /^all\s*\(([\s\S]*)\)$/.exec(trimmed)
          if (allMatch) {
            return splitTopLevelArgs(allMatch[1]!).some(isCfgTestPredicate)
          }
          const anyMatch = /^any\s*\(([\s\S]*)\)$/.exec(trimmed)
          if (anyMatch) {
            const args = splitTopLevelArgs(anyMatch[1]!)
            return args.length > 0 && args.every(isCfgTestPredicate)
          }
          return false
        }

        const findGuardedItemBodyRange = (codeOnly: string, attrEnd: number): readonly [number, number] | null => {
          let i = attrEnd
          while (i < codeOnly.length) {
            while (i < codeOnly.length && /\s/.test(codeOnly[i]!)) i += 1
            if (codeOnly[i] === "#" && codeOnly[i + 1] === "[") {
              let bracketDepth = 1
              i += 2
              while (i < codeOnly.length && bracketDepth > 0) {
                if (codeOnly[i] === "[") bracketDepth += 1
                else if (codeOnly[i] === "]") bracketDepth -= 1
                i += 1
              }
              continue
            }
            break
          }
          const allowAngles =
            /^(?:(?:pub(?:\s*\([^)]*\))?|default|const|async|unsafe|extern)\s+)*(?:(?:fn|impl|trait|mod|struct|enum)\b|union\s+(?!if\b)[A-Za-z_][A-Za-z0-9_]*\s*(?:<|\{|where\b))/.test(
              codeOnly.slice(i),
            )
          let parenDepth = 0
          let bracketDepth = 0
          let angleDepth = 0
          let innerBraceDepth = 0
          while (i < codeOnly.length) {
            const ch = codeOnly[i]!
            const prev = i > 0 ? codeOnly[i - 1]! : ""
            if (ch === "(") parenDepth += 1
            else if (ch === ")") parenDepth = Math.max(0, parenDepth - 1)
            else if (ch === "[") bracketDepth += 1
            else if (ch === "]") bracketDepth = Math.max(0, bracketDepth - 1)
            else if (ch === "{") {
              if (parenDepth === 0 && bracketDepth === 0 && angleDepth === 0 && innerBraceDepth === 0) break
              innerBraceDepth += 1
            } else if (ch === "}") {
              if (innerBraceDepth > 0) innerBraceDepth -= 1
              else if (parenDepth === 0 && bracketDepth === 0 && angleDepth === 0) return null
            } else if (
              allowAngles &&
              parenDepth === 0 &&
              bracketDepth === 0 &&
              innerBraceDepth === 0 &&
              ch === "<"
            ) {
              angleDepth += 1
            } else if (
              allowAngles &&
              parenDepth === 0 &&
              bracketDepth === 0 &&
              innerBraceDepth === 0 &&
              ch === ">" &&
              prev !== "-" &&
              prev !== "=" &&
              angleDepth > 0
            ) {
              angleDepth -= 1
            } else if (
              parenDepth === 0 &&
              bracketDepth === 0 &&
              angleDepth === 0 &&
              innerBraceDepth === 0 &&
              (ch === ";" || ch === ",")
            ) {
              return null
            }
            i += 1
          }
          if (codeOnly[i] !== "{") return null
          const start = i
          let braceDepth = 1
          i += 1
          while (i < codeOnly.length && braceDepth > 0) {
            if (codeOnly[i] === "{") braceDepth += 1
            else if (codeOnly[i] === "}") braceDepth -= 1
            i += 1
          }
          return [start, i] as const
        }

        const findTestItemRanges = (codeOnly: string): Array<readonly [number, number]> => {
          const ranges: Array<readonly [number, number]> = []
          const attrRe = /#\[(?:cfg\s*\(|(?:[A-Za-z0-9_]+::)*test\b)/g
          let m: RegExpExecArray | null
          while ((m = attrRe.exec(codeOnly)) !== null) {
            let isTestGuard = false
            let attrEnd = -1
            if (m[0].includes("cfg")) {
              let idx = m.index + m[0].length
              let depth = 1
              while (idx < codeOnly.length && depth > 0) {
                if (codeOnly[idx] === "(") depth += 1
                else if (codeOnly[idx] === ")") depth -= 1
                idx += 1
              }
              const inner = codeOnly.slice(m.index + m[0].length, idx - 1)
              while (idx < codeOnly.length && /\s/.test(codeOnly[idx]!)) idx += 1
              if (codeOnly[idx] === "]" && isCfgTestPredicate(inner)) {
                isTestGuard = true
                attrEnd = idx + 1
              }
            } else {
              let idx = m.index + 2
              let bracketDepth = 1
              while (idx < codeOnly.length && bracketDepth > 0) {
                if (codeOnly[idx] === "[") bracketDepth += 1
                else if (codeOnly[idx] === "]") bracketDepth -= 1
                idx += 1
              }
              isTestGuard = true
              attrEnd = idx
            }
            if (isTestGuard && attrEnd !== -1) {
              const range = findGuardedItemBodyRange(codeOnly, attrEnd)
              if (range !== null) ranges.push(range)
            }
          }
          return ranges
        }

        const extractRustIncludes = (
          filePath: string,
          rawSource: string,
        ): {
          readonly resolved: Array<{ readonly target: string; readonly inTest: boolean }>
          readonly unresolved: string[]
        } => {
          const { noComments, codeOnly } = scanRust(rawSource)
          const testRanges = findTestItemRanges(codeOnly)
          const resolved: Array<{ readonly target: string; readonly inTest: boolean }> = []
          const unresolved: string[] = []
          const re = /\binclude_(?:str|bytes)!\s*([([{])/g
          const closeFor: Readonly<Record<string, string>> = { "(": ")", "[": "]", "{": "}" }
          let match: RegExpExecArray | null
          while ((match = re.exec(codeOnly)) !== null) {
            const openDelim = match[1]!
            const closeDelim = closeFor[openDelim]!
            let idx = match.index + match[0].length
            let depth = 1
            while (idx < codeOnly.length && depth > 0) {
              if (codeOnly[idx] === openDelim) depth += 1
              else if (codeOnly[idx] === closeDelim) depth -= 1
              idx += 1
            }
            const rawArg = noComments.slice(match.index + match[0].length, idx - 1).trim()
            const arg = rawArg.replace(/,\s*$/, "").trim()
            const crateDir = filePath.split("/").slice(0, 2).join("/")
            let targetPath: string | null = null
            const direct = parseRustStringLiteral(arg)
            if (direct !== null) {
              targetPath = relative(REPO, resolve(REPO, dirname(filePath), direct)).replaceAll("\\", "/")
            } else {
              const concatMatch = /^concat!\s*\(([\s\S]*)\)$/.exec(arg)
              if (concatMatch) {
                const args = splitTopLevelArgs(concatMatch[1]!)
                if (args.some(part => /env!\s*\(\s*"OUT_DIR"\s*\)/.test(part))) {
                  continue
                }
                const manifestFirst = args.length > 0 && /env!\s*\(\s*"CARGO_MANIFEST_DIR"\s*\)/.test(args[0]!)
                const literals = (manifestFirst ? args.slice(1) : args).map(parseRustStringLiteral)
                if (literals.every((item): item is string => item !== null)) {
                  const joined = literals.join("")
                  const baseDir = manifestFirst ? resolve(REPO, crateDir) : resolve(REPO, dirname(filePath))
                  const relPart = manifestFirst ? joined.replace(/^\/+/, "") : joined
                  targetPath = relative(REPO, resolve(baseDir, relPart)).replaceAll("\\", "/")
                }
              }
            }
            if (targetPath !== null && isRegularFile(join(REPO, targetPath))) {
              const inTest =
                filePath.includes("/tests/") ||
                testRanges.some(([start, end]) => match!.index >= start && match!.index < end)
              resolved.push({ target: targetPath, inTest })
            } else {
              unresolved.push(rawArg)
            }
          }
          return { resolved, unresolved }
        }

        const isCfgTestSubmodule = (filePath: string, fileCache: Map<string, string>): boolean => {
          const stem = basename(filePath, ".rs")
          const parentDir = dirname(filePath)
          const candidates = [
            `${parentDir}.rs`,
            join(parentDir, "mod.rs").replaceAll("\\", "/"),
            join(parentDir, "lib.rs").replaceAll("\\", "/"),
          ]
          const modDeclRe = new RegExp(`^\\s*(?:pub(?:\\([^)]*\\))?\\s+)?mod\\s+${stem}\\s*;`)
          const cfgRe = /#\[cfg\s*\(/g
          for (const candidate of candidates) {
            const abs = join(REPO, candidate)
            if (!isRegularFile(abs)) continue
            let content = fileCache.get(candidate)
            if (content === undefined) {
              content = scanRust(readFileSync(abs, "utf8")).codeOnly
              fileCache.set(candidate, content)
            }
            cfgRe.lastIndex = 0
            let m: RegExpExecArray | null
            while ((m = cfgRe.exec(content)) !== null) {
              let idx = m.index + m[0].length
              let depth = 1
              while (idx < content.length && depth > 0) {
                if (content[idx] === "(") depth += 1
                else if (content[idx] === ")") depth -= 1
                idx += 1
              }
              const inner = content.slice(m.index + m[0].length, idx - 1)
              while (idx < content.length && /\s/.test(content[idx]!)) idx += 1
              if (content[idx] === "]" && isCfgTestPredicate(inner) && modDeclRe.test(content.slice(idx + 1))) {
                return true
              }
            }
          }
          return false
        }

        const tsScanner = new Bun.Transpiler({ loader: "ts" })
        const tsxScanner = new Bun.Transpiler({ loader: "tsx" })

        const resolveTsRelativeTarget = (fromFile: string, spec: string): string | null => {
          const base = relative(REPO, resolve(REPO, dirname(fromFile), spec)).replaceAll("\\", "/")
          const candidates: string[] = [base]
          if (/\.(?:js|mjs|cjs)$/.test(base)) {
            const stem = base.replace(/\.(?:js|mjs|cjs)$/, "")
            candidates.push(`${stem}.ts`, `${stem}.tsx`, `${stem}.mts`, `${stem}.d.ts`)
          } else {
            candidates.push(
              `${base}.ts`,
              `${base}.tsx`,
              `${base}.mts`,
              `${base}.d.ts`,
              `${base}.js`,
              `${base}.mjs`,
              `${base}.json`,
              `${base}/index.ts`,
              `${base}/index.tsx`,
              `${base}/index.mts`,
              `${base}/index.d.ts`,
              `${base}/index.js`,
              `${base}/index.mjs`,
            )
          }
          return candidates.find(candidate => isRegularFile(join(REPO, candidate))) ?? null
        }

        const extractTsRelativeImports = (filePath: string, rawSource: string): string[] => {
          const specs = new Set<string>()
          const scanSource = rawSource.startsWith("#!") ? rawSource.replace(/^#![^\n]*/, "") : rawSource
          const scanner = filePath.endsWith(".tsx") ? tsxScanner : tsScanner
          for (const entry of scanner.scanImports(scanSource)) {
            if (entry.path.startsWith(".")) specs.add(entry.path)
          }
          const typeImportRes = [
            /(?:^|\n)[ \t]*(?:import|export)\s+type\s+[^;'"`]*?\s+from\s+["'](\.[^"']+)["']/g,
            /(?:^|\n)[ \t]*(?:import|export)\s+\{[^;'"`]*?\btype\b[^;'"`]*?\}\s+from\s+["'](\.[^"']+)["']/g,
          ]
          for (const re of typeImportRes) {
            let match: RegExpExecArray | null
            while ((match = re.exec(rawSource)) !== null) {
              specs.add(match[1]!)
            }
          }
          const targets: string[] = []
          for (const spec of specs) {
            const resolved = resolveTsRelativeTarget(filePath, spec)
            if (resolved !== null) targets.push(resolved)
          }
          return targets
        }

        assert.equal(isCfgTestPredicate("test"), true)
        assert.equal(isCfgTestPredicate("all(test, not(target_arch = \"wasm32\"))"), true)
        assert.equal(isCfgTestPredicate("not(test)"), false)
        assert.equal(isCfgTestPredicate("any(test, feature = \"native\")"), false)
        const syntheticRust = extractRustIncludes(
          "crates/norn-api/src/sample.rs",
          [
            "#[cfg(test)] mod t { const A: &str = include_str!(\"../../../README.md\"); }",
            "#[test] fn t_res() -> Result<(), ()> { let _ = include_str!(\"../../../README.md\"); Ok(()) }",
            "#[cfg(not(test))] const B: &str = include_str![\"../../../README.md\",];",
            "fn m(x: u8) -> &'static str { match x { #[cfg(test)] 0 => \"a\", _ => { include_str!{\"../../../README.md\"} } } }",
            "fn m_cmp(x: u8) -> bool { match x { #[cfg(test)] 0 => x < 1, _ if x > 2 => { let _ = include_str!(\"../../../README.md\"); true } } }",
            "fn m_guard(n: u8) -> u8 { match n { #[cfg(test)] n if n < 3 => 1, n if n > 7 => { let _ = include_str!(\"../../../README.md\"); 2 }, _ => 0 } }",
            "fn m_union(union: u8) -> u8 { match union { #[cfg(test)] union if union < 3 => 1, n if n > 7 => { let _ = include_str!(\"../../../README.md\"); 2 }, _ => 0 } }",
            "#[cfg(test)] fn helper(_: &[u8; 1 << 10]) -> &'static str { include_str!(\"../../../README.md\") } fn shift_prod(x: u8) -> &'static str { if (x >> 1) != 0 { include_str!(\"../../../README.md\") } else { \"\" } }",
            "#[cfg(test)] fn const_gen() -> Flag<{ 1 < 2 }> { Flag } fn after_const_gen(x: i32) -> &'static str { if x > 0 { include_str!(\"../../../README.md\") } else { \"\" } }",
            "#[test] fn assoc<T: Trait>() -> Result<<T as Trait>::Item, ()> { let _ = include_str!(\"../../../README.md\"); Ok(todo!()) }",
            "#[cfg(test)] const CMP: bool = 1 < 2; fn after_cmp() -> &'static str { include_str!(\"../../../README.md\") }",
            "const FAKE: &str = r#\"include_str!(\"../../../nonexistent.txt\")\"#;",
          ].join("\n"),
        )
        assert.deepEqual(syntheticRust.unresolved, [])
        assert.deepEqual(
          syntheticRust.resolved.map(r => [r.target, r.inTest]),
          [
            ["README.md", true],
            ["README.md", true],
            ["README.md", false],
            ["README.md", false],
            ["README.md", false],
            ["README.md", false],
            ["README.md", false],
            ["README.md", true],
            ["README.md", false],
            ["README.md", false],
            ["README.md", true],
            ["README.md", false],
          ],
        )
        const syntheticUnresolved = extractRustIncludes(
          "crates/norn-api/src/sample.rs",
          "const BAD: &str = include_str!{env!(\"OTHER\")};",
        )
        assert.equal(syntheticUnresolved.unresolved.length, 1)
        assert(
          extractTsRelativeImports(
            "apps/studio/scripts/open-screen.ts",
            readFileSync(join(REPO, "apps/studio/scripts/open-screen.ts"), "utf8"),
          ).includes("apps/studio/scripts/emit-mcp.ts"),
        )
        assert.equal(
          resolveTsRelativeTarget("packages/norn-sdk/src/client.ts", "../../../tools/norn-ts/src/client/index.js"),
          "tools/norn-ts/src/client/index.ts",
        )
        assert.equal(
          resolveTsRelativeTarget("packages/norn-sdk/src/client.ts", "../../../tools/norn-ts/src/client"),
          "tools/norn-ts/src/client/index.ts",
        )

        const allYml = Bun.YAML.parse(readFileSync(join(REPO, ".moon/tasks/all.yml"), "utf8")) as {
          implicitInputs?: string[]
          fileGroups?: Record<string, string[]>
        }
        const workspaceYml = Bun.YAML.parse(readFileSync(join(REPO, ".moon/workspace.yml"), "utf8")) as {
          projects: Record<string, string>
        }
        const implicitInputs = allYml.implicitInputs ?? []
        const fileGroups = allYml.fileGroups ?? {}

        const expandInputs = (
          inputs: readonly string[],
          projectRel: string,
          includeImplicit: boolean,
          seenGroups: ReadonlySet<string> = new Set(),
        ): string[] => {
          const source = includeImplicit ? [...implicitInputs, ...inputs] : inputs
          const expanded: string[] = []
          for (const raw of source) {
            if (raw.startsWith("$")) continue
            if (raw.startsWith("group://")) {
              const name = raw.slice("group://".length)
              if (seenGroups.has(name)) continue
              const group = fileGroups[name]
              assert(Array.isArray(group), `unknown Moon fileGroup ${name}`)
              const nextSeen = new Set(seenGroups)
              nextSeen.add(name)
              expanded.push(...expandInputs(group, projectRel, false, nextSeen))
              continue
            }
            const negated = raw.startsWith("!")
            const pattern = negated ? raw.slice(1) : raw
            const normalized = pattern.startsWith("/")
              ? pattern.slice(1)
              : projectRel === "." || projectRel === ""
                ? pattern
                : `${projectRel}/${pattern}`
            expanded.push(negated ? `!${normalized}` : normalized)
          }
          return expanded
        }

        const matchesMoonInputs = (filePath: string, expandedPatterns: readonly string[]): boolean => {
          let matchedPositive = false
          for (const raw of expandedPatterns) {
            const negated = raw.startsWith("!")
            const pattern = negated ? raw.slice(1) : raw
            if (new Bun.Glob(pattern).match(filePath)) {
              if (negated) return false
              matchedPositive = true
            }
          }
          return matchedPositive
        }

        assert.equal(matchesMoonInputs("a/b.ts", ["!a/b.ts", "a/**/*.ts"]), false)
        assert.equal(matchesMoonInputs("a/c.ts", ["!a/b.ts", "a/**/*.ts"]), true)
        assert.equal(matchesMoonInputs("a/b.ts", ["a/**/*.ts", "!a/b.ts"]), false)

        const rawTaskInputs = new Map<string, { readonly projectRel: string; readonly inputs: readonly string[] }>()
        const taskInputs = new Map<string, readonly string[]>()
        for (const [projectId, projectRel] of Object.entries(workspaceYml.projects)) {
          const ymlPath = projectRel === "." ? "moon.yml" : `${projectRel}/moon.yml`
          const abs = join(REPO, ymlPath)
          if (!isRegularFile(abs)) continue
          const doc = Bun.YAML.parse(readFileSync(abs, "utf8")) as {
            tasks?: Record<string, { inputs?: string[] }>
          }
          for (const [taskName, def] of Object.entries(doc.tasks ?? {})) {
            if (Array.isArray(def.inputs)) {
              const taskId = `${projectId}:${taskName}`
              rawTaskInputs.set(taskId, { projectRel, inputs: def.inputs })
              taskInputs.set(taskId, expandInputs(def.inputs, projectRel, true))
            }
          }
        }

        const ls = yield* runCapture(["git", "ls-files"], { cwd: REPO })
        assert.equal(ls.exitCode, 0, ls.stderr)
        const trackedFiles = ls.stdout.trim().split("\n").filter(Boolean)
        const fileCache = new Map<string, string>()
        const gaps = new Set<string>()
        const recordGap = (gap: string) => {
          gaps.add(gap)
        }

        const workspaceRustTasks = ["rust:tests-1", "rust:tests-2", "rust:clippy", "rust:doc", "rust:doctest"] as const
        const nonTestRustTasks = ["wasm:target", "wasm:cell", "wasm:checker", "wasm:cell-oracle", "rivet-rust:check"] as const

        for (const filePath of trackedFiles) {
          if (!filePath.startsWith("crates/") || !filePath.endsWith(".rs")) continue
          if (filePath.startsWith("crates/norn-skeleton-guard/")) continue
          const crateDir = filePath.split("/").slice(0, 2).join("/")
          const raw = readFileSync(join(REPO, filePath), "utf8")
          const extracted = extractRustIncludes(filePath, raw)
          for (const bad of extracted.unresolved) {
            recordGap(`unresolved Rust include in ${filePath}: ${bad}`)
          }
          if (extracted.resolved.length === 0) continue
          const cfgTestFile = isCfgTestSubmodule(filePath, fileCache)

          for (const item of extracted.resolved) {
            if (item.target.startsWith(`${crateDir}/`)) continue
            if (filePath.startsWith("crates/norn-cell-rivet/")) {
              const pats = taskInputs.get("rivet-rust:check")!
              if (!matchesMoonInputs(item.target, pats)) {
                recordGap(`rivet-rust:check missing ${item.target} (included by ${filePath})`)
              }
              continue
            }
            for (const taskId of workspaceRustTasks) {
              const pats = taskInputs.get(taskId)!
              if (!matchesMoonInputs(item.target, pats)) {
                recordGap(`${taskId} missing ${item.target} (included by ${filePath})`)
              }
            }
            if (!item.target.startsWith("crates/")) {
              const sharedPats = taskInputs.get("rust:shared")!
              if (!matchesMoonInputs(item.target, sharedPats)) {
                recordGap(`rust:shared missing ${item.target} (included by ${filePath})`)
              }
            }
            const featuresPats = taskInputs.get("rust:features")!
            if (matchesMoonInputs(`${crateDir}/Cargo.toml`, featuresPats) && !matchesMoonInputs(item.target, featuresPats)) {
              recordGap(`rust:features missing ${item.target} (included by ${filePath})`)
            }
            if (!item.inTest && !cfgTestFile) {
              for (const taskId of nonTestRustTasks) {
                const pats = taskInputs.get(taskId)!
                if (matchesMoonInputs(filePath, pats) && !matchesMoonInputs(item.target, pats)) {
                  recordGap(`${taskId} missing ${item.target} (included by ${filePath})`)
                }
              }
            }
          }
        }

        const tsTaskSpecs: readonly {
          readonly projectDir: string
          readonly taskId: string
          readonly rootGlobs: readonly string[]
        }[] = [
          {
            projectDir: "tools/norn-ts",
            taskId: "authoring:typecheck",
            rootGlobs: ["src/**/*.ts", "test/**/*.ts", "templates/agent-v2/**/*.ts", "test-policy.ts"],
          },
          {
            projectDir: "tools/norn-ts",
            taskId: "authoring:lint",
            rootGlobs: ["src/**/*.ts", "test/**/*.ts", "templates/agent-v2/**/*.ts", "test-policy.ts"],
          },
          {
            projectDir: "tools/norn-ts",
            taskId: "authoring:suite",
            rootGlobs: ["src/**/*.ts", "test/**/*.ts", "templates/agent-v2/**/*.ts"],
          },
          {
            projectDir: "packages/norn-sdk",
            taskId: "sdk:lint",
            rootGlobs: ["src/**/*.ts"],
          },
          {
            projectDir: "packages/norn-sdk",
            taskId: "sdk:test",
            rootGlobs: ["/scripts/ci/sdk-tests.ts", "src/**/*.ts", "test/**/*.ts"],
          },
          {
            projectDir: "packages/norn-reconcile",
            taskId: "reconcile:test",
            rootGlobs: ["/scripts/ci/reconcile-tests.ts", "src/**/*.ts", "test/**/*.ts"],
          },
          {
            projectDir: "packages/norn-lang",
            taskId: "lang:test",
            rootGlobs: ["/scripts/ci/lang-tests.ts", "src/**/*.ts", "test/**/*.ts"],
          },
          {
            projectDir: "apps/studio",
            taskId: "studio:ui-gates",
            rootGlobs: ["scripts/check-studio-ui.ts", "scripts/check-studio-surfaces.ts", "test/studio-ui-gates.test.ts"],
          },
        ]
        const tsFileRe = /\.(?:ts|tsx|mts|js|mjs)$/

        const findTsTaskInputGaps = (
          spec: (typeof tsTaskSpecs)[number],
          pats: readonly string[],
        ): readonly string[] => {
          const taskGaps = new Set<string>()
          const rootPatterns = spec.rootGlobs.map(glob =>
            glob.startsWith("/") ? glob.slice(1) : `${spec.projectDir}/${glob}`,
          )
          const matchedPerPattern = rootPatterns.map(() => 0)
          const visited = new Set<string>()
          const queue: string[] = []
          for (const filePath of trackedFiles) {
            if (!tsFileRe.test(filePath)) continue
            let matchedRoot = false
            for (let idx = 0; idx < rootPatterns.length; idx += 1) {
              if (new Bun.Glob(rootPatterns[idx]!).match(filePath)) {
                matchedPerPattern[idx] = (matchedPerPattern[idx] ?? 0) + 1
                matchedRoot = true
              }
            }
            if (!matchedRoot) continue
            if (!matchesMoonInputs(filePath, pats)) {
              taskGaps.add(`${spec.taskId} missing root ${filePath}`)
            }
            visited.add(filePath)
            queue.push(filePath)
          }
          for (let idx = 0; idx < rootPatterns.length; idx += 1) {
            assert((matchedPerPattern[idx] ?? 0) > 0, `${spec.taskId} root glob ${spec.rootGlobs[idx]} matched 0 files`)
          }
          while (queue.length > 0) {
            const current = queue.shift()!
            if (!tsFileRe.test(current)) continue
            const raw = readFileSync(join(REPO, current), "utf8")
            for (const target of extractTsRelativeImports(current, raw)) {
              if (!matchesMoonInputs(target, pats)) {
                taskGaps.add(`${spec.taskId} missing ${target} (imported by ${current})`)
              }
              if (!visited.has(target)) {
                visited.add(target)
                queue.push(target)
              }
            }
          }
          return [...taskGaps].sort()
        }

        for (const spec of tsTaskSpecs) {
          const pats = taskInputs.get(spec.taskId)
          assert(pats !== undefined, `missing Moon task inputs for ${spec.taskId}`)
          for (const gap of findTsTaskInputGaps(spec, pats)) {
            recordGap(gap)
          }
        }

        const sdkTestSpec = tsTaskSpecs.find(s => s.taskId === "sdk:test")!
        const sdkTestRaw = rawTaskInputs.get("sdk:test")!
        const sdkTestWithoutTsGroup = expandInputs(
          sdkTestRaw.inputs.filter(entry => entry !== "group://typescript"),
          sdkTestRaw.projectRel,
          true,
        )
        const droppedRootGaps = findTsTaskInputGaps(sdkTestSpec, sdkTestWithoutTsGroup)
        assert(
          droppedRootGaps.includes("sdk:test missing tools/norn-ts/src/client/index.ts (imported by packages/norn-sdk/test/live.test.ts)"),
          `expected removing group://typescript from sdk:test to flag tools/norn-ts/src/client/index.ts, got: ${droppedRootGaps.join(", ")}`,
        )

        assert.deepEqual([...gaps].sort(), [])
      }),
    ))

  test("nativeCacheEnv matches multiline withNativeCache calls in real repository scripts from subdirectories", () =>
    Effect.runPromise(
      Effect.gen(function* () {
        const rivetSource = readFileSync(join(REPO, "scripts/ci/rivet.ts"), "utf8")
        const featuresSource = readFileSync(join(REPO, "scripts/ci/features.ts"), "utf8")
        assert.equal(matchesWithNativeCache(rivetSource, "rivet"), true)
        assert.equal(matchesWithNativeCache(featuresSource, "datafusion-check"), true)
        assert.equal(matchesWithNativeCache(rivetSource, "unknown-lane"), false)
        const baseEnv: Record<string, string> = {
          PATH: currentEnv().PATH ?? "",
          MBX_REMOTE_MODE: "read-only",
          MBX_REMOTE_NAMESPACE: "norn-oss-native-aux",
          NORN_CI_SCOPE: "affected",
          NORN_CI_BASE: "HEAD",
        }
        const rivetOut = yield* nativeCacheEnv("rivet", { cwd: join(REPO, "crates/norn-cell-rivet"), env: baseEnv })
        assert.equal(rivetOut.MBX_REMOTE_NAMESPACE, "norn-oss-native-aux/rivet")
        const featuresOut = yield* nativeCacheEnv("datafusion-check", { cwd: REPO, env: baseEnv })
        assert.equal(featuresOut.MBX_REMOTE_NAMESPACE, "norn-oss-native-aux/datafusion-check")
      }),
    ))

  test("studio test sharding partitions every test file exactly once with balanced weights", () =>
    Effect.runPromise(
      Effect.gen(function* () {
        assert(Result.isFailure(yield* Effect.result(parseShardSpec("0/3"))))
        assert(Result.isFailure(yield* Effect.result(parseShardSpec("4/3"))))
        assert(Result.isFailure(yield* Effect.result(parseShardSpec("abc"))))
        const parsed = yield* parseShardSpec("2/3")
        assert.deepEqual(parsed, { index: 2, total: 3 })

        yield* checkProperty(
          "assignStudioShards produces a disjoint exact covering of every file",
          Arbitrary.all({
            files: Arbitrary.array(matching(/^[a-z][a-z0-9-]{0,12}\.test\.ts$/), { minLength: 1, maxLength: 30 }),
            total: between(1, 5),
          }),
          ({ files, total }) =>
            Effect.sync(() => {
              const unique = [...new Set(files)].sort((a, b) => a.localeCompare(b))
              const shards = assignStudioShards(files, total)
              assert.equal(shards.length, total)
              const flat = shards.flat()
              assert.equal(new Set(flat).size, flat.length)
              assert.deepEqual([...flat].sort((a, b) => a.localeCompare(b)), unique)
            }),
          { runs: 100 },
        )

        const studioRoot = join(REPO, "apps/studio")
        const s1 = yield* selectStudioShard(studioRoot, "1/2")
        const s2 = yield* selectStudioShard(studioRoot, "2/2")
        const all = [...s1, ...s2]
        assert(s1.length > 0 && s2.length > 0)
        assert.equal(new Set(all).size, all.length)

        const trackedRes = yield* runCapture(["git", "ls-files", "apps/studio"], { cwd: REPO })
        assert.equal(trackedRes.exitCode, 0)
        const trackedStudioTests = trackedRes.stdout
          .split(/\r?\n/)
          .filter(line => line.endsWith(".test.ts"))
          .map(line => line.slice("apps/studio/".length))
          .sort((a, b) => a.localeCompare(b))
        for (const tracked of trackedStudioTests) {
          assert(all.includes(tracked), `studio shard discovery missed tracked test ${tracked}`)
        }
        assert(all.includes("exact/expression.test.ts"))
        assert(all.includes("scripts/studio-actions.test.ts"))
        assert(all.includes("scripts/studio-expression-admission.test.ts"))

        const authoringCovered = [
          "test/goals.test.ts",
          "test/studio-native-failure.test.ts",
          "test/work-import.test.ts",
        ] as const
        const studioPkg = JSON.parse(readFileSync(join(REPO, "apps/studio/package.json"), "utf8")) as {
          scripts?: Record<string, string>
        }
        const checkAuthoring = studioPkg.scripts?.["check:authoring"] ?? ""
        for (const file of authoringCovered) {
          assert(checkAuthoring.includes(file), `check:authoring must run ${file}`)
        }
        const e1 = yield* selectStudioShard(studioRoot, "1/2", "", authoringCovered)
        const e2 = yield* selectStudioShard(studioRoot, "2/2", "", authoringCovered)
        const unionWithCovered = [...e1, ...e2, ...authoringCovered].sort((a, b) =>
          a.localeCompare(b),
        )
        assert.deepEqual(unionWithCovered, [...all].sort((a, b) => a.localeCompare(b)))
        assert(Result.isFailure(yield* Effect.result(selectStudioShard(studioRoot, "1/2", "", ["test/missing.test.ts"]))))
      }),
    ))

  test("native-tests reconciled sharding activates for heavy shard-2 scopes and shares the native-2 mbx namespace", () =>
    Effect.runPromise(
      withTempDir("aff-native-shards-", root => {
        writeFile(root, "crates/norn-api/Cargo.toml", '[package]\nname = "norn-api"\n')
        writeFile(root, "crates/norn-pack-lock/Cargo.toml", '[package]\nname = "norn-pack-lock"\n')
        const projects: MoonProject[] = [
          { id: "crate-api", source: "crates/norn-api", config: { tags: [CRATE_TAG] } },
          { id: "crate-lock", source: "crates/norn-pack-lock", config: { tags: [CRATE_TAG] } },
        ]
        const tasks = buildSyntheticTasks()
        return Effect.gen(function* () {
          const heavyPlan = new Plan(
            tasks,
            projects,
            new Set(["rust:tests-2", "rivet-rust:check"]),
            new Set(["crate-api"]),
            { root },
          )
          assert.deepEqual(yield* heavyPlan.groups({ splitChecks: true, shardNativeTests: true }), [
            ...NATIVE_TEST_SHARDS,
            "native-aux",
          ])
          for (const shardGroup of NATIVE_TEST_SHARDS) {
            assert.deepEqual(yield* heavyPlan.targets(shardGroup), ["rust:tests-2"])
            assert.equal(mbxNamespaceForGroup(shardGroup, ["rust:tests-2"]), "norn-oss-native-2")
          }

          const apiOnlyPlan = new Plan(tasks, projects, new Set(["rust:tests-2"]), new Set(["crate-api"]), { root })
          assert.deepEqual(yield* apiOnlyPlan.groups({ splitChecks: true, shardNativeTests: true }), [
            ...NATIVE_TEST_SHARDS,
          ])

          const tinyPlan = new Plan(
            tasks,
            projects,
            new Set(["rust:tests-2", "rivet-rust:check"]),
            new Set(["crate-lock"]),
            { root },
          )
          assert.deepEqual(yield* tinyPlan.groups({ splitChecks: true, shardNativeTests: true }), [
            "native-tests",
            "native-aux",
          ])
        })
      }),
    ))

  test("doc tests run without the compiler cache settings that their build keeps", () =>
    Effect.runPromise(
      withTempDir("doc-tests-", root =>
        Effect.gen(function* () {
          const real = join(root, "it's rustdoc")
          writeFile(root, "it's rustdoc", `#!/bin/sh\nenv > "${root}/seen"\nprintf '%s\\n' "$@" > "${root}/args"\nexit 3\n`)
          chmodSync(real, 0o755)
          const env: Record<string, string> = { PATH: "/usr/bin:/bin", KEPT: "yes", MBX_SOCKET: "socket", RUSTDOC: real }
          for (const key of CACHE_CREDENTIAL_KEYS) env[key] = "secret"
          const code = yield* runDocTests(
            ["sh", "-c", `env > "${root}/build"; "$RUSTDOC" --test "a b"`],
            { cwd: root, env },
          )
          assert.equal(code, 3)
          const names = (file: string) => new Set(readFileSync(join(root, file), "utf8").split("\n").map(line => line.split("=")[0]!))
          assert(names("seen").has("KEPT"))
          for (const key of CACHE_CREDENTIAL_KEYS) {
            assert(names("build").has(key), key)
            assert(!names("seen").has(key), key)
          }
          assert(names("build").has("MBX_SOCKET") && !names("seen").has("MBX_SOCKET"))
          assert.equal(readFileSync(join(root, "args"), "utf8"), "--test\na b\n")
        }),
      ),
    ))

  test("stripCacheCredentials removes all remote cache credential keys while preserving other env vars", () => {
    const dirty: Record<string, string> = { PATH: "/usr/bin", CARGO_TARGET_DIR: "/tmp/t" }
    for (const key of CACHE_CREDENTIAL_KEYS) dirty[key] = "secret"
    assert.deepEqual(testRunEnv({ ...dirty, MBX_STATS_REPORT: "build.json" }), stripCacheCredentials(dirty))
    const cleaned = stripCacheCredentials(dirty)
    assert.equal(cleaned.PATH, "/usr/bin")
    assert.equal(cleaned.CARGO_TARGET_DIR, "/tmp/t")
    for (const key of CACHE_CREDENTIAL_KEYS) {
      assert.equal(key in cleaned, false)
    }
  })
})
