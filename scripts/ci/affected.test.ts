import { describe, test } from "bun:test"
import assert from "node:assert/strict"
import { dirname, join } from "node:path"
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
  CHECKS_CELL,
  CHECKS_LINT,
  CRATE_SCOPED,
  CRATE_TAG,
  DOCS_ONLY_EXCLUDED_PREFIXES,
  GROUPS,
  type MoonProject,
  type MoonTask,
  type MoonTasksMap,
  Plan,
  REPO,
  SHARD_1_CRATES,
  affectedQueryEnv,
  canUseDocsChecks,
  cargoArgs,
  compilerSessions,
  docsOnly,
  isDocsOnly,
  loadPlan,
  mbxRemoteCacheWarning,
  plannedSelection,
  privateSuiteOwner,
  readCompilerSessions,
  shardPackages,
  splitCell,
  taskArchives,
  workerPlan,
} from "./affected.ts"
import {
  CRATE_FILE_GROUPS,
  END as MOON_CRATES_END,
  lockDrift,
  plan as moonCratesPlan,
  runMoonCrates,
} from "./moon-crates.ts"
import { checksCacheEnv, nativeCacheEnv } from "./task-env.ts"
import {
  type AppError,
  Result,
  ScriptError,
  cpuCount,
  currentEnv,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  rmSync,
  runCapture,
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
            for (const shard of ["checks-lint", "checks-runtime", "checks-cell"]) {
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
                assert.equal(checkGroups.includes("checks-cell"), splitCell(checksSubset))
                if (checksSubset.length > 0 && checksSubset.every(t => CHECKS_LINT.has(t))) {
                  assert.deepEqual(checkGroups, ["checks-lint"])
                }
                if (splitCell(checksSubset)) {
                  assert.deepEqual([...perGroup.get("checks-cell")!].sort(), checksSubset.filter(t => CHECKS_CELL.has(t)).sort())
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
                const res = yield* Effect.result(cargoArgs((injectUnknown ? [...chosen, "no-such-crate"] : chosen).join(" "), root, shard))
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

  test("taskArchives isolates lint and cell subsets and fails closed on corrupt state", () =>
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
              const validFor = (subset?: "lint" | "cell") => {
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
              return { all: validFor(), lint: validFor("lint"), cell: validFor("cell") }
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
                return { all: taskArchives(cache), lint: taskArchives(cache, "lint"), cell: taskArchives(cache, "cell") }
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
          writeFile(root, "scripts/ci/rivet.ts", 'withNativeCache("rivet-clippy"\nwithNativeCache("rivet-doc"\n')
          writeFile(root, "scripts/ci/features.ts", 'withNativeCache("datafusion-check"\n')
          yield* gitRun(root, ["add", "."])
          yield* gitRun(root, ["commit", "-qm", "seeded"])
          const seeded = yield* gitRun(root, ["rev-parse", "HEAD"])
          const hostEnoughCpus = cpuCount(currentEnv()) >= 8

          yield* checkProperty(
            "cache env helpers never escalate mode, leave custom namespaces alone, and split CI namespaces iff full or seeded",
            Arbitrary.all({
              kind: literals(["checks", "native"]),
              checksLane: literals(["lint", "cell", "checker", "demo", "wasm-target", "wasm-release", "wasm-cell"]),
              nativeLane: literals(["rivet-clippy", "rivet-doc", "rivet-test", "datafusion-check"]),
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
                const ciNs = isChecks ? "norn-oss-checks" : "norn-oss-native-2"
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
                const needsBase = c.namespaceKind === "ci" && c.scope === "affected" && (isChecks || lane !== "rivet-test")
                if (needsBase && c.baseKind === "missing") {
                  assert(Result.isFailure(res))
                  return
                }
                assert(Result.isSuccess(res))
                const out = res.success
                assert.equal(out.MBX_REMOTE_MODE, c.mode)
                assert(c.presetReport ? out.MBX_STATS_REPORT === "/already/set.json" : Boolean(out.MBX_STATS_REPORT?.startsWith(`${reportsDir}/${lane}.`)))
                const shouldSplit = c.namespaceKind === "ci" && (isChecks || lane !== "rivet-test") && (c.scope !== "affected" || c.baseKind === "seeded")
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
})
