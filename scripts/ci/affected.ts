import { appendFileSync, fstatSync } from "node:fs"
import { basename, dirname, isAbsolute, join, resolve } from "node:path"
import {
  type AppError,
  Effect,
  type EnvMap,
  Result,
  ScriptError,
  closeSync,
  constants,
  currentEnv,
  currentProcess,
  existsSync,
  isRegularFile,
  lstatSync,
  openSync,
  readFileBytes,
  readFileText,
  readdirSync,
  repoRootFromScript,
  runAsyncCapture,
  runCapture,
  runCaptureBytes,
  runChecked,
  runMain,
  writeLine,
} from "./lib/runtime.ts"
import { scanWorkspaceTests } from "./test-tiers.ts"

export const REPO = repoRootFromScript(import.meta.dir, 2)
export const GROUPS = ["native-1", "native-2", "checks"] as const
export const NATIVE_TEST_SHARDS = ["native-tests-1", "native-tests-2", "native-tests-3"] as const
export const CHECKS_CLIPPY = new Set(["rust:clippy", "guard:clippy"])
export const CHECKS_WASM = new Set(["wasm:target"])
export const CHECKS_LINT = new Set([...CHECKS_CLIPPY, ...CHECKS_WASM])
export const CHECKS_CELL = new Set(["wasm:compare-cell"])

export const ARCHIVE_SUBSETS: Readonly<Record<"lint" | "cell", ReadonlySet<string>>> = {
  lint: CHECKS_LINT,
  cell: new Set([...CHECKS_CELL, "wasm:cell", "wasm:cell-conformance", "wasm:cell-oracle"]),
}

export const EXPLICIT_GROUPS = ["duckdb", "docs"] as const
export const ALWAYS: Readonly<Record<string, readonly string[]>> = {
  core: ["scripts:secrets", "scripts:guards"],
}
export const CORE_GROUP = "scripts:core-checks"
export const SHARED = "rust:shared"
export const CRATE_TAG = "rust-crate"
export const CRATE_SCOPED = new Set([
  "rust:tests-1",
  "rust:tests-2",
  "rust:doctest",
  "rust:clippy",
  "rust:doc",
])
export const SHARD_1_CRATES = new Set(["norn-cell", "norn-checker", "norn-ir"])
export const DOCS_ONLY_EXCLUDED_PREFIXES = [
  "crates/norn-skeleton-guard/",
  "scripts/",
  ".github/",
  ".moon/",
] as const

export const STALE_PROOF_SUITE = "norn-checker"
export const STALE_PROOF_TEST = "obligations::quint::driver::tests::recorded_guarantees_match_bound_results"
export const STALE_PROOF_ARTIFACTS = new Set([
  "constitution.Melt.entity",
  "constitution.fine_mass.law",
  "constitution.melt.convert.action",
  "core.units",
  "core.Process.interface",
  "core.Conversion.interface",
])
export const STALE_PROOF_README = "crates/norn-checker/README.md"
export const STALE_PROOF_ANCHOR = "fresh-bounded-capture"
export const MAX_JUNIT_BYTES = 16 * 1024 * 1024

const STALE_PROOF_RE =
  /\b(?:original|mutant) goal \d+: stale artifacts \{([^{}\r\n]{1,512})\}, rerun the bounded backend and bind fresh evidence\b/g

export interface MoonTaskDep {
  readonly target: string
}

export interface MoonTask {
  readonly deps?: readonly MoonTaskDep[]
  readonly inputFiles?: unknown
  readonly inputGlobs?: unknown
  readonly inputEnv?: readonly string[]
  readonly options?: { readonly runInCI?: boolean }
  readonly target?: string
}

export type MoonTasksMap = Readonly<Record<string, Readonly<Record<string, MoonTask>>>>

export interface MoonProject {
  readonly id: string
  readonly source: string
  readonly config: {
    readonly tags?: readonly string[] | null
    readonly project?: { readonly metadata?: { readonly devDependsOn?: readonly string[] } | null } | null
  }
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value)
}

function hasNonEmptyCollection(value: unknown): boolean {
  if (!value) return false
  if (Array.isArray(value)) return value.length > 0
  if (isRecord(value)) return Object.keys(value).length > 0
  return Boolean(value)
}

export function isNativeTestShardGroup(group: string): boolean {
  return (NATIVE_TEST_SHARDS as readonly string[]).includes(group)
}

export function splitCell(targets: readonly string[]): boolean {
  return targets.includes("wasm:compare-checker") && targets.some(t => CHECKS_CELL.has(t))
}

export function splitLint(targets: readonly string[]): boolean {
  return targets.some(t => CHECKS_CLIPPY.has(t)) && targets.some(t => CHECKS_WASM.has(t))
}

export function shardPackages(
  active: ReadonlySet<string>,
  shard: string,
  shard1Crates: ReadonlySet<string> = SHARD_1_CRATES,
): Effect.Effect<Set<string>, ScriptError> {
  if (shard === "shard-1") {
    return Effect.succeed(new Set([...active].filter(p => shard1Crates.has(p))))
  }
  if (shard === "shard-2") {
    return Effect.succeed(new Set([...active].filter(p => !shard1Crates.has(p))))
  }
  if (shard === "all") {
    return Effect.succeed(new Set(active))
  }
  return Effect.fail(new ScriptError({ message: `unknown cargo-args shard ${JSON.stringify(shard)}`, exitCode: 1 }))
}

export class Plan {
  readonly root: string
  readonly tasks: MoonTasksMap
  readonly projects: ReadonlyMap<string, MoonProject>
  readonly affectedTasks: Set<string> | null
  readonly affectedProjects: ReadonlySet<string> | null
  readonly testOwner: string | null
  readonly shard1Crates: ReadonlySet<string>
  readonly untested: ReadonlySet<string>
  private cachedCrateProjects: ReadonlyMap<string, string> | undefined

  constructor(
    tasks: MoonTasksMap,
    projects: readonly MoonProject[],
    affectedTasks: ReadonlySet<string> | null,
    affectedProjects: ReadonlySet<string> | null,
    opts?: {
      readonly root?: string
      readonly testOwner?: string | null
      readonly shard1Crates?: ReadonlySet<string>
      readonly untested?: ReadonlySet<string>
    },
  ) {
    this.root = opts?.root ?? REPO
    this.tasks = tasks
    this.projects = new Map(projects.map(p => [p.id, p]))
    this.affectedTasks = affectedTasks ? new Set(affectedTasks) : null
    this.affectedProjects = affectedProjects ? new Set(affectedProjects) : null
    this.testOwner = opts?.testOwner ?? null
    this.shard1Crates = opts?.shard1Crates ?? SHARD_1_CRATES
    this.untested = opts?.untested ?? new Set()
  }

  get full(): boolean {
    return this.affectedTasks === null
  }

  deps(target: string): string[] {
    const sep = target.indexOf(":")
    const project = target.slice(0, sep)
    const task = target.slice(sep + 1)
    const entry = this.tasks[project]?.[task]
    return (entry?.deps ?? []).map(d => d.target)
  }

  crateProjects(): Effect.Effect<ReadonlyMap<string, string>, AppError> {
    const { projects, root } = this
    const setCached = (map: ReadonlyMap<string, string>) => {
      this.cachedCrateProjects = map
    }
    const existing = this.cachedCrateProjects
    return Effect.gen(function* () {
      if (existing) return existing
      const map = new Map<string, string>()
      for (const [projectId, project] of projects.entries()) {
        const tags = project.config.tags ?? []
        if (!tags.includes(CRATE_TAG)) continue
        const manifestPath = join(root, project.source, "Cargo.toml")
        const raw = yield* readFileText(manifestPath)
        const parsed = yield* Effect.try({
          try: () => Bun.TOML.parse(raw),
          catch: cause => new ScriptError({ message: `${manifestPath}: ${String(cause)}`, exitCode: 1 }),
        })
        const pkg = isRecord(parsed) && isRecord(parsed.package) ? parsed.package : undefined
        if (typeof pkg?.name !== "string") {
          return yield* Effect.fail(new ScriptError({ message: `${manifestPath}: missing package.name`, exitCode: 1 }))
        }
        map.set(projectId, pkg.name)
      }
      setCached(map)
      return map
    })
  }

  crates(): Effect.Effect<readonly string[] | null, AppError> {
    const { full, affectedTasks, affectedProjects, tasks, testOwner, projects } = this
    const getCrateProjects = () => this.crateProjects()
    return Effect.gen(function* () {
      if (full) return null
      const tasksSet = affectedTasks!
      const projectsSet = affectedProjects!
      const [sharedProj, sharedTask] = SHARED.split(":") as [string, string]
      const runInCi = tasks[sharedProj]?.[sharedTask]?.options?.runInCI ?? true
      if (!runInCi) {
        return yield* Effect.fail(
          new ScriptError({ message: `${SHARED} must be runInCI, or a shared change could select no crate`, exitCode: 1 }),
        )
      }
      if (tasksSet.has(SHARED)) return null
      const crateMap = yield* getCrateProjects()
      const reached = new Set<string>()
      for (const p of projectsSet) {
        if (crateMap.has(p)) reached.add(p)
      }
      const tested = new Set<string>(reached)
      for (const projectId of crateMap.keys()) {
        if (tasksSet.has(`${projectId}:fixture-inputs`)) tested.add(projectId)
      }
      if (testOwner !== null) tested.add(testOwner)
      for (const projectId of crateMap.keys()) {
        const devDeps = projects.get(projectId)?.config.project?.metadata?.devDependsOn ?? []
        if (devDeps.some(dep => reached.has(dep))) tested.add(projectId)
      }
      return [...tested].map(p => crateMap.get(p)!).sort()
    })
  }

  hasFileInputs(target: string): boolean {
    const sep = target.indexOf(":")
    const project = target.slice(0, sep)
    const task = target.slice(sep + 1)
    const entry = this.tasks[project]?.[task]
    return hasNonEmptyCollection(entry?.inputFiles) || hasNonEmptyCollection(entry?.inputGlobs)
  }

  targets(
    group: string,
    opts?: { readonly expandChecks?: boolean; readonly cratesOverride?: readonly string[] | null },
  ): Effect.Effect<readonly string[], AppError> {
    const { full, affectedTasks, shard1Crates, untested } = this
    const getTargets = (g: string) => this.targets(g, opts)
    const getDeps = (t: string) => this.deps(t)
    const getCrates = () => this.crates()
    const checkHasFileInputs = (t: string) => this.hasFileInputs(t)
    return Effect.gen(function* () {
      const expandChecks = opts?.expandChecks ?? false
      if (
        group === "native-tests" ||
        isNativeTestShardGroup(group) ||
        group === "native-aux" ||
        group === "checks-lint" ||
        group === "checks-clippy" ||
        group === "checks-wasm" ||
        group === "checks-runtime" ||
        group === "checks-cell"
      ) {
        let shard: string[]
        if (group.startsWith("native-")) {
          const primary = group === "native-tests" || isNativeTestShardGroup(group)
          const native2 = full ? getDeps("scripts:native-2") : yield* getTargets("native-2")
          shard = native2.filter(target => (target === "rust:tests-2") === primary)
        } else {
          if (full) {
            return yield* Effect.fail(new ScriptError({ message: "PR shards require affected scope", exitCode: 1 }))
          }
          const checks = yield* getTargets("checks")
          const cell = splitCell(checks)
          const lintSplit = splitLint(checks)
          shard = checks.filter(target => {
            const bucket = CHECKS_LINT.has(target)
              ? lintSplit
                ? CHECKS_WASM.has(target)
                  ? "checks-wasm"
                  : "checks-clippy"
                : "checks-lint"
              : cell && CHECKS_CELL.has(target)
                ? "checks-cell"
                : "checks-runtime"
            return group === bucket
          })
        }
        if (shard.length === 0) {
          return yield* Effect.fail(new ScriptError({ message: `planned shard ${group} has no selected targets`, exitCode: 1 }))
        }
        return shard
      }

      let members: string[]
      if (group === "core") {
        members = getDeps(CORE_GROUP)
      } else if ((GROUPS as readonly string[]).includes(group) || (EXPLICIT_GROUPS as readonly string[]).includes(group)) {
        members = getDeps(`scripts:${group}`)
      } else {
        return yield* Effect.fail(new ScriptError({ message: `unknown task group ${JSON.stringify(group)}`, exitCode: 1 }))
      }

      if (full) {
        if (expandChecks && group === "checks") {
          if (members.length === 0) {
            return yield* Effect.fail(new ScriptError({ message: "scripts:checks must have dependencies", exitCode: 1 }))
          }
          return members
        }
        return [`scripts:${group}`]
      }

      const tasksSet = affectedTasks!
      const fixed = [...(ALWAYS[group] ?? [])]
      const fixedSet = new Set(fixed)
      const selectedCrates = opts && "cratesOverride" in opts ? opts.cratesOverride ?? null : yield* getCrates()
      const emptyShards = new Set<string>()
      if (selectedCrates !== null) {
        const crateSet = new Set(selectedCrates.filter(crate => !untested.has(crate)))
        for (const index of [1, 2] as const) {
          const pkgSet = yield* shardPackages(crateSet, `shard-${index}`, shard1Crates)
          if (pkgSet.size === 0) emptyShards.add(`rust:tests-${index}`)
        }
      }
      const chosen = members.filter(
        target =>
          !fixedSet.has(target) &&
          !emptyShards.has(target) &&
          (tasksSet.has(target) || !checkHasFileInputs(target)) &&
          !(CRATE_SCOPED.has(target) && selectedCrates !== null && selectedCrates.length === 0),
      )
      return [...fixed, ...chosen]
    })
  }

  pruneEmptyFeatures(
    opts?: {
      readonly env?: EnvMap
      readonly cratesOverride?: readonly string[] | null
      readonly planRunner?: (selection: string) => Effect.Effect<string, AppError>
    },
  ): Effect.Effect<void, AppError> {
    const { affectedTasks, root } = this
    const getCrates = () => this.crates()
    return Effect.gen(function* () {
      if (affectedTasks === null || !affectedTasks.has("rust:features")) return
      const selectedCrates = opts && "cratesOverride" in opts ? opts.cratesOverride ?? null : yield* getCrates()
      const selection = selectedCrates === null ? "" : selectedCrates.join(" ") || "none"
      const decision = opts?.planRunner
        ? (yield* opts.planRunner(selection)).trim()
        : (yield* runChecked(["bun", "scripts/ci/features.ts", "--plan"], {
            cwd: root,
            env: { ...(opts?.env ?? currentEnv()), NORN_CI_CRATES: selection },
          })).stdout.trim()
      if (decision === "skip") {
        affectedTasks.delete("rust:features")
      } else if (decision !== "run") {
        return yield* Effect.fail(new ScriptError({ message: "invalid feature plan", exitCode: 1 }))
      }
    })
  }

  groups(opts?: { readonly splitChecks?: boolean; readonly shardNativeTests?: boolean }): Effect.Effect<readonly string[], AppError> {
    const { full, shard1Crates, untested } = this
    const getTargets = (g: string) => this.targets(g)
    const getDeps = (t: string) => this.deps(t)
    const getCrates = () => this.crates()
    return Effect.gen(function* () {
      const splitChecks = opts?.splitChecks ?? false
      const shardNativeTests = opts?.shardNativeTests ?? false
      const groups: string[] = []
      for (const group of GROUPS) {
        const t = yield* getTargets(group)
        if (t.length > 0) groups.push(group)
      }
      if (splitChecks && groups.includes("native-2")) {
        const native2 = new Set(full ? getDeps("scripts:native-2") : yield* getTargets("native-2"))
        const hasTests2 = native2.has("rust:tests-2")
        const hasAux = [...native2].some(t => t !== "rust:tests-2")
        let shouldShardTests = false
        if (shardNativeTests && hasTests2) {
          if (full) {
            shouldShardTests = true
          } else {
            const selectedCrates = yield* getCrates()
            if (selectedCrates === null) {
              shouldShardTests = true
            } else {
              const activeShard2 = yield* shardPackages(
                new Set(selectedCrates.filter(crate => !untested.has(crate))),
                "shard-2",
                shard1Crates,
              )
              shouldShardTests = activeShard2.has("norn-api") || activeShard2.size >= 4
            }
          }
        }
        if (hasTests2 && shouldShardTests) {
          const idx = groups.indexOf("native-2")
          groups.splice(idx, 1, ...NATIVE_TEST_SHARDS, ...(hasAux ? ["native-aux"] : []))
        } else if (hasTests2 && (native2.has("rivet-rust:check") || native2.has("rust:features"))) {
          const idx = groups.indexOf("native-2")
          groups.splice(idx, 1, "native-tests", "native-aux")
        }
      }
      if (splitChecks && !full && groups.includes("checks")) {
        const targets = yield* getTargets("checks")
        const allLint = targets.every(t => CHECKS_LINT.has(t))
        const lintGroups = splitLint(targets) ? ["checks-clippy", "checks-wasm"] : ["checks-lint"]
        if (allLint) {
          groups.splice(groups.indexOf("checks"), 1, ...lintGroups)
        } else if (splitCell(targets)) {
          groups.splice(groups.indexOf("checks"), 1)
          groups.push("checks-runtime", "checks-cell")
          if (targets.some(t => CHECKS_LINT.has(t))) {
            groups.push(...lintGroups)
          }
        } else if (
          splitLint(targets) ||
          (targets.includes("wasm:target") &&
            targets.some(
              t =>
                t === "wasm:compare-checker" ||
                t === "wasm:compare-cell" ||
                t === "authoring:suite",
            ))
        ) {
          groups.splice(groups.indexOf("checks"), 1)
          groups.push("checks-runtime", ...lintGroups)
        }
      }
      return groups
    })
  }
}

export type MoonQueryFn = (args: readonly string[], env: EnvMap) => Effect.Effect<unknown, AppError>

export const defaultMoonQuery: MoonQueryFn = (args, env) =>
  Effect.gen(function* () {
    const res = yield* runChecked(["moon", "query", ...args], { cwd: REPO, env })
    return yield* Effect.try({
      try: () => JSON.parse(res.stdout) as unknown,
      catch: cause => new ScriptError({ message: `moon query ${args.join(" ")}: ${String(cause)}`, exitCode: 1 }),
    })
  })

export function affectedQueryEnv(environ: EnvMap, tasks: MoonTasksMap): Record<string, string> {
  const inputs = new Set<string>()
  for (const entries of Object.values(tasks)) {
    for (const entry of Object.values(entries)) {
      for (const name of entry.inputEnv ?? []) {
        inputs.add(name)
      }
    }
  }
  const out: Record<string, string> = {}
  for (const [key, value] of Object.entries(environ)) {
    if (value !== undefined && !inputs.has(key)) out[key] = value
  }
  return out
}

export function privateSuiteOwner(
  base: string,
  projects: readonly MoonProject[],
  root: string = REPO,
): Effect.Effect<string | null, AppError> {
  return Effect.gen(function* () {
    const diffRes = yield* runCaptureBytes(["git", "diff", "--raw", "--no-renames", "-z", base, "HEAD"], { cwd: root })
    if (diffRes.exitCode !== 0) {
      return yield* Effect.fail(new ScriptError({ message: `git diff failed: ${new TextDecoder().decode(diffRes.stderr)}`, exitCode: 1 }))
    }
    const diffStr = new TextDecoder("latin1").decode(diffRes.stdout)
    const m = /^:100644 100644 [0-9a-f]+ [0-9a-f]+ M\0(crates\/[\w-]+)\/tests\/(\w+)\.rs\0$/.exec(diffStr)
    if (!m) return null
    const directory = m[1]!
    const moduleName = m[2]!
    const owner = projects.find(p => p.source === directory && (p.config.tags ?? []).includes(CRATE_TAG))
    if (!owner || moduleName === "suites") return null
    const suitePath = join(root, directory, "tests/suites.rs")
    if (!isRegularFile(suitePath)) return null
    const suiteText = yield* readFileText(suitePath)
    if (!suiteText.split(/\r?\n/).includes(`mod ${moduleName};`)) return null
    const manifestText = yield* readFileText(join(root, directory, "Cargo.toml"))
    const manifest = yield* Effect.try({
      try: () => Bun.TOML.parse(manifestText),
      catch: cause => new ScriptError({ message: String(cause), exitCode: 1 }),
    })
    const tests = isRecord(manifest) && Array.isArray(manifest.test) ? manifest.test : []
    if (!tests.some(t => isRecord(t) && t.path === "tests/suites.rs")) return null
    const grepRes = yield* runCapture(
      [
        "git",
        "grep",
        "-q",
        "-F",
        "-e",
        `${moduleName}.rs`,
        "-e",
        `${basename(directory)}/tests/suites.rs`,
        "HEAD",
        "--",
        "*.rs",
        "*Cargo.toml",
        `:!${directory}/tests/suites.rs`,
      ],
      { cwd: root },
    )
    return grepRes.exitCode === 1 ? owner.id : null
  })
}

export function loadPlan(opts?: {
  readonly env?: EnvMap
  readonly root?: string
  readonly moonQuery?: MoonQueryFn
}): Effect.Effect<Plan, AppError> {
  return Effect.gen(function* () {
    const env = opts?.env ?? currentEnv()
    const root = opts?.root ?? REPO
    const query = opts?.moonQuery ?? defaultMoonQuery
    const scope = env.NORN_CI_SCOPE ?? "full"
    if (scope !== "full" && scope !== "affected") {
      return yield* Effect.fail(new ScriptError({ message: `NORN_CI_SCOPE must be full or affected, not ${JSON.stringify(scope)}`, exitCode: 1 }))
    }
    const tasksDoc = (yield* query(["tasks"], env)) as { readonly tasks: MoonTasksMap }
    const tasks = tasksDoc.tasks
    if (scope === "full") {
      return new Plan(tasks, [], null, null, { root })
    }
    const base = env.NORN_CI_BASE ?? ""
    if (!base) {
      return yield* Effect.fail(new ScriptError({ message: "NORN_CI_BASE must name the pull request's base commit", exitCode: 1 }))
    }
    const mergeBase = (yield* runChecked(["git", "merge-base", base, "HEAD"], { cwd: root })).stdout.trim()
    const queryEnv: Record<string, string> = {
      ...affectedQueryEnv(env, tasks),
      MOON_BASE: mergeBase,
      MOON_HEAD: "HEAD",
    }
    const affectedTasksDoc = (yield* query(["tasks", "--affected", "--downstream", "deep"], queryEnv)) as {
      readonly tasks: MoonTasksMap
    }
    const affectedTasks = new Set<string>()
    for (const entries of Object.values(affectedTasksDoc.tasks)) {
      for (const entry of Object.values(entries)) {
        if (entry.target) affectedTasks.add(entry.target)
      }
    }
    if (affectedTasks.has(SHARED)) {
      return new Plan(tasks, [], affectedTasks, new Set(), { root })
    }
    const projectsDoc = (yield* query(["projects"], queryEnv)) as { readonly projects: readonly MoonProject[] }
    const projects = projectsDoc.projects
    const { rustPackages, rustTests } = yield* scanWorkspaceTests(root)
    const untested = new Set(rustPackages.filter(name => !rustTests.some(each => each.package === name && !each.ignored)))
    const owner = yield* privateSuiteOwner(mergeBase, projects, root)
    if (owner) {
      return new Plan(tasks, projects, affectedTasks, new Set(), { root, testOwner: owner, untested })
    }
    const affectedProjectsDoc = (yield* query(["projects", "--affected", "--downstream", "deep"], queryEnv)) as {
      readonly projects: readonly MoonProject[]
    }
    const affectedProjects = new Set(affectedProjectsDoc.projects.map(p => p.id))
    return new Plan(tasks, projects, affectedTasks, affectedProjects, { root, untested })
  })
}

export function isDocsOnly(paths: Iterable<string>): boolean {
  const cleaned: string[] = []
  for (const path of paths) {
    const trimmed = path.trim()
    if (trimmed) cleaned.push(trimmed)
  }
  if (cleaned.length === 0) return false
  for (const path of cleaned) {
    let normalized = path.replaceAll("\\", "/")
    while (normalized.startsWith("./")) normalized = normalized.slice(2)
    if (!normalized.endsWith(".md")) return false
    if (DOCS_ONLY_EXCLUDED_PREFIXES.some(prefix => normalized.startsWith(prefix))) return false
  }
  return true
}

export function canUseDocsChecks(core: readonly string[]): boolean {
  return core.length === ALWAYS.core!.length && ALWAYS.core!.every(target => core.includes(target))
}

export function docsOnly(root: string = REPO, env: EnvMap = currentEnv()): Effect.Effect<boolean, AppError> {
  return Effect.gen(function* () {
    const scope = env.NORN_CI_SCOPE ?? "full"
    if (scope !== "full" && scope !== "affected") {
      return yield* Effect.fail(new ScriptError({ message: `NORN_CI_SCOPE must be full or affected, not ${JSON.stringify(scope)}`, exitCode: 1 }))
    }
    if (scope !== "affected") return false
    const base = env.NORN_CI_BASE ?? ""
    if (!base) {
      return yield* Effect.fail(new ScriptError({ message: "NORN_CI_BASE must name the pull request's base commit", exitCode: 1 }))
    }
    const mergeBase = (yield* runChecked(["git", "merge-base", base, "HEAD"], { cwd: root })).stdout.trim()
    const diff = (yield* runChecked(["git", "diff", "--name-only", "--no-renames", mergeBase, "HEAD"], { cwd: root })).stdout
    return isDocsOnly(diff.split(/\r?\n/))
  })
}

export function workspacePackages(root: string = REPO): Effect.Effect<readonly string[], AppError> {
  return Effect.gen(function* () {
    const rootText = yield* readFileText(join(root, "Cargo.toml"))
    const rootToml = yield* Effect.try({
      try: () => Bun.TOML.parse(rootText),
      catch: cause => new ScriptError({ message: String(cause), exitCode: 1 }),
    })
    const members = isRecord(rootToml) && isRecord(rootToml.workspace) && Array.isArray(rootToml.workspace.members)
      ? rootToml.workspace.members.map(String)
      : []
    const names: string[] = []
    for (const member of members) {
      const mText = yield* readFileText(join(root, member, "Cargo.toml"))
      const mToml = yield* Effect.try({
        try: () => Bun.TOML.parse(mText),
        catch: cause => new ScriptError({ message: String(cause), exitCode: 1 }),
      })
      const pkg = isRecord(mToml) && isRecord(mToml.package) ? mToml.package : undefined
      if (typeof pkg?.name === "string") names.push(pkg.name)
    }
    return names.sort()
  })
}

export function parseCargoTreeFeatures(
  stdout: string,
  opts?: { readonly allowSectionHeaders?: boolean },
): Effect.Effect<ReadonlyMap<string, readonly string[]>, ScriptError> {
  const byPkg = new Map<string, Set<string>>()
  for (const rawLine of stdout.split(/\r?\n/)) {
    const stripped = rawLine.trim().replace(/\s+\(\*\)$/, "")
    if (stripped.length === 0) continue
    if (opts?.allowSectionHeaders && /^\[(?:dev|build)-dependencies\]$/.test(stripped)) continue
    const sep = stripped.lastIndexOf("|")
    if (sep <= 0) {
      return Effect.fail(new ScriptError({ message: `unexpected cargo tree line: ${stripped}`, exitCode: 1 }))
    }
    const pkg = stripped.slice(0, sep).trim().split(/\s+/)[0] ?? ""
    if (pkg.length === 0) {
      return Effect.fail(new ScriptError({ message: `missing package name in cargo tree line: ${stripped}`, exitCode: 1 }))
    }
    let set = byPkg.get(pkg)
    if (!set) {
      set = new Set<string>()
      byPkg.set(pkg, set)
    }
    const rawFeats = stripped.slice(sep + 1).trim()
    if (rawFeats.length > 0) {
      for (const part of rawFeats.split(",")) {
        const feat = part.trim()
        if (feat.length > 0) set.add(feat)
      }
    }
  }
  const result = new Map<string, readonly string[]>()
  for (const [pkg, feats] of byPkg) {
    result.set(pkg, [...feats].sort())
  }
  return Effect.succeed(result)
}

function buildCargoTreeCommand(opts?: {
  readonly includeDev?: boolean
  readonly scopeArgs?: readonly string[]
  readonly transitive?: boolean
}): [string, ...string[]] {
  const cmd: [string, ...string[]] = opts?.transitive
    ? ["cargo", "tree", "--locked", "--prefix", "none", "-f", "{p}|{f}"]
    : ["cargo", "tree", "--locked", "--no-dedupe", "--depth", "0", "--prefix", "none", "-f", "{p}|{f}"]
  if (opts?.includeDev === false) cmd.push("-e", "no-dev")
  if (opts?.scopeArgs) {
    cmd.push(...opts.scopeArgs)
  } else {
    cmd.push("--workspace")
  }
  return cmd
}

export function cargoTreeFeatures(
  root: string = REPO,
  opts?: {
    readonly includeDev?: boolean
    readonly scopeArgs?: readonly string[]
    readonly async?: boolean
    readonly transitive?: boolean
  },
): Effect.Effect<ReadonlyMap<string, readonly string[]>, AppError> {
  return Effect.gen(function* () {
    const cmd = buildCargoTreeCommand(opts)
    const res = opts?.async ? yield* runAsyncCapture(cmd, { cwd: root }) : yield* runCapture(cmd, { cwd: root })
    if (res.exitCode !== 0) {
      const detail = (res.stderr.trim() || res.stdout.trim()).split(/\r?\n/).slice(0, 8).join(" | ")
      return yield* Effect.fail(
        new ScriptError({ message: `cargo tree failed (exit ${res.exitCode}): ${detail}`, exitCode: 1 }),
      )
    }
    return yield* parseCargoTreeFeatures(res.stdout, { allowSectionHeaders: opts?.transitive === true })
  })
}

export function isExpectedNarrowedParityFailure(message: string): boolean {
  return (
    message.includes("transitive workspace feature mismatch") &&
    (message.includes("norn-canonical:") || message.includes("norn-ir:"))
  )
}

export function assertTransitiveWorkspaceFeatureParity(
  expectedBaseline: ReadonlyMap<string, readonly string[]>,
  actual: ReadonlyMap<string, readonly string[]>,
  workspaceSet: ReadonlySet<string>,
  context: string,
  opts?: { readonly ignoreDefaultFeature?: boolean },
): Effect.Effect<readonly string[], ScriptError> {
  const normalize = (feats: readonly string[]) =>
    opts?.ignoreDefaultFeature ? feats.filter(f => f !== "default") : feats
  const actualWs = [...actual.keys()].filter(pkg => workspaceSet.has(pkg)).sort()
  if (actualWs.length === 0) {
    return Effect.fail(
      new ScriptError({
        message: `transitive cargo tree output contained no workspace crates (${context})`,
        exitCode: 1,
      }),
    )
  }
  const mismatches: string[] = []
  const ignoredDefaultCrates: string[] = []
  for (const pkg of actualWs) {
    const wantRaw = expectedBaseline.get(pkg)
    if (wantRaw === undefined) {
      return Effect.fail(
        new ScriptError({
          message: `baseline transitive feature map missing workspace crate ${pkg} (${context})`,
          exitCode: 1,
        }),
      )
    }
    const gotRaw = actual.get(pkg)!
    const want = normalize(wantRaw)
    const got = normalize(gotRaw)
    if (got.length !== want.length || got.some((f, idx) => want[idx] !== f)) {
      mismatches.push(`${pkg}: got [${got.join(",")}], expected [${want.join(",")}]`)
    } else if (
      opts?.ignoreDefaultFeature &&
      (gotRaw.length !== wantRaw.length || gotRaw.some((f, idx) => wantRaw[idx] !== f))
    ) {
      ignoredDefaultCrates.push(pkg)
    }
  }
  if (mismatches.length > 0) {
    return Effect.fail(
      new ScriptError({
        message: `transitive workspace feature mismatch (${context}): ${mismatches.join("; ")}`,
        exitCode: 1,
      }),
    )
  }
  return Effect.succeed(ignoredDefaultCrates)
}

export function assertCargoTreeFeatureParity(
  expectedFull: ReadonlyMap<string, readonly string[]>,
  expectedActive: ReadonlySet<string>,
  actual: ReadonlyMap<string, readonly string[]>,
  context: string,
): Effect.Effect<void, ScriptError> {
  if (actual.size !== expectedActive.size) {
    return Effect.fail(
      new ScriptError({
        message: `cargo tree active set size mismatch (${context}): got ${actual.size}, expected ${expectedActive.size}`,
        exitCode: 1,
      }),
    )
  }
  for (const pkg of [...expectedActive].sort()) {
    const want = expectedFull.get(pkg)
    if (want === undefined) {
      return Effect.fail(
        new ScriptError({
          message: `full-workspace cargo tree output missing expected crate ${pkg} (${context})`,
          exitCode: 1,
        }),
      )
    }
    const got = actual.get(pkg)
    if (got === undefined) {
      return Effect.fail(
        new ScriptError({
          message: `cargo tree output missing active workspace crate ${pkg} (${context})`,
          exitCode: 1,
        }),
      )
    }
    if (got.length !== want.length || got.some((f, idx) => want[idx] !== f)) {
      return Effect.fail(
        new ScriptError({
          message: `cargo tree feature mismatch for ${pkg} (${context}): got [${got.join(",")}], expected [${want.join(",")}]`,
          exitCode: 1,
        }),
      )
    }
  }
  return Effect.void
}

export type CargoFeatureResolver = (
  root: string,
  includeDev: boolean,
) => Effect.Effect<ReadonlyMap<string, readonly string[]>, AppError>

export function cargoArgs(
  selected: string,
  root: string = REPO,
  shard: string = "all",
  opts?: { readonly includeDev?: boolean; readonly resolveFeatures?: CargoFeatureResolver },
): Effect.Effect<readonly string[], AppError> {
  return Effect.gen(function* () {
    const chosen = selected.trim() ? selected.trim().split(/\s+/) : []
    const packages = yield* workspacePackages(root)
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
    const active = yield* shardPackages(new Set(chosen.length > 0 ? chosen : packages), shard)
    if (active.size === 0) return []
    const args = ["--workspace"]
    for (const pkg of packages) {
      if (!active.has(pkg)) args.push("--exclude", pkg)
    }
    if (active.size === packages.length) return args
    const includeDev = opts?.includeDev ?? true
    const resolver = opts?.resolveFeatures ?? ((r, dev) => cargoTreeFeatures(r, { includeDev: dev }))
    const featureMap = yield* resolver(root, includeDev)
    const featureSpecs: string[] = []
    for (const pkg of [...active].sort()) {
      const feats = featureMap.get(pkg)
      if (feats === undefined) {
        return yield* Effect.fail(
          new ScriptError({ message: `cargo tree output missing active workspace crate: ${pkg}`, exitCode: 1 }),
        )
      }
      for (const feat of [...new Set(feats)].sort()) {
        if (feat === "default") continue
        featureSpecs.push(`${pkg}/${feat}`)
      }
    }
    if (featureSpecs.length > 0) args.push("--features", featureSpecs.join(","))
    return args
  })
}

export function verifyCargoFeatureParity(root: string = REPO): Effect.Effect<void, AppError> {
  return Effect.gen(function* () {
    const packages = yield* workspacePackages(root)
    const t0 = Date.now()
    const fullDev = yield* cargoTreeFeatures(root, { includeDev: true })
    const t1 = Date.now()
    const fullNoDev = yield* cargoTreeFeatures(root, { includeDev: false })
    const t2 = Date.now()
    yield* writeLine(`cargo tree full workspace: dev=${t1 - t0}ms no-dev=${t2 - t1}ms crates=${packages.length}`)
    const formatFeatureSummary = (map: ReadonlyMap<string, readonly string[]>) =>
      [...map.entries()]
        .filter(([, feats]) => feats.length > 0)
        .sort(([a], [b]) => a.localeCompare(b))
        .map(([pkg, feats]) => `${pkg}=[${feats.join(",")}]`)
        .join(" ")
    yield* writeLine(`cargo tree features (dev): ${formatFeatureSummary(fullDev)}`)
    yield* writeLine(`cargo tree features (no-dev): ${formatFeatureSummary(fullNoDev)}`)

    for (const includeDev of [true, false] as const) {
      const tStart = Date.now()
      const apiArgs = yield* cargoArgs("norn-api", root, "all", { includeDev })
      const elapsed = Date.now() - tStart
      const featIdx = apiArgs.indexOf("--features")
      const apiFeats = featIdx >= 0 ? apiArgs[featIdx + 1]! : ""
      yield* writeLine(`cargo-args norn-api (${includeDev ? "dev" : "no-dev"}, ${elapsed}ms): ${apiFeats}`)
      const expectedApiFeats = [...((includeDev ? fullDev : fullNoDev).get("norn-api") ?? [])]
        .filter(f => f !== "default")
        .sort()
        .map(f => `norn-api/${f}`)
        .join(",")
      if (apiFeats !== expectedApiFeats || !apiFeats.split(",").includes("norn-api/native")) {
        return yield* Effect.fail(
          new ScriptError({
            message: `norn-api features mismatch (${includeDev ? "dev" : "no-dev"}): got ${JSON.stringify(apiFeats)}, expected ${JSON.stringify(expectedApiFeats)}`,
            exitCode: 1,
          }),
        )
      }
    }

    const cases: { readonly chosen: readonly string[]; readonly shard: "all" | "shard-1" | "shard-2"; readonly includeDev: boolean }[] = []
    for (const includeDev of [true, false] as const) {
      for (const pkg of packages) {
        cases.push({ chosen: [pkg], shard: "all", includeDev })
      }
      cases.push({ chosen: [], shard: "shard-1", includeDev })
      cases.push({ chosen: [], shard: "shard-2", includeDev })
      let seed = includeDev ? 0x51a7f00d : 0x2c9e13b7
      const nextRand = () => {
        seed = (Math.imul(seed, 1664525) + 1013904223) >>> 0
        return seed
      }
      for (let i = 0; i < 36; i += 1) {
        const size = 2 + (nextRand() % Math.max(1, packages.length - 2))
        const pool = [...packages]
        const picked: string[] = []
        for (let k = 0; k < size && pool.length > 0; k += 1) {
          const idx = nextRand() % pool.length
          picked.push(pool.splice(idx, 1)[0]!)
        }
        cases.push({ chosen: picked.sort(), shard: "all", includeDev })
      }
    }

    const verifyStart = Date.now()
    yield* Effect.forEach(
      cases,
      ({ chosen, shard, includeDev }) =>
        Effect.gen(function* () {
          const expectedFull = includeDev ? fullDev : fullNoDev
          const expectedActive = yield* shardPackages(new Set(chosen.length > 0 ? chosen : packages), shard)
          const args = yield* cargoArgs(chosen.join(" "), root, shard, {
            includeDev,
            resolveFeatures: () => Effect.succeed(expectedFull),
          })
          const excluded = new Set<string>()
          const featureSpecs: string[] = []
          for (let i = 0; i < args.length; i += 1) {
            if (args[i] === "--exclude" && i + 1 < args.length) {
              excluded.add(args[++i]!)
            } else if (args[i] === "--features" && i + 1 < args.length) {
              for (const spec of args[++i]!.split(",")) featureSpecs.push(spec)
            }
          }
          for (const spec of featureSpecs) {
            const slash = spec.indexOf("/")
            const pkg = slash > 0 ? spec.slice(0, slash) : ""
            if (!expectedActive.has(pkg) || excluded.has(pkg)) {
              return yield* Effect.fail(
                new ScriptError({
                  message: `cargoArgs named excluded/unselected crate in --features: ${spec} (selection=[${chosen.join(",")}], shard=${shard})`,
                  exitCode: 1,
                }),
              )
            }
          }
          const actual = yield* cargoTreeFeatures(root, { includeDev, scopeArgs: args, async: true })
          yield* assertCargoTreeFeatureParity(
            expectedFull,
            expectedActive,
            actual,
            `${includeDev ? "dev" : "no-dev"}, selection=[${chosen.join(",")}], shard=${shard}`,
          )
        }),
      { concurrency: 4 },
    )
    const wsSet = new Set(packages)
    const fullDevTransitive = yield* cargoTreeFeatures(root, { includeDev: true, transitive: true })
    let shard2Transitive: ReadonlyMap<string, readonly string[]> | null = null
    for (const shard of ["shard-1", "shard-2"] as const) {
      const shardScope = yield* cargoArgs("", root, shard, {
        includeDev: true,
        resolveFeatures: () => Effect.succeed(fullDev),
      })
      const shardTransitive = yield* cargoTreeFeatures(root, {
        includeDev: true,
        scopeArgs: shardScope,
        transitive: true,
        async: true,
      })
      const ignoredDefaultCrates = yield* assertTransitiveWorkspaceFeatureParity(
        fullDevTransitive,
        shardTransitive,
        wsSet,
        `dev transitive ${shard} vs full workspace`,
        shard === "shard-1" ? { ignoreDefaultFeature: true } : undefined,
      )
      if (shard === "shard-1") {
        yield* writeLine(
          `shard-1 ignores default for: ${ignoredDefaultCrates.length > 0 ? ignoredDefaultCrates.join(", ") : "none"}`,
        )
      }
      if (shard === "shard-2") shard2Transitive = shardTransitive
    }
    const narrowedShard2Scope = yield* cargoArgs("norn-api norn-cli", root, "shard-2", {
      includeDev: true,
      resolveFeatures: () => Effect.succeed(fullDev),
    })
    const narrowedShard2Transitive = yield* cargoTreeFeatures(root, {
      includeDev: true,
      scopeArgs: narrowedShard2Scope,
      transitive: true,
      async: true,
    })
    const narrowedCheck = yield* Effect.result(
      assertTransitiveWorkspaceFeatureParity(
        shard2Transitive!,
        narrowedShard2Transitive,
        wsSet,
        "negative self-check narrowed shard-2 (norn-api norn-cli)",
      ),
    )
    if (Result.isSuccess(narrowedCheck)) {
      return yield* Effect.fail(
        new ScriptError({
          message:
            "verifyCargoFeatureParity negative self-check failed: narrowed shard-2 cargoArgs (norn-api norn-cli) unexpectedly passed transitive workspace feature parity",
          exitCode: 1,
        }),
      )
    }
    if (!isExpectedNarrowedParityFailure(narrowedCheck.failure.message)) {
      return yield* Effect.fail(
        new ScriptError({
          message: `verifyCargoFeatureParity negative self-check failed for an unexpected reason: ${narrowedCheck.failure.message}`,
          exitCode: 1,
        }),
      )
    }
    yield* writeLine(
      `cargo feature parity passed across ${cases.length} selections + 2 transitive shard checks + 1 negative self-check in ${Date.now() - verifyStart}ms`,
    )
  })
}

export function formatPlanReport(
  plan: Plan,
  opts?: { readonly splitChecks?: boolean; readonly shardNativeTests?: boolean },
): Effect.Effect<string, AppError> {
  return Effect.gen(function* () {
    const selectedCrates = yield* plan.crates()
    const lines = ["| group | targets |", "|---|---|"]
    const groups = opts?.splitChecks
      ? yield* plan.groups({ splitChecks: true, ...(opts.shardNativeTests ? { shardNativeTests: true } : {}) })
      : GROUPS
    const chosen = new Set<string>()
    const list = (names: readonly string[]) => names.map(name => `\`${name}\``).join(" ") || "none"
    for (const group of ["core", ...groups]) {
      const targets = yield* plan.targets(group)
      for (const target of targets) chosen.add(target)
      lines.push(`| ${group} | ${list(targets)} |`)
    }
    const known = [CORE_GROUP, ...GROUPS.map(group => `scripts:${group}`)].flatMap(group => plan.deps(group))
    if (!plan.full) lines.push(`| not affected | ${list(known.filter(target => !chosen.has(target)))} |`)
    lines.push("")
    lines.push(`Crates: ${selectedCrates === null ? "all" : selectedCrates.join(" ") || "none"}`)
    return lines.join("\n")
  })
}

export function workerPlan(
  plan: Plan,
  groups: readonly string[],
  env: EnvMap = currentEnv(),
): Effect.Effect<string, AppError> {
  return Effect.gen(function* () {
    const selectedCrates = yield* plan.crates()
    const targets: Record<string, readonly string[]> = {}
    for (const group of ["core", ...groups]) {
      targets[group] = yield* plan.targets(group)
    }
    const head = env.GITHUB_SHA
    const base = env.NORN_CI_BASE
    if (head === undefined || base === undefined) {
      return yield* Effect.fail(new ScriptError({ message: "GITHUB_SHA and NORN_CI_BASE must be set", exitCode: 1 }))
    }
    return JSON.stringify({
      head,
      base,
      crates: selectedCrates === null ? "" : selectedCrates.join(" ") || "none",
      targets,
    })
  })
}

export function plannedSelection(
  group: string,
  opts?: { readonly env?: EnvMap; readonly root?: string },
): Effect.Effect<readonly string[] | null, AppError> {
  return Effect.gen(function* () {
    const env = opts?.env ?? currentEnv()
    const root = opts?.root ?? REPO
    const raw = env.NORN_CI_SELECTION
    if (!raw || env.NORN_CI_SCOPE !== "affected") return null
    const data = yield* Effect.try({
      try: () => JSON.parse(raw) as unknown,
      catch: cause => new ScriptError({ message: `invalid CI selection JSON: ${String(cause)}`, exitCode: 1 }),
    })
    if (!isRecord(data) || !isRecord(data.targets)) {
      return yield* Effect.fail(new ScriptError({ message: "invalid CI selection", exitCode: 1 }))
    }
    const head = (yield* runChecked(["git", "rev-parse", "HEAD"], { cwd: root })).stdout.trim()
    if (data.head !== head || data.base !== env.NORN_CI_BASE) {
      return yield* Effect.fail(new ScriptError({ message: "CI plan does not match this checkout", exitCode: 1 }))
    }
    const targets = data.targets[group]
    const cratesVal = data.crates
    const alwaysList = ALWAYS[group] ?? []
    if (
      !Array.isArray(targets) ||
      targets.length === 0 ||
      targets.some(t => typeof t !== "string" || !/^\w[\w.-]*:\w[\w.-]*$/.test(t)) ||
      typeof cratesVal !== "string" ||
      !/^[\w -]*$/.test(cratesVal) ||
      !alwaysList.every(req => targets.includes(req))
    ) {
      return yield* Effect.fail(new ScriptError({ message: "invalid CI selection", exitCode: 1 }))
    }
    return [cratesVal, ...(targets as string[])]
  })
}

export function taskArchives(cache: string, subset?: "lint" | "cell"): string[] {
  const statesDir = join(cache, "states")
  if (!existsSync(statesDir)) return []
  const archives = new Set<string>()
  for (const project of readdirSync(statesDir)) {
    const projDir = join(statesDir, project)
    if (!lstatSync(projDir, { throwIfNoEntry: false })?.isDirectory()) continue
    for (const task of readdirSync(projDir)) {
      const taskDir = join(projDir, task)
      if (!lstatSync(taskDir, { throwIfNoEntry: false })?.isDirectory()) continue
      const target = `${project}:${task}`
      const statePath = join(taskDir, "lastRun.json")
      if (subset && !ARCHIVE_SUBSETS[subset].has(target)) continue
      if (!isRegularFile(statePath)) continue
      const parsed = Effect.runSync(
        Effect.result(
          Effect.flatMap(readFileText(statePath), text =>
            Effect.try({
              try: () => JSON.parse(text) as unknown,
              catch: () => "invalid-json",
            }),
          ),
        ),
      )
      if (parsed._tag !== "Success" || !isRecord(parsed.success)) {
        if (subset) continue
        return []
      }
      const result = parsed.success
      const digest = result.hash
      if (result.exitCode !== 0 || result.target !== target) continue
      if (typeof digest !== "string" || !/^[0-9a-f]{64}$/.test(digest)) continue
      const archivePath = join(cache, "outputs", `${digest}.tar.gz`)
      if (isRegularFile(archivePath)) {
        archives.add(`${digest}.tar.gz`)
      }
    }
  }
  return [...archives].sort()
}

const COMPILER_FILE_RE =
  /^(lint|checker|cell|demo|native|shard-[12]|rivet-(?:clippy|doc|test)|datafusion-(?:check|test)|wasm-(?:target|checker|cell|cell-conformance))\.\d+\.json$/

const COMPILER_KEYS = [
  "session_duration_ns",
  "hits",
  "misses",
  "unconsulted",
  "prefetched_actions",
  "downloaded_bytes",
  "uploaded_bytes",
  "predictions_loaded",
  "remote_manifest_lookups",
  "remote_failures",
  "remote_skipped",
] as const

const SHARED_STATE_KEYS = [
  "restored_compilations",
  "fetched_bytes",
  "fetch_duration_ns",
  "unpack_duration_ns",
  "packed_units",
  "packed_bytes",
  "pack_duration_ns",
] as const

const ROUTINE_BYPASS_PROBES = new Set([
  "compiler-query",
  "standard-input",
  "cc-compiler-query",
  "cc-standard-input",
])

export interface CompilerSessionStats {
  readonly session: string
  readonly durationNs: number
  readonly hits: number
  readonly misses: number
  readonly unconsulted: number
  readonly bypasses: number | null
  readonly topBypassReason: string | null
  readonly prefetchedActions: number
  readonly downloadedBytes: number
  readonly uploadedBytes: number
  readonly predictionsLoaded: number
  readonly remoteManifestLookups: number
  readonly remoteFailures: number
  readonly remoteSkipped: number
  readonly sharedState: readonly [number, number, number, number, number, number, number] | null
}

function isU64Int(value: unknown): value is number {
  return typeof value === "number" && Number.isInteger(value) && value >= 0 && value < 2 ** 64
}

export function readCompilerSessions(directory: string): CompilerSessionStats[] {
  let names: string[]
  try {
    if (!existsSync(directory) || !lstatSync(directory, { throwIfNoEntry: false })?.isDirectory()) return []
    names = readdirSync(directory).sort()
  } catch {
    return []
  }
  const sessions: CompilerSessionStats[] = []
  for (const name of names) {
    const match = COMPILER_FILE_RE.exec(name)
    if (!match) continue
    const filePath = join(directory, name)
    let regular = false
    try {
      regular = isRegularFile(filePath)
    } catch {
      continue
    }
    if (!regular) continue
    const parsed = Effect.runSync(
      Effect.result(
        Effect.flatMap(readFileText(filePath), text =>
          Effect.try({
            try: () => JSON.parse(text) as unknown,
            catch: () => "invalid-json",
          }),
        ),
      ),
    )
    if (parsed._tag !== "Success" || !isRecord(parsed.success)) continue
    const stats = parsed.success
    if (stats.version !== 6) continue
    const nums: number[] = []
    let valid = true
    for (const k of COMPILER_KEYS) {
      const v = stats[k]
      if (!isU64Int(v)) {
        valid = false
        break
      }
      nums.push(v)
    }
    if (!valid) continue
    const [
      durationNs,
      hits,
      misses,
      unconsulted,
      prefetchedActions,
      downloadedBytes,
      uploadedBytes,
      predictionsLoaded,
      remoteManifestLookups,
      remoteFailures,
      remoteSkipped,
    ] = nums as [number, number, number, number, number, number, number, number, number, number, number]
    let bypasses: number | null = 0
    let topBypassReason: string | null = null
    if (stats.bypasses !== undefined) {
      if (!isRecord(stats.bypasses)) {
        bypasses = null
      } else {
        let bypassesBig = 0n
        let topCount = 0
        let bypassValid = true
        for (const [kind, count] of Object.entries(stats.bypasses)) {
          if (!isU64Int(count)) {
            bypassValid = false
            break
          }
          if (ROUTINE_BYPASS_PROBES.has(kind)) continue
          bypassesBig += BigInt(count)
          if (
            count > topCount ||
            (count === topCount && count > 0 && (topBypassReason === null || kind < topBypassReason))
          ) {
            topCount = count
            topBypassReason = kind
          }
        }
        if (!bypassValid) {
          bypasses = null
          topBypassReason = null
        } else {
          bypasses = Number(bypassesBig)
        }
      }
    }
    const stateVals = SHARED_STATE_KEYS.map(k => stats[`shared_state_${k}`])
    const sharedState = stateVals.every(isU64Int)
      ? (stateVals as [number, number, number, number, number, number, number])
      : null
    sessions.push({
      session: match[1]!,
      durationNs,
      hits,
      misses,
      unconsulted,
      bypasses,
      topBypassReason,
      prefetchedActions,
      downloadedBytes,
      uploadedBytes,
      predictionsLoaded,
      remoteManifestLookups,
      remoteFailures,
      remoteSkipped,
      sharedState,
    })
  }
  return sessions
}

function sanitizeAnnotationValue(v: string | undefined, fallback: string): string {
  return (v ?? fallback).replace(/[\r\n%]/g, "").trim() || fallback
}

export function mbxRemoteCacheWarning(
  sessions: readonly (Pick<
    CompilerSessionStats,
    "hits" | "misses" | "downloadedBytes" | "uploadedBytes" | "remoteFailures" | "remoteSkipped"
  > & { readonly unconsulted?: number })[],
  opts?: { readonly remoteEnabled?: boolean; readonly remoteMode?: string; readonly namespace?: string },
): string | null {
  if (!opts?.remoteEnabled || sessions.length === 0) return null
  let hits = 0
  let misses = 0
  let unconsulted = 0
  let downloadedBytes = 0
  let uploadedBytes = 0
  let remoteFailures = 0
  let remoteSkipped = 0
  for (const s of sessions) {
    hits += s.hits
    misses += s.misses
    unconsulted += s.unconsulted ?? 0
    downloadedBytes += s.downloadedBytes
    uploadedBytes += s.uploadedBytes
    remoteFailures += s.remoteFailures
    remoteSkipped += s.remoteSkipped
  }
  if (remoteFailures === 0) return null
  const degraded = BigInt(remoteFailures) + BigInt(remoteSkipped)
  const uploadCandidates = opts.remoteMode === "read-write" ? BigInt(misses) + BigInt(unconsulted) : BigInt(misses)
  const attempts = BigInt(hits) + (uploadCandidates > degraded ? uploadCandidates : degraded)
  const majorityDegraded = attempts > 0n && degraded * 2n > attempts
  const writerUploadsZero = opts.remoteMode === "read-write" && uploadCandidates >= 10n && uploadedBytes === 0
  if (!majorityDegraded && !writerUploadsZero) return null
  const ns = sanitizeAnnotationValue(opts.namespace, "unknown")
  const mode = sanitizeAnnotationValue(opts.remoteMode, "read-only")
  return (
    `mbx remote cache degraded (${ns}, mode=${mode}): ${remoteFailures} failures, ${remoteSkipped} skipped, ` +
    `${hits} hits, ${misses} misses, ${(downloadedBytes / 2 ** 20).toFixed(1)} MiB downloaded, ` +
    `${(uploadedBytes / 2 ** 20).toFixed(1)} MiB uploaded`
  )
}

export function mbxBypassWarnings(
  sessions: readonly Pick<
    CompilerSessionStats,
    "session" | "hits" | "misses" | "unconsulted" | "bypasses" | "topBypassReason"
  >[],
  opts?: { readonly namespace?: string },
): string[] {
  const ns = sanitizeAnnotationValue(opts?.namespace, "unknown")
  const warnings: string[] = []
  for (const s of sessions) {
    if (
      !isU64Int(s.bypasses) ||
      !isU64Int(s.hits) ||
      !isU64Int(s.misses) ||
      !isU64Int(s.unconsulted) ||
      s.bypasses < 10
    ) {
      continue
    }
    const bypassed = BigInt(s.bypasses)
    const total = BigInt(s.hits) + BigInt(s.misses) + BigInt(s.unconsulted) + bypassed
    if (total === 0n || bypassed * 2n <= total) continue
    const pct = Number((bypassed * 1000n) / total) / 10
    const session = sanitizeAnnotationValue(s.session, "unknown")
    const reason = s.topBypassReason ? sanitizeAnnotationValue(s.topBypassReason, "") : ""
    const reasonPart = reason ? `, top=${reason}` : ""
    warnings.push(
      `mbx cache mostly bypassed (${session}, ${ns}): ${s.bypasses}/${total} compilations bypassed ` +
        `(${pct.toFixed(1)}%${reasonPart}), ${s.hits} hits, ${s.misses} misses, ${s.unconsulted} not looked up`,
    )
  }
  return warnings
}

export function compilerSessions(
  directory: string,
  opts?: { readonly remoteEnabled?: boolean; readonly remoteMode?: string; readonly namespace?: string },
): string[] {
  const sessions = readCompilerSessions(directory)
  if (sessions.length === 0) return []
  const rows: string[] = []
  let incremental: string[] = []
  for (const s of sessions) {
    rows.push(
      `| ${s.session} | ${(s.durationNs / 1e9).toFixed(1)} | ${s.hits} | ${s.misses} | ${s.unconsulted} | ${s.bypasses ?? "n/a"} | ${s.prefetchedActions} | ${(s.downloadedBytes / 2 ** 20).toFixed(1)} | ` +
        `${(s.uploadedBytes / 2 ** 20).toFixed(1)} | ${s.predictionsLoaded} | ${s.remoteManifestLookups} | ${s.remoteFailures} | ${s.remoteSkipped} |`,
    )
    if (s.sharedState) {
      const [restored, fetchedBytes, fetchNs, unpackNs, packed, packedBytes, packNs] = s.sharedState
      incremental.push(
        `| ${s.session} | ${restored} | ${(fetchedBytes / 2 ** 20).toFixed(1)} | ${(fetchNs / 1e9).toFixed(2)} | ` +
          `${(unpackNs / 1e9).toFixed(2)} | ${packed} | ${(packedBytes / 2 ** 20).toFixed(1)} | ${(packNs / 1e9).toFixed(2)} |`,
      )
    }
  }
  const remoteWarning = mbxRemoteCacheWarning(sessions, opts)
  const warnings = [
    ...(remoteWarning ? [remoteWarning] : []),
    ...mbxBypassWarnings(sessions, opts),
  ]
  const warningBlock =
    warnings.length > 0
      ? ["", "> [!WARNING]", ...warnings.flatMap((w, i) => (i === 0 ? [`> ${w}`] : [">", `> ${w}`]))]
      : []
  if (incremental.length > 0) {
    incremental = [
      "",
      "Incremental state (cumulative seconds, operations may overlap)",
      "",
      "| Session | Seeded compilations | Fetch MiB | Fetch s | Unpack s | Packed units | Pack MiB | Pack s |",
      `|---|${"---:|".repeat(7)}`,
      ...incremental,
    ]
  }
  return [
    ...warningBlock,
    "",
    "| Compiler session | Seconds | Hits | Misses | No lookup | Bypassed | Prefetched | Download MiB | Upload MiB | Predictions | Manifest lookups | Remote errors | Remote skipped |",
    `|---|${"---:|".repeat(12)}`,
    ...rows,
    ...incremental,
  ]
}

interface XmlNode {
  readonly tag: string
  readonly attrs: Readonly<Record<string, string>>
  readonly children: readonly (XmlNode | string)[]
}

function decodeXmlEntities(text: string): string {
  return text.replace(/&(quot|apos|lt|gt|amp|#\d+|#x[0-9a-fA-F]+);/g, (_m, ent: string) => {
    switch (ent) {
      case "quot": return '"'
      case "apos": return "'"
      case "lt": return "<"
      case "gt": return ">"
      case "amp": return "&"
      default: {
        if (ent.startsWith("#x")) return String.fromCodePoint(Number.parseInt(ent.slice(2), 16))
        if (ent.startsWith("#")) return String.fromCodePoint(Number.parseInt(ent.slice(1), 10))
        return `&${ent};`
      }
    }
  })
}

function parseSimpleXml(xml: string): XmlNode | null {
  let pos = 0
  const len = xml.length

  const skipWs = () => {
    while (pos < len && /\s/.test(xml[pos]!)) pos += 1
  }

  const skipProlog = () => {
    while (pos < len) {
      skipWs()
      if (xml.startsWith("<?", pos)) {
        const end = xml.indexOf("?>", pos + 2)
        if (end === -1) return false
        pos = end + 2
      } else if (xml.startsWith("<!--", pos)) {
        const end = xml.indexOf("-->", pos + 4)
        if (end === -1) return false
        pos = end + 3
      } else {
        break
      }
    }
    return true
  }

  const parseElement = (): XmlNode | null => {
    skipWs()
    if (xml[pos] !== "<") return null
    pos += 1
    const tagStart = pos
    while (pos < len && /[\w.:-]/.test(xml[pos]!)) pos += 1
    const tag = xml.slice(tagStart, pos)
    if (!tag) return null
    const attrs: Record<string, string> = {}
    while (pos < len) {
      skipWs()
      if (xml.startsWith("/>", pos)) {
        pos += 2
        return { tag, attrs, children: [] }
      }
      if (xml[pos] === ">") {
        pos += 1
        break
      }
      const attrStart = pos
      while (pos < len && /[\w.:-]/.test(xml[pos]!)) pos += 1
      const attrName = xml.slice(attrStart, pos)
      if (!attrName) return null
      skipWs()
      if (xml[pos] !== "=") return null
      pos += 1
      skipWs()
      const quote = xml[pos]
      if (quote !== '"' && quote !== "'") return null
      pos += 1
      const valStart = pos
      const valEnd = xml.indexOf(quote, pos)
      if (valEnd === -1) return null
      attrs[attrName] = decodeXmlEntities(xml.slice(valStart, valEnd))
      pos = valEnd + 1
    }
    const children: (XmlNode | string)[] = []
    while (pos < len) {
      if (xml.startsWith("</", pos)) {
        pos += 2
        const closeEnd = xml.indexOf(">", pos)
        if (closeEnd === -1) return null
        const closeTag = xml.slice(pos, closeEnd).trim()
        if (closeTag !== tag) return null
        pos = closeEnd + 1
        return { tag, attrs, children }
      }
      if (xml.startsWith("<![CDATA[", pos)) {
        const end = xml.indexOf("]]>", pos + 9)
        if (end === -1) return null
        children.push(xml.slice(pos + 9, end))
        pos = end + 3
      } else if (xml.startsWith("<!--", pos)) {
        const end = xml.indexOf("-->", pos + 4)
        if (end === -1) return null
        pos = end + 3
      } else if (xml[pos] === "<") {
        const child = parseElement()
        if (!child) return null
        children.push(child)
      } else {
        const nextTag = xml.indexOf("<", pos)
        if (nextTag === -1) return null
        children.push(decodeXmlEntities(xml.slice(pos, nextTag)))
        pos = nextTag
      }
    }
    return null
  }

  if (!skipProlog()) return null
  const root = parseElement()
  if (!root) return null
  if (!skipProlog()) return null
  skipWs()
  return pos === len ? root : null
}

function xmlIterText(node: XmlNode): string {
  let out = ""
  for (const child of node.children) {
    out += typeof child === "string" ? child : xmlIterText(child)
  }
  return out
}

function readBoundedJunit(path: string, maxBytes: number): Uint8Array | null {
  const lst = lstatSync(path, { throwIfNoEntry: false })
  if (!lst || lst.isSymbolicLink() || !lst.isFile()) return null
  const flags = constants.O_RDONLY | (constants.O_NOFOLLOW ?? 0) | (constants.O_NONBLOCK ?? 0)
  const opened = Effect.runSync(
    Effect.result(
      Effect.try({
        try: () => openSync(path, flags),
        catch: () => "open-failed",
      }),
    ),
  )
  if (opened._tag !== "Success") return null
  const fd = opened.success
  return Effect.runSync(
    Effect.ensuring(
      Effect.sync(() => {
        const st = fstatSync(fd)
        if (!st.isFile() || st.size > maxBytes) return null
        const res = Effect.runSync(Effect.result(readFileBytes(path)))
        if (res._tag !== "Success" || res.success.length > maxBytes) return null
        return res.success
      }),
      Effect.sync(() => {
        closeSync(fd)
      }),
    ),
  )
}

export function staleProofArtifacts(junitPath: string, maxBytes: number = MAX_JUNIT_BYTES): string[] {
  const raw = readBoundedJunit(junitPath, maxBytes)
  if (!raw || raw.includes(0)) return []
  const text = new TextDecoder().decode(raw)
  if (/<!(?:DOCTYPE|ENTITY)\b/i.test(text)) return []
  const root = parseSimpleXml(text)
  if (!root || root.tag !== "testsuites" || "xmlns" in root.attrs) return []
  const found = new Set<string>()
  for (const suite of root.children) {
    if (typeof suite === "string" || suite.tag !== "testsuite" || suite.attrs.name !== STALE_PROOF_SUITE) continue
    for (const tc of suite.children) {
      if (typeof tc === "string" || tc.tag !== "testcase" || tc.attrs.name !== STALE_PROOF_TEST) continue
      const outcomes = tc.children.filter(
        (c): c is XmlNode => typeof c !== "string" && (c.tag === "failure" || c.tag === "error"),
      )
      if (outcomes.length === 0) continue
      const chunks: string[] = []
      for (const child of outcomes) {
        if (child.attrs.message) chunks.push(child.attrs.message)
      }
      for (const child of tc.children) {
        if (
          typeof child !== "string" &&
          (child.tag === "failure" || child.tag === "error" || child.tag === "system-out" || child.tag === "system-err")
        ) {
          const t = xmlIterText(child)
          if (t) chunks.push(t)
        }
      }
      const joined = chunks.join("\n")
      STALE_PROOF_RE.lastIndex = 0
      for (let m = STALE_PROOF_RE.exec(joined); m !== null; m = STALE_PROOF_RE.exec(joined)) {
        const inner = m[1]!.trim()
        if (/^"[^"\r\n]+"(?:,\s*"[^"\r\n]+")*$/.test(inner)) {
          const tokenRe = /"([^"\r\n]+)"/g
          for (let tm = tokenRe.exec(inner); tm !== null; tm = tokenRe.exec(inner)) {
            const token = tm[1]!
            if (STALE_PROOF_ARTIFACTS.has(token)) found.add(token)
          }
        }
      }
    }
  }
  return [...found].sort()
}

function ciRest1Junit(reportPath: string, env: EnvMap): string {
  const parent1 = dirname(reportPath)
  const parent2 = dirname(parent1)
  const root = basename(parent1) === "cache" && basename(parent2) === ".moon" ? dirname(parent2) : REPO
  const target = (env.CARGO_TARGET_DIR ?? "").trim()
  let base = target ? target : join(root, "target")
  if (!isAbsolute(base)) base = join(root, base)
  return join(base, "nextest/ci-rest-1/junit.xml")
}

function staleProofGuideLink(env: EnvMap): string {
  const server = (env.GITHUB_SERVER_URL ?? "").replace(/\/+$/, "")
  const repo = env.GITHUB_REPOSITORY ?? ""
  const sha = env.GITHUB_SHA ?? ""
  const url =
    /^https:\/\/[A-Za-z0-9.-]+(?::\d+)?$/.test(server) &&
    /^[\w.-]+\/[\w.-]+$/.test(repo) &&
    /^[0-9a-f]{40}$/.test(sha)
      ? `${server}/${repo}/blob/${sha}/${STALE_PROOF_README}#${STALE_PROOF_ANCHOR}`
      : `${STALE_PROOF_README}#${STALE_PROOF_ANCHOR}`
  return `[\`${STALE_PROOF_README}\` (Fresh bounded capture)](${url})`
}

export function taskTimes(
  reportPath: string,
  opts?: { readonly junit?: string; readonly env?: EnvMap; readonly maxJunitBytes?: number },
): Effect.Effect<string, AppError> {
  return Effect.gen(function* () {
    const env = opts?.env ?? currentEnv()
    const raw = yield* readFileText(reportPath)
    const data = yield* Effect.try({
      try: () => JSON.parse(raw) as unknown,
      catch: cause => new ScriptError({ message: String(cause), exitCode: 1 }),
    })
    if (!isRecord(data) || !Array.isArray(data.actions) || !isRecord(data.duration)) {
      return yield* Effect.fail(new ScriptError({ message: `${reportPath}: malformed runReport`, exitCode: 1 }))
    }
    const rows: (readonly [number, string, string])[] = []
    let tests1Failed = false
    for (const action of data.actions) {
      if (!isRecord(action) || !isRecord(action.node)) continue
      const node = action.node
      if (node.action !== "run-task") continue
      const params = isRecord(node.params) ? node.params : undefined
      const name = typeof params?.target === "string" ? params.target : ""
      const status = typeof action.status === "string" ? action.status : ""
      if (name === "rust:tests-1" && (status === "failed" || status === "failed-and-abort")) {
        tests1Failed = true
      }
      if (!isRecord(action.duration) || typeof action.duration.secs !== "number") continue
      if (/^[\w.-]+:[\w.-]+$/.test(name) && /^[\w-]+$/.test(status)) {
        rows.push([action.duration.secs, name, status])
      }
    }
    const cached = rows.filter(([, , status]) => status.startsWith("cached")).length
    const totalSecs = Number(data.duration.secs)
    const lines: string[] = [
      `Moon pass took ${totalSecs}s. ${cached}/${rows.length} tasks cached.`,
      "",
      "| Slowest tasks | Seconds | Result |",
      "|---|---:|---|",
    ]
    const slowest = [...rows]
      .sort((a, b) => (b[0] !== a[0] ? b[0] - a[0] : b[1] > a[1] ? 1 : b[1] < a[1] ? -1 : 0))
      .slice(0, 5)
    for (const [secs, name, status] of slowest) {
      lines.push(`| \`${name}\` | ${secs} | ${status} |`)
    }
    if (env.NORN_CI_MBX_REPORTS) {
      lines.push(
        ...compilerSessions(env.NORN_CI_MBX_REPORTS, {
          remoteEnabled: Boolean(env.MBX_REMOTE_URL),
          ...(env.MBX_REMOTE_MODE ? { remoteMode: env.MBX_REMOTE_MODE } : {}),
          ...(env.MBX_REMOTE_NAMESPACE ? { namespace: env.MBX_REMOTE_NAMESPACE } : {}),
        }),
      )
    }
    if (tests1Failed) {
      const junit = opts?.junit ?? ciRest1Junit(reportPath, env)
      const stale = staleProofArtifacts(junit, opts?.maxJunitBytes ?? MAX_JUNIT_BYTES)
      if (stale.length > 0) {
        const items = stale.map(a => `\`${a}\``).join(", ")
        lines.push(
          "",
          `Stale constitution proof artifacts (\`${STALE_PROOF_TEST}\`): ${items}. See ${staleProofGuideLink(env)}.`,
        )
      }
    }
    return `${lines.join("\n")}\n`
  })
}

export function runAffected(
  argv: readonly string[],
  opts?: { readonly root?: string; readonly env?: EnvMap; readonly resolveFeatures?: CargoFeatureResolver },
): Effect.Effect<number, AppError> {
  return Effect.gen(function* () {
    const root = opts?.root ?? REPO
    const env = opts?.env ?? currentEnv()
    const [cmd, ...rest] = argv
    if (!cmd) {
      return yield* Effect.fail(new ScriptError({ message: "usage: affected.ts <groups|docs-only|targets|selection|crates|cargo-args|check-cargo-features|report|task-archives|task-times>", exitCode: 2 }))
    }

    if (cmd === "cargo-args") {
      let shard = "all"
      let includeDev = true
      for (let i = 0; i < rest.length; i += 1) {
        if (rest[i] === "--shard") {
          const val = rest[i + 1]
          if (val !== "all" && val !== "shard-1" && val !== "shard-2") {
            return yield* Effect.fail(new ScriptError({ message: `invalid --shard: ${val ?? ""}`, exitCode: 2 }))
          }
          shard = val
          i += 1
        } else if (rest[i] === "--no-dev") {
          includeDev = false
        } else {
          return yield* Effect.fail(new ScriptError({ message: `unexpected cargo-args flag: ${rest[i]}`, exitCode: 2 }))
        }
      }
      const cargoOpts = opts?.resolveFeatures ? { includeDev, resolveFeatures: opts.resolveFeatures } : { includeDev }
      const out = yield* cargoArgs(env.NORN_CI_CRATES ?? "", root, shard, cargoOpts)
      if (out.length > 0) yield* writeLine(out.join("\n"))
      return 0
    }

    if (cmd === "check-cargo-features") {
      yield* verifyCargoFeatureParity(root)
      return 0
    }

    if (cmd === "docs-only") {
      const result = yield* docsOnly(root, env)
      yield* writeLine(result ? "true" : "false")
      return 0
    }

    if (cmd === "task-archives") {
      let subset: "lint" | "cell" | undefined
      for (let i = 0; i < rest.length; i += 1) {
        if (rest[i] === "--subset") {
          const val = rest[i + 1]
          if (val !== "lint" && val !== "cell") {
            return yield* Effect.fail(new ScriptError({ message: `invalid --subset: ${val ?? ""}`, exitCode: 2 }))
          }
          subset = val
          i += 1
        }
      }
      for (const archive of taskArchives(join(root, ".moon/cache"), subset)) {
        yield* writeLine(subset ? archive : `.moon/cache/outputs/${archive}`)
      }
      return 0
    }

    if (cmd === "task-times") {
      const report = yield* taskTimes(join(root, ".moon/cache/runReport.json"), { env })
      yield* writeLine(report)
      return 0
    }

    if (cmd === "selection") {
      let group = ""
      let expandChecks = false
      for (const arg of rest) {
        if (arg === "--expand-checks") expandChecks = true
        else if (!group) group = arg
      }
      const preplanned = yield* plannedSelection(group, { env, root })
      if (preplanned !== null) {
        yield* writeLine(preplanned.join("\n"))
        return 0
      }
      const plan = yield* loadPlan({ env, root })
      const selectedCrates = yield* plan.crates()
      const targets = yield* plan.targets(group, { expandChecks })
      yield* writeLine(selectedCrates === null ? "" : selectedCrates.join(" ") || "none")
      yield* writeLine(targets.join("\n"))
      return 0
    }

    const plan = yield* loadPlan({ env, root })
    if (cmd === "groups") {
      let summaryPath: string | undefined
      let outputPath: string | undefined
      let splitChecks = false
      let shardNativeTests = false
      for (let i = 0; i < rest.length; i += 1) {
        const arg = rest[i]!
        if (arg === "--summary") {
          summaryPath = resolve(rest[i + 1] ?? "")
          i += 1
        } else if (arg === "--output") {
          outputPath = resolve(rest[i + 1] ?? "")
          i += 1
        } else if (arg === "--split-checks") {
          splitChecks = true
        } else if (arg === "--shard-native-tests") {
          shardNativeTests = true
        }
      }
      if (env.NORN_CI_FEATURES_MODE === "pr") {
        yield* plan.pruneEmptyFeatures({ env })
      }
      const selectedGroups = yield* plan.groups({ splitChecks, shardNativeTests })
      yield* writeLine(JSON.stringify(selectedGroups))
      if (outputPath && !plan.full) {
        const docs = canUseDocsChecks(yield* plan.targets("core")) && (yield* docsOnly(root, env))
        const line = `selection=${yield* workerPlan(plan, selectedGroups, env)}\ndocs_only=${docs}\n`
        yield* Effect.try({
          try: () => appendFileSync(outputPath!, line, "utf8"),
          catch: cause => new ScriptError({ message: String(cause), exitCode: 1 }),
        })
      }
      if (summaryPath) {
        const md = `${yield* formatPlanReport(plan, { splitChecks, shardNativeTests })}\n`
        yield* Effect.try({
          try: () => appendFileSync(summaryPath!, md, "utf8"),
          catch: cause => new ScriptError({ message: String(cause), exitCode: 1 }),
        })
      }
      return 0
    }

    if (cmd === "targets") {
      const group = rest[0] ?? ""
      const targets = yield* plan.targets(group)
      yield* writeLine(targets.join("\n"))
      return 0
    }

    if (cmd === "crates") {
      const selectedCrates = yield* plan.crates()
      yield* writeLine(selectedCrates === null ? "" : selectedCrates.join(" ") || "none")
      return 0
    }

    if (cmd === "report") {
      yield* writeLine(yield* formatPlanReport(plan))
      return 0
    }

    return yield* Effect.fail(new ScriptError({ message: `unknown command: ${cmd}`, exitCode: 2 }))
  })
}

if (import.meta.main) {
  await Effect.runPromise(runMain(runAffected(currentProcess().argv.slice(2))))
}
