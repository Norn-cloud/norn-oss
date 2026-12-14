import { describe, expect, test } from "bun:test"
import { dirname, join } from "node:path"
import { type as osType } from "node:os"
import {
  ARCHIVE_SUBSETS,
  CHECKS_LINT,
  CRATE_SCOPED,
  CRATE_TAG,
  EXPLICIT_GROUPS,
  GROUPS,
  type MoonProject,
  type MoonTask,
  type MoonTasksMap,
  Plan,
  REPO,
  STALE_PROOF_ANCHOR,
  STALE_PROOF_ARTIFACTS,
  STALE_PROOF_README,
  STALE_PROOF_SUITE,
  STALE_PROOF_TEST,
  affectedQueryEnv,
  cargoArgs,
  compilerSessions,
  docsOnly,
  isDocsOnly,
  loadPlan,
  plannedSelection,
  privateSuiteOwner,
  runAffected,
  staleProofArtifacts,
  taskArchives,
  taskTimes,
  workerPlan,
  workspacePackages,
} from "./affected.ts"
import { runClientParallelBranches } from "./clients.ts"
import { runGuardBranches } from "./guard-suite.ts"
import {
  END as MOON_CRATES_END,
  lockDrift,
  runMoonCrates,
} from "./moon-crates.ts"
import { acquireInterop, type InteropPin } from "../importers/erpnext-runtime.ts"
import {
  Effect,
  Result,
  ScriptError,
  chmodSync,
  copyFileSync,
  currentEnv,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  readdirSync,
  rmSync,
  runCapture,
  sha256Bytes,
  symlinkSync,
  which,
  writeFileSync,
} from "./lib/runtime.ts"

function makeTask(deps: readonly string[] = [], files: boolean = true): MoonTask {
  return {
    deps: deps.map(target => ({ target })),
    inputGlobs: files ? { "**/*": {} } : {},
  }
}

const BASE_TASKS: MoonTasksMap = {
  scripts: {
    "core-checks": makeTask(["rust:format", "sdk:test"]),
    "native-1": makeTask(["rust:tests-1"]),
    "native-2": makeTask(["rust:tests-2", "rust:features"]),
    checks: makeTask(["rust:clippy", "wasm:target"]),
    docs: makeTask(["rust:doc", "rust:doctest"]),
  },
  rust: {
    format: makeTask(),
    shared: makeTask(),
    features: makeTask(),
    ...Object.fromEntries([...CRATE_SCOPED].map(name => [name.split(":")[1]!, makeTask()])),
  },
  sdk: { test: makeTask() },
  wasm: { target: makeTask() },
}

const BASE_CRATES: Readonly<Record<string, readonly string[]>> = {
  base: [],
  mid: ["base"],
  leaf: ["mid"],
  tester: [],
}

function withTempDirSync<T>(prefix: string, use: (dir: string) => T): T {
  const dir = mkdtempSync(join(currentEnv().TMPDIR || "/tmp", prefix))
  return Effect.runSync(
    Effect.ensuring(
      Effect.sync(() => use(dir)),
      Effect.sync(() => rmSync(dir, { recursive: true, force: true })),
    ),
  )
}

function writeFile(root: string, rel: string, content: string | Uint8Array): string {
  const target = join(root, rel)
  mkdirSync(dirname(target), { recursive: true })
  writeFileSync(target, content)
  return target
}

function makeStub(dir: string, rel: string, body: string): string {
  const target = writeFile(dir, rel, `#!/bin/sh\n${body}\n`)
  chmodSync(target, 0o755)
  return target
}

function setupSyntheticWorkspace(root: string): MoonProject[] {
  const projects: MoonProject[] = []
  for (const name of Object.keys(BASE_CRATES)) {
    writeFile(root, `crates/${name}/Cargo.toml`, `[package]\nname = "pkg-${name}"\n`)
    const metadata = name === "tester" ? { devDependsOn: ["mid"] } : {}
    projects.push({
      id: name,
      source: `crates/${name}`,
      config: { tags: [CRATE_TAG], project: { metadata } },
    })
  }
  return projects
}

function buildPlan(
  root: string,
  projects: readonly MoonProject[],
  tasks: readonly string[],
  changedProjects: readonly string[],
  opts?: { readonly shard1Crates?: ReadonlySet<string>; readonly tasksMap?: MoonTasksMap },
): Plan {
  const reached = new Set(changedProjects)
  let changed = true
  while (changed) {
    changed = false
    for (const [name, deps] of Object.entries(BASE_CRATES)) {
      if (!reached.has(name) && deps.some(d => reached.has(d))) {
        reached.add(name)
        changed = true
      }
    }
  }
  return new Plan(opts?.tasksMap ?? BASE_TASKS, projects, new Set(tasks), reached, {
    root,
    ...(opts?.shard1Crates ? { shard1Crates: opts.shard1Crates } : {}),
  })
}

function parseYamlFile(relPath: string): Record<string, unknown> {
  return Bun.YAML.parse(readFileSync(join(REPO, relPath), "utf8")) as Record<string, unknown>
}

function gitRun(cwd: string, args: readonly string[], env?: Record<string, string>): string {
  const res = Effect.runSync(
    runCapture(["git", "-c", "user.name=CI", "-c", "user.email=ci@example.invalid", ...args], {
      cwd,
      ...(env ? { env } : {}),
    }),
  )
  expect(res.exitCode).toBe(0)
  return res.stdout.trim()
}

function copyScriptTree(destRoot: string, scripts: readonly string[]): void {
  const alwaysNeeded = [
    "scripts/ci/lib/runtime.ts",
    "tools/norn-ts/src/script-runtime.ts",
    "tools/norn-ts/src/environment.ts",
    "tools/norn-ts/src/file-system.ts",
    "tools/norn-ts/src/runtime-process.ts",
  ]
  for (const rel of [...alwaysNeeded, ...scripts]) {
    const dest = join(destRoot, rel)
    mkdirSync(dirname(dest), { recursive: true })
    copyFileSync(join(REPO, rel), dest)
  }
  const srcNm = join(REPO, "tools/norn-ts/node_modules")
  const dstNm = join(destRoot, "tools/norn-ts/node_modules")
  if (!existsSync(dstNm)) {
    mkdirSync(dirname(dstNm), { recursive: true })
    symlinkSync(srcNm, dstNm)
  }
}

describe("AffectedTests", () => {
  test("full runs every group whole", () => {
    withTempDirSync("aff-full-", root => {
      const projects = setupSyntheticWorkspace(root)
      const plan = new Plan(BASE_TASKS, projects, null, null, { root })
      expect(Effect.runSync(plan.groups())).toEqual(["native-1", "native-2", "checks"])
      expect(Effect.runSync(plan.targets("core"))).toEqual(["scripts:core"])
      expect(Effect.runSync(plan.targets("native-1"))).toEqual(["scripts:native-1"])
      expect(Effect.runSync(plan.targets("native-2"))).toEqual(["scripts:native-2"])
      expect(Effect.runSync(plan.targets("checks"))).toEqual(["scripts:checks"])
      expect(Effect.runSync(plan.targets("docs"))).toEqual(["scripts:docs"])
      expect(Effect.runSync(plan.crates())).toBeNull()
    })
  })

  test("an unrelated change runs only the guards", () => {
    withTempDirSync("aff-unrel-", root => {
      const projects = setupSyntheticWorkspace(root)
      const plan = buildPlan(root, projects, [], [])
      expect(Effect.runSync(plan.targets("core"))).toEqual(["scripts:secrets", "scripts:guards"])
      expect(Effect.runSync(plan.targets("native-2"))).toEqual([])
      expect(Effect.runSync(plan.targets("checks"))).toEqual([])
      expect(Effect.runSync(plan.targets("docs"))).toEqual([])
      expect(Effect.runSync(plan.groups())).toEqual([])
      expect(Effect.runSync(plan.crates())).toEqual([])
    })
  })

  test("a crate change reaches its dependents and dev-dependents", () => {
    withTempDirSync("aff-deps-", root => {
      const projects = setupSyntheticWorkspace(root)
      const shard1 = new Set(["pkg-mid"])
      const plan = buildPlan(root, projects, ["rust:tests-1", "rust:clippy", "rust:doctest", "rust:format"], ["mid"], {
        shard1Crates: shard1,
      })
      expect(Effect.runSync(plan.crates())).toEqual(["pkg-leaf", "pkg-mid", "pkg-tester"])
      expect(Effect.runSync(plan.targets("native-1"))).toEqual(["rust:tests-1"])
      expect(Effect.runSync(plan.targets("checks"))).toEqual(["rust:clippy"])
      expect(Effect.runSync(plan.targets("docs"))).toEqual(["rust:doctest"])
      expect(Effect.runSync(plan.targets("core"))).toEqual(["scripts:secrets", "scripts:guards", "rust:format"])
      expect(Effect.runSync(buildPlan(root, projects, ["rust:tests-1"], ["base"]).crates())).toEqual([
        "pkg-base",
        "pkg-leaf",
        "pkg-mid",
        "pkg-tester",
      ])
      expect(Effect.runSync(buildPlan(root, projects, ["rust:tests-1"], ["leaf"]).crates())).toEqual(["pkg-leaf"])
    })
  })

  test("private suite keeps shared and mixed changes broad", () => {
    withTempDirSync("aff-priv-", root => {
      const projects = setupSyntheticWorkspace(root)
      writeFile(root, "crates/mid/Cargo.toml", '[package]\nname="pkg-mid"\n[[test]]\npath="tests/suites.rs"\n')
      writeFile(root, "crates/mid/tests/suites.rs", "mod events;\n")
      writeFile(root, "crates/mid/tests/events.rs", "// before")
      gitRun(root, ["init", "-q"])
      for (const shared of [false, true]) {
        writeFile(root, "crates/leaf/lib.rs", shared ? '#[path = "../mid/tests/events.rs"] mod events;' : "")
        gitRun(root, ["add", "."])
        gitRun(root, ["commit", "-qm", "base"])
        writeFile(root, "crates/mid/tests/events.rs", `// ${shared}`)
        gitRun(root, ["commit", "-qam", "test"])
        const owner = Effect.runSync(privateSuiteOwner("HEAD^", projects, root))
        expect(owner).toBe(shared ? null : "mid")
        expect(Effect.runSync(privateSuiteOwner("HEAD^", [], root))).toBeNull()
      }
      expect(Effect.runSync(privateSuiteOwner("HEAD^^", projects, root))).toBeNull()
      const plan = new Plan(BASE_TASKS, projects, new Set(["leaf:fixture-inputs", "rust:tests-2"]), new Set(), {
        root,
        testOwner: "mid",
      })
      expect(Effect.runSync(plan.crates())).toEqual(["pkg-leaf", "pkg-mid"])
    })
  })

  test("external fixtures add their test owner to mixed edits", () => {
    withTempDirSync("aff-ext-", root => {
      const projects = setupSyntheticWorkspace(root)
      for (const [changed, expected] of [
        [[], ["pkg-mid"]],
        [["leaf"], ["pkg-leaf", "pkg-mid"]],
      ] as const) {
        const plan = buildPlan(root, projects, ["mid:fixture-inputs", "rust:tests-2", "rust:clippy"], changed)
        expect(Effect.runSync(plan.crates())).toEqual([...expected])
        expect(Effect.runSync(plan.targets("native-2"))).toEqual(["rust:tests-2"])
        expect(Effect.runSync(plan.targets("checks"))).toEqual(["rust:clippy"])
      }
    })
  })

  test("a shared rust input selects every crate", () => {
    withTempDirSync("aff-shared-", root => {
      const projects = setupSyntheticWorkspace(root)
      const plan = buildPlan(root, projects, ["rust:shared", "rust:tests-1"], [])
      expect(Effect.runSync(plan.crates())).toBeNull()
      expect(Effect.runSync(plan.targets("native-1"))).toEqual(["rust:tests-1"])
    })
  })

  test("workers reuse only the matching PR selection", () => {
    withTempDirSync("aff-worker-", root => {
      const projects = setupSyntheticWorkspace(root)
      const plan = buildPlan(root, projects, ["rust:tests-2", "rust:clippy"], ["mid"])
      const head = gitRun(REPO, ["rev-parse", "HEAD"])
      const env: Record<string, string> = {
        ...currentEnv(),
        NORN_CI_SCOPE: "affected",
        GITHUB_SHA: head,
        NORN_CI_BASE: "base",
      }
      const groups = Effect.runSync(plan.groups())
      const selection = Effect.runSync(workerPlan(plan, groups, env))
      env.NORN_CI_SELECTION = selection
      for (const group of ["core", ...groups]) {
        const expected = [(Effect.runSync(plan.crates()) ?? []).join(" "), ...Effect.runSync(plan.targets(group))]
        expect(Effect.runSync(plannedSelection(group, { env, root: REPO }))).toEqual(expected)
      }
      const tampered = { ...env, NORN_CI_SELECTION: selection.replace("scripts:guards", "--skip") }
      expect(Effect.runSync(Effect.result(plannedSelection("core", { env: tampered, root: REPO })))._tag).toBe("Failure")
      const wrongBase = { ...env, NORN_CI_BASE: "other" }
      expect(Effect.runSync(Effect.result(plannedSelection("checks", { env: wrongBase, root: REPO })))._tag).toBe("Failure")
      const fullEnv = { ...env, NORN_CI_SCOPE: "full" }
      expect(Effect.runSync(plannedSelection("checks", { env: fullEnv, root: REPO }))).toBeNull()
    })
  })

  test("shared change needs only task queries", () => {
    const calls: string[] = []
    const changed = {
      rust: {
        shared: { target: "rust:shared" },
        "tests-1": { target: "rust:tests-1" },
        "tests-2": { target: "rust:tests-2" },
      },
    }
    const responses = [{ tasks: BASE_TASKS }, { tasks: changed }]
    const plan = Effect.runSync(
      loadPlan({
        env: { ...currentEnv(), NORN_CI_SCOPE: "affected", NORN_CI_BASE: "HEAD" },
        root: REPO,
        moonQuery: args => {
          calls.push(args[0]!)
          return Effect.succeed(responses[calls.length - 1]!)
        },
      }),
    )
    expect(calls).toEqual(["tasks", "tasks"])
    expect(Effect.runSync(plan.crates())).toBeNull()
    expect(Effect.runSync(plan.groups())).toEqual(["native-1", "native-2"])
  })

  test("a docs-only change in a CI environment selects no rust crate", () => {
    withTempDirSync("aff-docs-env-", root => {
      const projects = setupSyntheticWorkspace(root)
      const tasks: Record<string, Record<string, MoonTask>> = {}
      for (const [proj, entries] of Object.entries(BASE_TASKS)) {
        tasks[proj] = {}
        for (const [name, entry] of Object.entries(entries)) {
          tasks[proj]![name] = { ...entry, inputEnv: ["CI", "NORN_CI_TOOLCHAIN", "RUSTFLAGS", "NORN_CI_BASE"] }
        }
      }
      const ci = {
        CI: "true",
        NORN_CI_TOOLCHAIN: "abc",
        RUSTFLAGS: "-C x",
        NORN_CI_BASE: "base",
        GITHUB_ACTIONS: "true",
        PATH: "/usr/bin",
      }
      expect(affectedQueryEnv(ci, tasks)).toEqual({ GITHUB_ACTIONS: "true", PATH: "/usr/bin" })
      const plan = new Plan(tasks, projects, new Set(), new Set(), { root })
      expect(Effect.runSync(plan.crates())).toEqual([])
      expect(Effect.runSync(plan.groups())).toEqual([])
      expect(Effect.runSync(plan.targets("native-1"))).toEqual([])
    })
  })

  test("a shared task moon would hide in CI is refused", () => {
    withTempDirSync("aff-hide-", root => {
      const projects = setupSyntheticWorkspace(root)
      const tasks: MoonTasksMap = {
        ...BASE_TASKS,
        rust: { ...BASE_TASKS.rust!, shared: { ...makeTask(), options: { runInCI: false } } },
      }
      const res = Effect.runSync(Effect.result(new Plan(tasks, projects, new Set(), new Set(), { root }).crates()))
      expect(res._tag).toBe("Failure")
    })
  })

  test("crate-scoped tasks skip when no crate is selected", () => {
    withTempDirSync("aff-empty-crate-", root => {
      const projects = setupSyntheticWorkspace(root)
      const plan = buildPlan(root, projects, ["rust:tests-1", "rust:clippy", "rust:doctest", "rust:features"], [])
      expect(Effect.runSync(plan.targets("native-1"))).toEqual([])
      expect(Effect.runSync(plan.targets("native-2"))).toEqual(["rust:features"])
      expect(Effect.runSync(plan.targets("checks"))).toEqual([])
      expect(Effect.runSync(plan.targets("docs"))).toEqual([])
    })
  })

  test("checks keep moon order when only some tasks are affected", () => {
    withTempDirSync("aff-order-", root => {
      const projects = setupSyntheticWorkspace(root)
      const plan = buildPlan(root, projects, ["wasm:target", "rust:clippy"], ["base"])
      expect(Effect.runSync(plan.groups())).toEqual(["checks"])
      expect(Effect.runSync(plan.targets("checks"))).toEqual(["rust:clippy", "wasm:target"])
    })
  })

  test("native split only for three builds after pruning", () => {
    withTempDirSync("aff-n2split-", root => {
      const projects = setupSyntheticWorkspace(root)
      const scriptsYml = parseYamlFile("scripts/moon.yml")
      const members = ((scriptsYml.tasks as Record<string, Record<string, unknown>>)["native-2"]!.deps as string[])
      const tasks: MoonTasksMap = {
        ...BASE_TASKS,
        "rivet-rust": { check: makeTask() },
        scripts: { ...BASE_TASKS.scripts!, "native-2": makeTask(members) },
      }
      for (let mask = 0; mask < 1 << members.length; mask += 1) {
        const subset = members.filter((_n, i) => (mask & (1 << i)) !== 0)
        const plan = new Plan(tasks, projects, new Set(subset), new Set(["base"]), { root })
        const groups = Effect.runSync(plan.groups({ splitChecks: true }))
        const expected =
          subset.length === members.length ? ["native-tests", "native-aux"] : subset.length > 0 ? ["native-2"] : []
        expect(groups).toEqual(expected)
        const selected = JSON.parse(
          Effect.runSync(workerPlan(plan, groups, { GITHUB_SHA: "head", NORN_CI_BASE: "base" })),
        ).targets as Record<string, string[]>
        expect(groups.flatMap(g => selected[g]!)).toEqual(subset)
        if (subset.length === members.length) {
          expect(selected["native-tests"]).toEqual(["rust:tests-2"])
          Effect.runSync(plan.pruneEmptyFeatures({ planRunner: () => Effect.succeed("skip") }))
          expect(Effect.runSync(plan.groups({ splitChecks: true }))).toEqual(["native-2"])
        }
      }
    })
  })

  test("checks shards partition every affected subset", () => {
    withTempDirSync("aff-chk-", root => {
      const projects = setupSyntheticWorkspace(root)
      const scriptsYml = parseYamlFile("scripts/moon.yml")
      const checksDeps = ((scriptsYml.tasks as Record<string, Record<string, unknown>>).checks!.deps as string[])
      const members = checksDeps.map(name => name.replace("~:", "scripts:"))
      const tasks: Record<string, Record<string, MoonTask>> = {}
      for (const [p, e] of Object.entries(BASE_TASKS)) tasks[p] = { ...e }
      tasks.scripts!.checks = makeTask(members)
      for (const target of members) {
        const [p, name] = target.split(":") as [string, string]
        tasks[p] = tasks[p] ?? {}
        tasks[p]![name] = makeTask()
      }
      for (let mask = 0; mask < 1 << members.length; mask += 1) {
        const subset = members.filter((_n, i) => (mask & (1 << i)) !== 0)
        const plan = new Plan(tasks, projects, new Set(subset), new Set(["base"]), { root })
        const groups = Effect.runSync(plan.groups({ splitChecks: true }))
        const selected = groups.map(g => Effect.runSync(plan.targets(g)))
        expect(selected.every(s => s.length > 0)).toBe(true)
        expect(selected.flat().sort()).toEqual([...subset].sort())
        for (const shard of selected) {
          expect(shard).toEqual(subset.filter(name => shard.includes(name)))
        }
        if (subset.length > 0 && subset.every(t => CHECKS_LINT.has(t))) {
          expect(groups).toEqual(["checks-lint"])
        }
        const parity = subset.filter(t => t === "wasm:demo" || t === "wasm:compare-checker" || t === "wasm:compare-cell")
        if (subset.includes("wasm:target") && parity.length > 0) {
          const lintTargets = Effect.runSync(plan.targets("checks-lint"))
          expect(lintTargets).toContain("wasm:target")
          const lintSet = new Set(lintTargets)
          expect(parity.every(p => !lintSet.has(p))).toBe(true)
        }
        const cell = subset.filter(t => t === "wasm:demo" || t === "wasm:compare-cell")
        const split = subset.includes("authoring:dev-host")
          ? false
          : (cell.length > 0 && subset.includes("wasm:compare-checker")) ||
            (subset.includes("wasm:demo") && subset.some(t => t === "scripts:clients" || t === "authoring:suite"))
        expect(groups.includes("checks-cell")).toBe(split)
        if (split) {
          expect([...Effect.runSync(plan.targets("checks-cell"))].sort()).toEqual([...cell].sort())
          expect(groups).toContain("checks-runtime")
        }
        if (subset.length === members.length) {
          expect(groups).toEqual(["checks-runtime", "checks-lint"])
        }
      }
      const full = new Plan(tasks, projects, null, null, { root })
      expect(Effect.runSync(full.groups({ splitChecks: true }))).toEqual(Effect.runSync(full.groups()))
    })
  })

  test("task without file inputs always runs and unknown group is refused", () => {
    withTempDirSync("aff-nofile-", root => {
      const projects = setupSyntheticWorkspace(root)
      const tasks: MoonTasksMap = { ...BASE_TASKS, sdk: { test: makeTask([], false) } }
      const plan = new Plan(tasks, projects, new Set(), new Set(), { root })
      expect(Effect.runSync(plan.targets("core"))).toContain("sdk:test")
      expect(Effect.runSync(Effect.result(plan.targets("everything")))._tag).toBe("Failure")
    })
  })

  test("cargoArgs excludes unselected packages and shards partition workspace packages", () => {
    withTempDirSync("aff-cargo-", root => {
      setupSyntheticWorkspace(root)
      writeFile(root, "Cargo.toml", '[workspace]\nmembers = ["crates/base", "crates/mid", "crates/leaf", "crates/tester"]\n')
      expect(Effect.runSync(cargoArgs("", root))).toEqual(["--workspace"])
      expect(Effect.runSync(cargoArgs("pkg-mid pkg-leaf", root))).toEqual([
        "--workspace", "--exclude", "pkg-base", "--exclude", "pkg-tester",
      ])
      expect(Effect.runSync(Effect.result(cargoArgs("none", root)))._tag).toBe("Failure")

      for (const name of ["norn-cell", "norn-checker", "norn-ir", "norn-api"]) {
        writeFile(root, `crates/${name}/Cargo.toml`, `[package]\nname = "${name}"\n`)
      }
      writeFile(
        root,
        "Cargo.toml",
        '[workspace]\nmembers = ["crates/norn-api", "crates/norn-cell", "crates/norn-checker", "crates/norn-ir"]\n',
      )
      expect(Effect.runSync(cargoArgs("", root, "shard-1"))).toEqual(["--workspace", "--exclude", "norn-api"])
      expect(Effect.runSync(cargoArgs("", root, "shard-2"))).toEqual([
        "--workspace", "--exclude", "norn-cell", "--exclude", "norn-checker", "--exclude", "norn-ir",
      ])
      expect(Effect.runSync(cargoArgs("norn-api", root, "shard-1"))).toEqual([])
      expect(Effect.runSync(cargoArgs("norn-api", root, "shard-2"))).toEqual([
        "--workspace", "--exclude", "norn-cell", "--exclude", "norn-checker", "--exclude", "norn-ir",
      ])
      expect(Effect.runSync(cargoArgs("norn-cell", root, "shard-1"))).toEqual([
        "--workspace", "--exclude", "norn-api", "--exclude", "norn-checker", "--exclude", "norn-ir",
      ])
      expect(Effect.runSync(cargoArgs("norn-cell", root, "shard-2"))).toEqual([])

      const packages = Effect.runSync(workspacePackages(root))
      const projects = setupSyntheticWorkspace(root)
      for (let mask = 0; mask < 1 << packages.length; mask += 1) {
        const selected = packages.filter((_p, i) => (mask & (1 << i)) !== 0)
        const plan = buildPlan(root, projects, ["rust:tests-1", "rust:tests-2", "rust:features"], [])
        for (const index of [1, 2] as const) {
          const args = selected.length > 0 ? Effect.runSync(cargoArgs(selected.join(" "), root, `shard-${index}`)) : []
          const targets = Effect.runSync(plan.targets(`native-${index}`, { cratesOverride: selected }))
          expect(targets.includes(`rust:tests-${index}`)).toBe(args.length > 0)
          if (index === 2) expect(targets).toContain("rust:features")
        }
      }
    })
  })

  test("isDocsOnly and docsOnly respect markdown docs, excluded prefixes, scope, and git diff", () => {
    expect(isDocsOnly(["README.md"])).toBe(true)
    expect(isDocsOnly(["README.md", "docs/guide.md", "docs/nested/overview.md"])).toBe(true)
    expect(isDocsOnly(["crates/norn-ir/README.md"])).toBe(true)
    expect(isDocsOnly([])).toBe(false)
    for (const nonDoc of [
      "crates/norn-ir/src/lib.rs",
      "packages/norn-sdk/src/index.ts",
      ".github/workflows/ci.yml",
      "moon.yml",
      "package.json",
      "scripts/ci/guard-suite.ts",
      "Cargo.toml",
      "crates/norn-skeleton-guard/README.md",
      "scripts/README.md",
      ".github/PULL_REQUEST_TEMPLATE.md",
      ".moon/README.md",
    ]) {
      expect(isDocsOnly(["README.md", nonDoc])).toBe(false)
    }

    withTempDirSync("aff-docs-git-", root => {
      gitRun(root, ["init", "-q"])
      writeFile(root, "README.md", "# Base\n")
      gitRun(root, ["add", "README.md"])
      gitRun(root, ["commit", "-q", "-m", "base"])
      const base = gitRun(root, ["rev-parse", "HEAD"])

      writeFile(root, "docs/intro.md", "# Intro\n")
      gitRun(root, ["add", "docs/intro.md"])
      gitRun(root, ["commit", "-q", "-m", "docs"])
      expect(Effect.runSync(docsOnly(root, { NORN_CI_SCOPE: "full", NORN_CI_BASE: base }))).toBe(false)
      expect(Effect.runSync(docsOnly(root, { NORN_CI_SCOPE: "affected", NORN_CI_BASE: base }))).toBe(true)

      writeFile(root, "lib.rs", "pub fn x() {}\n")
      gitRun(root, ["add", "lib.rs"])
      gitRun(root, ["commit", "-q", "-m", "code"])
      expect(Effect.runSync(docsOnly(root, { NORN_CI_SCOPE: "affected", NORN_CI_BASE: base }))).toBe(false)
    })
  })

  test("taskTimes surfaces only allowlisted stale proof artifacts", () => {
    const readme = readFileSync(join(REPO, STALE_PROOF_README), "utf8")
    expect(readme).toContain("### Fresh bounded capture")
    const driver = readFileSync(join(REPO, "crates/norn-checker/src/obligations/quint/driver.rs"), "utf8")
    expect(driver).toContain("fn recorded_guarantees_match_bound_results()")
    expect(driver).toContain("stale artifacts {changed:?}, rerun the bounded backend and bind fresh evidence")
    const doc = JSON.parse(readFileSync(join(REPO, "fixtures/demo/guarantees/constitution.original.guarantees.json"), "utf8")) as {
      goals: { evidence?: { challengeJson: string } }[]
    }
    const firstWithEvidence = doc.goals.find(g => g.evidence)
    const closure = (JSON.parse(firstWithEvidence!.evidence!.challengeJson) as { closure: Record<string, unknown> }).closure
    expect(new Set(Object.keys(closure))).toEqual(STALE_PROOF_ARTIFACTS)

    withTempDirSync("aff-stale-", root => {
      const suite = STALE_PROOF_SUITE
      const testName = STALE_PROOF_TEST
      const staleMsg = 'original goal 0: stale artifacts {"constitution.Melt.entity", "core.units"}, rerun the bounded backend and bind fresh evidence'
      const esc = (s: string) => s.replaceAll('"', "&quot;")
      const wrap = (body: string, s: string = suite, t: string = testName) =>
        new TextEncoder().encode(`<testsuites><testsuite name="${s}"><testcase name="${t}">${body}</testcase></testsuite></testsuites>`)

      const staleXml = wrap(`<failure message="${esc(staleMsg)}"/>`)
      const stderrXml = wrap(
        '<failure type="test failure"/><system-err>mutant goal 2: stale artifacts {"constitution.fine_mass.law"}, rerun the bounded backend and bind fresh evidence</system-err>',
      )
      const mixedXml = wrap(
        '<failure>original goal 1: stale artifacts {"core.units", "unknown.artifact", "../secret"}, rerun the bounded backend and bind fresh evidence</failure>',
      )

      const writeReport = (target: string, status: string, duration?: { secs: number }) =>
        writeFile(
          root,
          ".moon/cache/runReport.json",
          JSON.stringify({
            duration: { secs: 12 },
            actions: [
              {
                node: { action: "run-task", params: { target } },
                status,
                ...(duration ? { duration } : {}),
              },
            ],
          }),
        )

      const cases: readonly (readonly [string, string, string, { secs: number } | undefined, Uint8Array | null, readonly string[]])[] = [
        ["stale_message", "rust:tests-1", "failed", { secs: 12 }, staleXml, ["constitution.Melt.entity", "core.units"]],
        ["stale_stderr_abort", "rust:tests-1", "failed-and-abort", undefined, stderrXml, ["constitution.fine_mass.law"]],
        ["mixed_unknown_filtered", "rust:tests-1", "failed", { secs: 12 }, mixedXml, ["core.units"]],
        ["tests_1_passed", "rust:tests-1", "passed", { secs: 12 }, staleXml, []],
        ["tests_1_cached", "rust:tests-1", "cached", { secs: 1 }, staleXml, []],
        ["tests_2_failed", "rust:tests-2", "failed", { secs: 12 }, staleXml, []],
        ["testcase_passed", "rust:tests-1", "failed", { secs: 12 }, wrap(`<system-out>${staleMsg}</system-out>`), []],
        ["testcase_skipped", "rust:tests-1", "failed", { secs: 12 }, wrap(`<skipped message="${esc(staleMsg)}"/>`), []],
        ["wrong_suite", "rust:tests-1", "failed", { secs: 12 }, wrap(`<failure>${staleMsg}</failure>`, "norn-checker::suites"), []],
        ["wrong_test", "rust:tests-1", "failed", { secs: 12 }, wrap(`<failure>${staleMsg}</failure>`, suite, "obligations::quint::driver::tests::other"), []],
        ["unrelated_assert", "rust:tests-1", "failed", { secs: 12 }, wrap('<failure>assertion `left == right` failed\n left: String("a")\n right: "b"</failure>'), []],
        ["exact_bytes_no_guess", "rust:tests-1", "failed", { secs: 12 }, wrap("<failure>original goal 0: exact challenge bytes changed</failure>"), []],
        ["incomplete_msg", "rust:tests-1", "failed", { secs: 12 }, wrap('<failure>original goal 0: stale artifacts {"core.units"}</failure>'), []],
        ["unknown_only", "rust:tests-1", "failed", { secs: 12 }, wrap('<failure>original goal 0: stale artifacts {"unknown.artifact"}, rerun the bounded backend and bind fresh evidence</failure>'), []],
        ["malformed_xml", "rust:tests-1", "failed", { secs: 12 }, new TextEncoder().encode("<testsuites><testsuite"), []],
        ["wrong_root", "rust:tests-1", "failed", { secs: 12 }, new TextEncoder().encode(`<testsuite name="${suite}"><testcase name="${testName}"><failure>${staleMsg}</failure></testcase></testsuite>`), []],
        ["namespaced_xml", "rust:tests-1", "failed", { secs: 12 }, new TextEncoder().encode(`<testsuites xmlns="urn:x"><testsuite name="${suite}"><testcase name="${testName}"><failure>${staleMsg}</failure></testcase></testsuite></testsuites>`), []],
        ["doctype_rejected", "rust:tests-1", "failed", { secs: 12 }, new Uint8Array([...new TextEncoder().encode("<!DOCTYPE testsuites>"), ...staleXml]), []],
        ["nul_rejected", "rust:tests-1", "failed", { secs: 12 }, new Uint8Array([0, ...staleXml]), []],
        ["missing_junit", "rust:tests-1", "failed", { secs: 12 }, null, []],
      ]

      const junit = join(root, "target/nextest/ci-rest-1/junit.xml")
      mkdirSync(dirname(junit), { recursive: true })
      const cleanEnv: Record<string, string> = {}

      for (const [_label, target, status, duration, payload, expected] of cases) {
        const report = writeReport(target, status, duration)
        if (payload === null) {
          rmSync(junit, { force: true })
        } else {
          writeFileSync(junit, payload)
        }
        const summary = Effect.runSync(taskTimes(report, { env: cleanEnv }))
        if (expected.length > 0) {
          expect(summary).toContain("Stale constitution proof artifacts")
          expect(summary).toContain(`(${STALE_PROOF_README}#${STALE_PROOF_ANCHOR})`)
          expect(summary).toContain("Fresh bounded capture")
          for (const artifact of expected) expect(summary).toContain(`\`${artifact}\``)
          for (const forbidden of ["unknown.artifact", "../secret", "norn-proof-quint", "cargo build", "cargo test"]) {
            expect(summary).not.toContain(forbidden)
          }
        } else {
          expect(summary).not.toContain("Stale constitution proof artifacts")
          expect(summary).not.toContain("Fresh bounded capture")
        }
      }

      writeFileSync(junit, staleXml)
      const report = writeReport("rust:tests-1", "failed", { secs: 12 })
      expect(Effect.runSync(taskTimes(report, { env: cleanEnv, maxJunitBytes: 64 }))).not.toContain("Stale constitution proof artifacts")
      const link = join(root, "symlink.xml")
      symlinkSync(junit, link)
      expect(staleProofArtifacts(link)).toEqual([])

      const ghEnv: Record<string, string> = {
        CARGO_TARGET_DIR: "alt-target",
        GITHUB_SERVER_URL: "https://github.com",
        GITHUB_REPOSITORY: "norn-org/norn",
        GITHUB_SHA: "a".repeat(40),
      }
      writeFile(root, "alt-target/nextest/ci-rest-1/junit.xml", stderrXml)
      const ghSummary = Effect.runSync(taskTimes(report, { env: ghEnv }))
      expect(ghSummary).toContain("`constitution.fine_mass.law`")
      expect(ghSummary).toContain(`https://github.com/norn-org/norn/blob/${"a".repeat(40)}/${STALE_PROOF_README}#${STALE_PROOF_ANCHOR}`)
      expect(Effect.runSync(runAffected(["task-times"], { root, env: ghEnv }))).toBe(0)
    })
  })
})

describe("WorkflowTests", () => {
  const ciDoc = parseYamlFile(".github/workflows/ci.yml")
  const jobs = ciDoc.jobs as Record<string, Record<string, unknown>>

  test("test matrix uses only planned runner groups", () => {
    const testJob = jobs.test as { strategy: { matrix: { task: string } } }
    expect(testJob.strategy.matrix.task).toBe("${{ fromJSON(needs.plan.outputs.groups) }}")
    const cacheTasks = (jobs.cache as { strategy: { matrix: { task: string[] } } }).strategy.matrix.task
    for (const g of ["core", ...GROUPS]) expect(cacheTasks).toContain(g)
  })

  test("native-2 runs tests-2, features, and rivet in parallel", () => {
    const nightlyJobs = parseYamlFile(".github/workflows/nightly.yml").jobs as Record<string, Record<string, unknown>>
    const groupMatrix = ((nightlyJobs.group!.strategy as Record<string, unknown>).matrix as Record<string, unknown>).task as string[]
    expect(groupMatrix).toContain("native-2")

    const rustTasks = parseYamlFile("moon.yml").tasks as Record<string, Record<string, unknown>>
    expect(rustTasks["tests-2"]!.command).toBe("bun scripts/ci/rust-nextest.ts shard-2")
    expect(rustTasks["tests-2"]!.deps).toEqual(["~:refresh", "authoring:install"])
    expect(rustTasks.features!.deps).toEqual(["~:refresh"])
    for (const name of ["features", "clippy", "doc", "doctest"]) {
      expect((rustTasks[name]!.env as Record<string, string>).CARGO_BUILD_JOBS).toBe("${NORN_CI_AUX_JOBS:-8}")
    }
    expect(rustTasks.native!.deps).toEqual(["~:refresh"])
    expect(rustTasks.native!.script as string).toContain("-p norn-cli --bin norn -p norn-cell-do --bin norn-dev-host")

    const rivetTasks = parseYamlFile("crates/norn-cell-rivet/moon.yml").tasks as Record<string, Record<string, unknown>>
    expect((rivetTasks.check!.env as Record<string, string>).CARGO_BUILD_JOBS).toBe("${NORN_CI_AUX_JOBS:-8}")

    const scriptsTasks = parseYamlFile("scripts/moon.yml").tasks as Record<string, Record<string, unknown>>
    const native2 = scriptsTasks["native-2"]!
    expect(native2.deps).toEqual(["rust:tests-2", "rivet-rust:check", "rust:features"])
    expect((native2.options as Record<string, unknown>).runDepsInParallel).toBe(true)

    const worker = jobs.test!
    const steps = new Map((worker.steps as Record<string, unknown>[]).map(s => [String(s.id ?? ""), s]))
    expect((worker.strategy as Record<string, number>)["max-parallel"]).toBeGreaterThanOrEqual(6)
    const workerEnv = worker.env as Record<string, string>
    expect(workerEnv.NORN_CACHE_GROUP).toContain("matrix.task == 'checks-runtime' && 'checks'")
    expect(workerEnv.NORN_CACHE_GROUP).toContain("(matrix.task == 'native-tests' || matrix.task == 'native-aux') && 'native-2'")
    expect(String(steps.get("native-gate")!.if)).toContain("matrix.task == 'native-aux'")
    expect(String(steps.get("tasks")!.run)).toContain("$NORN_CI_TASK == native-tests")
    expect(String(steps.get("contract")!.if)).toContain("matrix.task == 'native-tests'")
  })

  test("full core scans before parallel guards and checks", () => {
    const tasks = parseYamlFile("scripts/moon.yml").tasks as Record<string, Record<string, unknown>>
    expect(tasks.core!.deps).toEqual(["~:secrets", "~:core-parallel"])
    expect((tasks.core!.options as Record<string, unknown>).runDepsInParallel).toBe(false)
    expect(tasks["core-parallel"]!.deps).toEqual(["~:guards", "~:core-checks"])
    expect((tasks["core-parallel"]!.options as Record<string, unknown>).runDepsInParallel).toBe(true)
    expect((tasks.secrets!.options as Record<string, unknown>).cache).toBe(false)
  })

  test("core and matrix depend on plan and PR runner requires trust checks", () => {
    expect(jobs.core!.needs).toEqual(["plan", "gate"])
    expect(jobs.test!.needs).toEqual(["plan"])
    expect(jobs.spock!.needs).toEqual(["plan", "gate"])
    expect(jobs.spock!["runs-on"]).toBe("ubuntu-24.04")
    expect(jobs.cache!.needs).toEqual(["plan", "core", "test", "verus", "spock"])
    expect(String(jobs.cache!.if)).not.toContain("always()")
    expect(String(jobs.cache!.if)).toContain("!cancelled()")
    expect(String(jobs.cache!.if)).toContain("needs.verus.result == 'success'")
    expect(String(jobs.cache!.if)).toContain("needs.spock.result == 'success'")
    expect(jobs.ci!.needs).toEqual(["plan", "core", "test", "verus", "spock"])

    const routing = String(jobs.test!["runs-on"])
    const override = "vars.NORN_PR_RUNNER"
    expect(routing.endsWith(`${override} || 'ubuntu-24.04' }}`)).toBe(true)
    const prClause = routing.split("|| vars.NORN_PR_RUNNER != '' && ")[1]!.split(override)[0]!
    expect(prClause.replaceAll("vars.NORN_FAST_RUNNER_USERS || '[]'", "users")).not.toContain(" || ")
    expect(prClause).toContain("github.event_name == 'pull_request'")
    expect(prClause).toContain("github.event.pull_request.head.repo.full_name == github.repository")
    for (const actor of ["github.event.pull_request.user.login", "github.actor", "github.triggering_actor"]) {
      expect(prClause).toContain(`contains(fromJSON(vars.NORN_FAST_RUNNER_USERS || '[]'), ${actor})`)
    }
  })

  test("staging writer and promoted main skip preserve coverage and caches", () => {
    const triggers = (ciDoc.on ?? ciDoc["true"]) as Record<string, Record<string, unknown>>
    expect(triggers.push!.branches).toEqual(["main", "staging"])
    expect((ciDoc.concurrency as Record<string, unknown>)["cancel-in-progress"]).toBe("${{ github.event_name == 'pull_request' }}")
    const planOutputs = jobs.plan!.outputs as Record<string, unknown>
    for (const outputName of ["base_sha", "is_writer", "promoted_run_id"]) {
      expect(outputName in planOutputs).toBe(true)
    }
    const planSteps = jobs.plan!.steps as Record<string, unknown>[]
    const planRun = String(planSteps.find(s => s.id === "plan")!.run)
    expect(planRun).not.toContain("--jq --arg")
    expect(planRun).toContain("jq -r --arg sha")
    for (const jobName of ["core", "test", "verus"] as const) {
      expect(jobs[jobName]!.needs).toEqual(jobName !== "test" ? ["plan", "gate"] : ["plan"])
      expect((jobs[jobName]!.env as Record<string, string>).NORN_CI_BASE).toBe("${{ needs.plan.outputs.base_sha }}")
    }
    for (const jobName of ["core", "test"] as const) {
      expect(JSON.stringify(jobs[jobName])).not.toContain("refs/heads/main")
    }
    expect(String(jobs.test!.environment)).toContain("needs.plan.outputs.is_writer == 'true'")
    expect(String(jobs.core!.if)).toContain("needs.plan.outputs.promoted_run_id == ''")
    expect(String(jobs.verus!.if)).toContain("needs.plan.outputs.promoted_run_id == ''")
    const download = (jobs.cache!.steps as Record<string, unknown>[])[0]!
    expect((download.with as Record<string, string>)["run-id"]).toBe("${{ needs.plan.outputs.promoted_run_id || github.run_id }}")
    expect(String(jobs.cache!.if)).toContain("needs.plan.outputs.promoted_run_id != ''")

    const nameGateDoc = parseYamlFile(".github/workflows/name-gate.yml")
    const ngTriggers = (nameGateDoc.on ?? nameGateDoc["true"]) as Record<string, Record<string, unknown>>
    expect(ngTriggers.push!.branches).toEqual(["staging"])
    expect("merge_group" in ngTriggers).toBe(true)
    const ngJobs = nameGateDoc.jobs as Record<string, Record<string, unknown>>
    expect(String(ngJobs["pull-request"]!.if)).toContain("github.ref == 'refs/heads/staging'")
    expect(ngJobs.discussion!.if).toBe("${{ github.event_name == 'issues' }}")
  })

  test("only main shares portable guard facts for the exact scanner", () => {
    const steps = jobs.core!.steps as Record<string, unknown>[]
    const restore = steps.find(s => s.id === "guard-facts")!
    expect(String(restore.if)).toContain("matrix.part != 'checks'")
    const restoreWith = restore.with as Record<string, unknown>
    expect(restoreWith.key).toBe("facts-${{ steps.guard-cache.outputs.cache-primary-key }}")
    expect("restore-keys" in restoreWith).toBe(false)
    expect(new Set(String(restoreWith.path).trim().split(/\r?\n/))).toEqual(
      new Set(["source", "route-source", "gate-length-v1", "ir", "other", "json"].map(name => `.git/norn-guard-cache/v4/${name}`)),
    )
    const save = steps.find(
      s => (s.with as Record<string, unknown> | undefined)?.key === "${{ steps.guard-facts.outputs.cache-primary-key }}",
    )!
    expect((save.with as Record<string, unknown>).path).toBe(restoreWith.path)
    for (const condition of ["needs.plan.outputs.is_writer == 'true'", "steps.gate.outcome == 'success'"]) {
      expect(String(save.if)).toContain(condition)
    }
  })

  test("features key derives stable cache key", () => {
    const cases: readonly (readonly [string, string, string])[] = [
      ["full", "", "canonical=true,datafusion=true"],
      ["full", "none", "canonical=false,datafusion=false"],
      ["pr", "norn-ir", "canonical=false,datafusion=false"],
      ["pr", "norn-olap-datafusion", "canonical=false,datafusion=true"],
    ]
    for (const [mode, cratesVal, expected] of cases) {
      const res = Effect.runSync(
        runCapture(["bun", "scripts/ci/features.ts", "--key"], {
          cwd: REPO,
          env: { PATH: currentEnv().PATH ?? "", NORN_CI_FEATURES_MODE: mode, NORN_CI_CRATES: cratesVal },
        }),
      )
      expect(res.exitCode).toBe(0)
      expect(res.stdout.trim()).toBe(expected)
    }
  })

  test("rust setup keeps cleanup hosted and propagates failures", () => {
    const testSteps = jobs.test!.steps as Record<string, unknown>[]
    const script = String(testSteps.find(s => String(s.name ?? "").startsWith("Install Rust while"))!.run)
    withTempDirSync("wf-rust-setup-", tmp => {
      makeStub(tmp, "sudo", 'echo "$*" >> cleaned; exit "$CLEAN_STATUS"')
      makeStub(tmp, "rustup", 'echo "$*" >> installed; exit "$INSTALL_STATUS"')
      for (const [runner, clean, install] of [
        ["self-hosted", 0, 0],
        ["github-hosted", 19, 0],
        ["github-hosted", 0, 17],
      ] as const) {
        const res = Effect.runSync(
          runCapture(["/bin/bash", "-c", `df() { :; }\n${script}`], {
            cwd: tmp,
            env: {
              PATH: `${tmp}:/usr/bin:/bin`,
              RUNNER_ENVIRONMENT: runner,
              CLEAN_STATUS: String(clean),
              INSTALL_STATUS: String(install),
              RUSTUP_TOOLCHAIN: "1.100.0",
            },
          }),
        )
        expect(res.exitCode).toBe(clean || install)
        expect(existsSync(join(tmp, "cleaned"))).toBe(runner === "github-hosted")
      }
      const installed = readFileSync(join(tmp, "installed"), "utf8")
      expect(installed.split("--target wasm32-unknown-unknown").length - 1).toBe(3)
    })
  })

  test("docs-only fast path skips heavy core steps and docs-gate requires exact match", () => {
    const coreSteps = jobs.core!.steps as Record<string, unknown>[]
    const skippedNames = new Set([
      "Install the pinned Rust toolchain",
      "Install checksum-pinned Moon",
      "Fingerprint the native toolchain",
      "Restore Moon task cache",
      "Restore the skeleton guard build",
      "Run the core task group",
    ])
    for (const step of coreSteps) {
      const name = String(step.name ?? "")
      const uses = String(step.uses ?? "").split("@")[0]!
      if (skippedNames.has(name) || uses === "taiki-e/install-action") {
        expect(step.if).toBe("${{ needs.plan.outputs.docs_only != 'true' }}")
      }
    }
    const docsSteps = coreSteps.filter(s => s.if === "${{ needs.plan.outputs.docs_only == 'true' }}")
    expect(docsSteps.length).toBeGreaterThan(0)
    const runScripts = docsSteps.map(s => String(s.run ?? "")).join("\n")
    expect(runScripts).toContain("bun scripts/ci/secret-scan.ts")
    expect(runScripts).toContain("--no-cargo")

    const restore = coreSteps.find(s => s.id === "docs-gate")!
    const cfg = restore.with as Record<string, unknown>
    expect("restore-keys" in cfg).toBe(false)
    expect(cfg["lookup-only"]).toBe("${{ needs.plan.outputs.is_writer == 'true' }}")
    expect(cfg.path).toBe("crates/norn-skeleton-guard/target/release/norn-gate")
  })

  test("native gate reuses only an exact working binary and preserves failure", () => {
    const testSteps = jobs.test!.steps as Record<string, unknown>[]
    const restore = testSteps.find(s => s.id === "native-gate")!
    const restoreWith = restore.with as Record<string, string>
    withTempDirSync("wf-gate-", tmp => {
      makeStub(tmp, restoreWith.path!, 'if [ "$1" = --help ]; then exit "$PROBE"; fi\necho "$*"; exit 19')
      makeStub(tmp, "cargo", 'echo "$*"')
      for (const [hit, probe, status] of [
        ["true", "0", 19],
        ["true", "1", 0],
        ["false", "0", 0],
        ["", "0", 0],
      ] as const) {
        const res = Effect.runSync(
          runCapture(["bun", join(REPO, "scripts/ci/task-env.ts"), "gate", "rivetkit-channel", "--require-lock"], {
            cwd: tmp,
            env: {
              PATH: `${tmp}:${currentEnv().PATH ?? "/usr/bin:/bin"}`,
              NORN_NATIVE_GATE_HIT: hit,
              PROBE: probe,
            },
          }),
        )
        expect(res.exitCode).toBe(status)
        expect(res.stdout.startsWith("run --locked --release")).toBe(status === 0)
        expect(res.stdout.trim().endsWith("rivetkit-channel --require-lock")).toBe(true)
      }
    })
  })

  test("client checks join and propagate independent failures", () =>
    Effect.runPromise(
      Effect.gen(function* () {
        const tmp = mkdtempSync(join(currentEnv().TMPDIR || "/tmp", "wf-clients-"))
        yield* Effect.ensuring(
          Effect.gen(function* () {
            makeStub(tmp, "uv", 'if [ "$1" = pip ] && [ "$FAIL" = install ]; then exit 17; fi')
            makeStub(tmp, "bun", 'touch demo; if [ "$FAIL" = demo ]; then exit 18; fi')
            makeStub(tmp, "openapi-venv/bin/python", 'touch validated; if [ "$FAIL" = spec ]; then exit 19; fi')
            for (const [failure, code] of [
              ["install", 17],
              ["demo", 18],
              ["spec", 19],
              ["", 0],
            ] as const) {
              const res = yield* runClientParallelBranches(tmp, join(tmp, "spec.json"), tmp, {
                PATH: `${tmp}:/usr/bin:/bin`,
                FAIL: failure,
              })
              expect(res).toBe(code)
              expect(existsSync(join(tmp, "demo"))).toBe(true)
              rmSync(join(tmp, "demo"), { force: true })
              expect(existsSync(join(tmp, "validated"))).toBe(failure !== "install")
              rmSync(join(tmp, "validated"), { force: true })
            }
          }),
          Effect.sync(() => rmSync(tmp, { recursive: true, force: true })),
        )
      }),
    ))

  test("guard branches join and propagate independent failures", () => {
    for (const [file, taskName] of [
      ["moon.yml", "refresh"],
      ["scripts/moon.yml", "guard-suite"],
    ] as const) {
      const cfg = (parseYamlFile(file).tasks as Record<string, Record<string, unknown>>)[taskName]!
      expect((cfg.options as Record<string, unknown>).priority).toBe("high")
    }
    const stages = ["prepare", "fetch", "reports", "deny", "api", "check", "tests"] as const
    for (const failure of ["", ...stages]) {
      const trace: string[] = []
      const step = (name: string) => () =>
        Effect.sync(() => {
          trace.push(name)
          return failure === name ? 19 : 0
        })
      const code = Effect.runSync(
        runGuardBranches({
          prepareGuard: step("prepare"),
          lockedFetch: step("fetch"),
          sourceReports: step("reports"),
          dependencyPolicy: step("deny"),
          guardCheck: step("check"),
          publicApiBoundary: step("api"),
          guardTests: step("tests"),
        }),
      )
      expect(code).toBe(failure ? 19 : 0)
      if (failure === "prepare" || failure === "fetch") {
        expect(trace.sort()).toEqual(["fetch", "prepare"])
      } else {
        expect(trace).toContain("api")
        expect(trace).toContain("tests")
        expect(trace.includes("check")).toBe(failure !== "reports" && failure !== "deny")
      }
    }
  })

  test("guard and clippy feedback arrives during the run", () => {
    for (const [path, taskName] of [
      ["moon.yml", "clippy"],
      ["crates/norn-skeleton-guard/moon.yml", "clippy"],
      ["scripts/moon.yml", "guard-suite"],
    ] as const) {
      const cfg = (parseYamlFile(path).tasks as Record<string, Record<string, unknown>>)[taskName]!
      expect((cfg.options as Record<string, unknown>).outputStyle).toBe("stream")
      if (path === "moon.yml") {
        expect(String(cfg.script)).toContain("bun scripts/ci/task-env.ts clippy native ")
        expect(String(cfg.script).split(/\s+/)).toContain("--keep-going")
        expect(String(cfg.script).split(/\s+/)).toContain("--all-targets")
      }
    }
  })

  test("isolated authoring runs every dependency in the shared pass", () => {
    const tasks = parseYamlFile("tools/norn-ts/moon.yml").tasks as Record<string, Record<string, unknown>>
    expect(new Set(tasks.test!.deps as string[])).toEqual(new Set(["~:suite", "~:dev-host"]))
    expect(tasks.suite!.deps).toEqual(["~:prepare"])
    expect("typecheck" in tasks).toBe(false)
    expect(new Set(tasks["dev-host"]!.deps as string[])).toEqual(new Set(["~:install", "rust:native", "wasm:cell"]))
    for (const name of ["suite", "dev-host"]) {
      expect(tasks[name]!.command).toBe(`bun scripts/ci/authoring-tests.ts --${name}`)
    }
    expect(new Set(tasks.prepare!.deps as string[])).toEqual(
      new Set(["~:install", "~:fixtures", "~:smoke", "rust:native", "wasm:checker"]),
    )
    expect(tasks.smoke!.deps).toEqual(["rust:native"])
    expect(String(tasks.smoke!.script)).toContain("authoring-tests.ts --smoke")
  })

  test("authoring modes preserve coverage and propagate failures", () => {
    withTempDirSync("wf-auth-modes-", root => {
      copyScriptTree(root, ["scripts/ci/authoring-tests.ts", "scripts/ci/task-env.ts"])
      writeFile(root, "tools/norn-ts/test/example.test.ts", "")
      const fakeBin = join(root, "bin")
      mkdirSync(fakeBin, { recursive: true })
      const realBun = which("bun")!
      makeStub(
        fakeBin,
        "bun",
        [
          'if [ "$1" = "scripts/ci/authoring-tests.ts" ]; then exec "' + realBun + '" "$@"; fi',
          '[ -x "$NORN_BIN" ] && [ -x "$NORN_DEV_HOST_BIN" ] || exit 91',
          'case "$1" in',
          "  test)",
          '    [ "$NORN_CHECKER_WASM_PKG" = "$RUNNER_TEMP/target/moon/wasm/checker" ] || exit 92',
          '    for arg in "$@"; do',
          '      case "$arg" in --reporter-outfile=*) echo \'<testsuites><testsuite file="test/example.test.ts"><testcase/></testsuite></testsuites>\' > "${arg#*=}" ;; esac',
          "    done ;;",
          "  crates/norn-cell-do/tests/v2_dev_host.ts)",
          '    [ "$2" = "$RUNNER_TEMP/target/moon/wasm/cell" ] || exit 93 ;;',
          "  *) exit 2 ;;",
          "esac",
          'echo "$1"',
          'if [ "$1" = "$FAIL" ]; then exit 19; fi',
        ].join("\n"),
      )
      mkdirSync(join(root, "target/moon/native"), { recursive: true })
      for (const tool of ["norn", "norn-dev-host"]) {
        symlinkSync(join(fakeBin, "bun"), join(root, "target/moon/native", tool))
      }
      const host = "crates/norn-cell-do/tests/v2_dev_host.ts"
      for (const [args, expected] of [
        [[], ["test", host]],
        [["--suite"], ["test"]],
        [["--dev-host"], [host]],
      ] as const) {
        for (const fail of ["", ...expected]) {
          const res = Effect.runSync(
            runCapture(["bun", "scripts/ci/authoring-tests.ts", ...args], {
              cwd: root,
              env: { PATH: `${fakeBin}:/usr/bin:/bin`, RUNNER_TEMP: root, HOME: root, FAIL: fail },
            }),
          )
          expect(res.exitCode).toBe(fail ? 19 : 0)
          const lines = res.stdout.trim() ? res.stdout.trim().split(/\r?\n/) : []
          const expectedList: readonly string[] = expected
          const want = fail ? expectedList.slice(0, expectedList.indexOf(fail) + 1) : [...expectedList]
          expect(lines).toEqual(want)
        }
      }
    })
  })

  test("clippy profiles forward cargo arguments and keep checker strict", () => {
    const wasm = parseYamlFile("crates/norn-checker-wasm/moon.yml")
    const script = String((wasm.tasks as Record<string, Record<string, unknown>>).target!.script)
    withTempDirSync("wf-clippy-", tmp => {
      makeStub(tmp, "cargo", 'printf "%s\\n" "$@"')
      for (const profile of ["native", "checker-wasm", "cell-wasm"] as const) {
        if (profile !== "native") {
          expect(script).toContain(`clippy ${profile} --locked -p norn-${profile} `)
        }
        const res = Effect.runSync(
          runCapture(["bun", "scripts/ci/task-env.ts", "clippy", profile, "--locked", "-p", "sample"], {
            cwd: REPO,
            env: { PATH: `${tmp}:${currentEnv().PATH ?? "/usr/bin:/bin"}` },
          }),
        )
        expect(res.exitCode).toBe(0)
        const args = res.stdout.trim().split(/\r?\n/)
        expect(args.slice(0, 7)).toEqual(["clippy", "--locked", "-p", "sample", "--", "-D", "warnings"])
        if (profile === "checker-wasm") {
          expect(args.slice(7)).toEqual([])
        } else {
          expect(args.slice(7)).toContain("clippy::similar_names")
        }
      }
    })
  })

  test("compiler sessions keep both demo invocations and ignore invalid reports", () => {
    withTempDirSync("wf-sessions-", root => {
      const stats = {
        version: 6,
        session_duration_ns: 1_500_000_000,
        hits: 95,
        misses: 12,
        unconsulted: 51,
        prefetched_actions: 1079,
        downloaded_bytes: 12 * 2 ** 30,
        uploaded_bytes: 2 ** 21,
        predictions_loaded: 1100,
        remote_manifest_lookups: 1,
        remote_failures: 0,
        remote_skipped: 3,
      }
      let lastPath = ""
      for (let i = 0; i < 2; i += 1) {
        const res = Effect.runSync(
          runCapture(["bun", "scripts/ci/task-env.ts", "with-checks-cache", "demo", "sh", "-c", 'echo "$MBX_STATS_REPORT"'], {
            cwd: REPO,
            env: { PATH: currentEnv().PATH ?? "", NORN_CI_MBX_REPORTS: root },
          }),
        )
        expect(res.exitCode).toBe(0)
        lastPath = res.stdout.trim()
        writeFileSync(lastPath, JSON.stringify(stats), "utf8")
      }
      writeFile(root, "checker.1.json", "truncated")
      writeFile(root, "cell.2.json", JSON.stringify({ ...stats, hits: "untrusted" }))
      writeFile(root, "custom.3.json", JSON.stringify(stats))
      symlinkSync(lastPath, join(root, "lint.4.json"))
      writeFile(root, "native.5.json", JSON.stringify({ ...stats, remote_failures: -1 }))
      writeFile(root, "shard-1.6.json", JSON.stringify({ ...stats, hits: 0, predictions_loaded: 0, remote_failures: 1 }))
      writeFile(root, "wasm-target.7.json", JSON.stringify(stats))
      const rows = compilerSessions(root)
      expect(rows.slice(3)).toEqual([
        "| demo | 1.5 | 95 | 12 | 51 | 1079 | 12288.0 | 2.0 | 1100 | 1 | 0 | 3 |",
        "| demo | 1.5 | 95 | 12 | 51 | 1079 | 12288.0 | 2.0 | 1100 | 1 | 0 | 3 |",
        "| shard-1 | 1.5 | 0 | 12 | 51 | 1079 | 12288.0 | 2.0 | 0 | 1 | 1 | 3 |",
        "| wasm-target | 1.5 | 95 | 12 | 51 | 1079 | 12288.0 | 2.0 | 1100 | 1 | 0 | 3 |",
      ])
      expect(compilerSessions(join(root, "empty"))).toEqual([])
      const state = {
        ...stats,
        shared_state_restored_compilations: 2,
        shared_state_fetched_bytes: 2 ** 20,
        shared_state_fetch_duration_ns: 250_000_000,
        shared_state_unpack_duration_ns: 10_000_000,
        shared_state_packed_units: 3,
        shared_state_packed_bytes: 2 ** 21,
        shared_state_pack_duration_ns: 0,
      }
      let updated: string[] = []
      for (const value of [false, "bad", -1, 2 ** 64, 2] as const) {
        writeFile(root, "native.8.json", JSON.stringify({ ...state, shared_state_restored_compilations: value }))
        updated = compilerSessions(root)
        expect(updated.some(r => r.includes("Seeded compilations"))).toBe(value === 2)
      }
      expect(updated.at(-1)).toBe("| native | 2 | 1.0 | 0.25 | 0.01 | 3 | 2.0 | 0.00 |")
    })
  })

  test("prefetch split waits for a matching base writer", () => {
    withTempDirSync("wf-prefetch-", root => {
      copyScriptTree(root, ["scripts/ci/task-env.ts"])
      makeStub(root, "bin/nproc", "echo 8")
      gitRun(root, ["init", "-q"])
      for (const seeded of [false, true]) {
        if (!seeded) {
          writeFile(root, "scripts/ci/task-env.ts", "// previous task setup\n")
        } else {
          copyFileSync(join(REPO, "scripts/ci/task-env.ts"), join(root, "scripts/ci/task-env.ts"))
        }
        gitRun(root, ["add", "scripts/ci/task-env.ts"])
        gitRun(root, ["commit", "-qm", "base", "--allow-empty"])
        copyFileSync(join(REPO, "scripts/ci/task-env.ts"), join(root, "scripts/ci/task-env.ts"))
        const env = {
          PATH: `${join(root, "bin")}:${currentEnv().PATH ?? ""}`,
          NORN_CI_SCOPE: "affected",
          NORN_CI_BASE: "HEAD",
          CARGO_TARGET_DIR: "target",
          MBX_REMOTE_NAMESPACE: "norn-oss-checks",
          MBX_REMOTE_MODE: "read-only",
        }
        const lines: string[] = []
        for (const lane of ["lint", "cell", "checker", "demo"] as const) {
          const res = Effect.runSync(
            runCapture(
              ["bun", "scripts/ci/task-env.ts", "with-checks-cache", lane, "sh", "-c", 'echo "$MBX_REMOTE_NAMESPACE $MBX_REMOTE_MODE $CARGO_TARGET_DIR"'],
              { cwd: root, env },
            ),
          )
          expect(res.exitCode).toBe(0)
          lines.push(res.stdout.trim())
        }
        const expected = ["lint", "cell", "checker", "demo"].map(lane => {
          const ns = `norn-oss-checks${seeded ? `/${lane}` : ""}`
          const target = lane === "cell" || lane === "checker" ? "target/ci-oracles" : "target"
          return `${ns} read-only ${target}`
        })
        expect(lines).toEqual(expected)
      }
    })
  })

  test("native clippy uses its own prefetch history without changing permissions", () => {
    withTempDirSync("wf-nclippy-", tmp => {
      makeStub(tmp, "cargo", 'echo "$MBX_REMOTE_NAMESPACE $MBX_REMOTE_MODE"\nexit 19')
      for (const mode of ["read-write", "read-only"]) {
        for (const [source, expected] of [
          ["norn-oss-checks", "norn-oss-checks/lint"],
          ["custom", "custom"],
        ] as const) {
          const res = Effect.runSync(
            runCapture(["bun", "scripts/ci/task-env.ts", "clippy", "native", "--locked"], {
              cwd: REPO,
              env: {
                PATH: `${tmp}:${currentEnv().PATH ?? ""}`,
                MBX_REMOTE_MODE: mode,
                MBX_REMOTE_NAMESPACE: source,
              },
            }),
          )
          expect(res.exitCode).toBe(19)
          expect(res.stdout.trim()).toBe(`${expected} ${mode}`)
        }
      }
    })
  })

  test("oracle targets follow cache and CPU capacity", () => {
    withTempDirSync("wf-oracle-", tmp => {
      makeStub(tmp, "nproc", 'echo "$CPUS"')
      for (const [cores, namespace, jobsVal, separate] of [
        [4, "norn-oss-checks", "", false],
        [8, "", "", false],
        [8, "norn-oss-checks", "", true],
        [16, "norn-oss-checks", "2", true],
      ] as const) {
        const env = {
          PATH: `${tmp}:${currentEnv().PATH ?? ""}`,
          CPUS: String(cores),
          MBX_REMOTE_NAMESPACE: namespace,
          CARGO_TARGET_DIR: "custom",
          CARGO_BUILD_JOBS: jobsVal,
        }
        const rows = (["cell", "checker", "demo", "lint"] as const).map(lane => {
          const res = Effect.runSync(
            runCapture(
              ["bun", "scripts/ci/task-env.ts", "with-checks-cache", lane, "sh", "-c", 'echo "$CARGO_TARGET_DIR ${CARGO_BUILD_JOBS:-default}"'],
              { cwd: REPO, env },
            ),
          )
          expect(res.exitCode).toBe(0)
          return res.stdout.trim()
        })
        const shared = `custom ${jobsVal || "default"}`
        const oracle = separate ? `custom/ci-oracles ${jobsVal || "4"}` : shared
        expect(rows).toEqual([oracle, oracle, shared, shared])
      }
    })
  })

  test("native parity runs producers, demo, and comparisons with expected namespaces", () => {
    const tasks = parseYamlFile("crates/norn-checker-wasm/moon.yml").tasks as Record<string, Record<string, unknown>>
    const profile = (jobs.test!.env as Record<string, string>).NORN_PARITY_PROFILE!
    expect(profile).toBe("dev")
    for (const pkg of ["checker", "cell", "cell-conformance"]) {
      expect(tasks[pkg]!.inputs as string[]).toContain("/crates/norn-checker-wasm/scripts/build-pkg.ts")
    }
    withTempDirSync("wf-parity-", root => {
      copyScriptTree(root, ["scripts/ci/wasm-parity.ts", "scripts/ci/task-env.ts"])
      mkdirSync(join(root, "crates/norn-cell-do"), { recursive: true })
      const artifact = JSON.stringify({
        reason: "compiler-artifact",
        target: { kind: ["test"], name: "suites" },
        executable: join(root, "bin/host"),
      })
      const bin = join(root, "bin")
      makeStub(bin, "strip", 'echo "$*" > stripped')
      makeStub(
        bin,
        "host",
        'echo "host $* $NORN_CELL_WASM_DEMO" >> ../../trace\nif [ -z "$SKIP" ]; then echo "demo: offline refused; hosted commit ok"; fi\nexit "${HOST_STATUS:-0}"',
      )
      makeStub(bin, "wasm-bindgen", "echo wasm-bindgen 0.2.129")
      makeStub(
        bin,
        "cargo",
        `echo "cargo $* \${NORN_CELL_WASM_DEMO:-}" >> trace\necho "\${MBX_REMOTE_NAMESPACE:-local} \${MBX_REMOTE_MODE:-local}" >> namespaces\necho '${artifact}'`,
      )
      makeStub(bin, "node", 'echo "node $1" >> trace; exit "${NODE_STATUS:-0}"')

      const baseEnv: Record<string, string> = {
        PATH: `${bin}:${currentEnv().PATH ?? ""}`,
        RUNNER_TEMP: root,
        HOME: root,
      }
      const cmdFor = (name: string) => String(tasks[name]!.command).split(" ") as [string, ...string[]]
      for (const name of ["checker-oracle", "cell-oracle", "demo-build", "demo"]) {
        const res = Effect.runSync(runCapture(cmdFor(name), { cwd: root, env: baseEnv }))
        expect(res.exitCode).toBe(0)
      }
      expect(readFileSync(join(root, "trace"), "utf8").split("--profile test ").length - 1).toBe(3)
      rmSync(join(root, "trace"))
      expect(readFileSync(join(root, "namespaces"), "utf8").trim().split(/\r?\n/)).toEqual(["local local", "local local", "local local"])
      rmSync(join(root, "namespaces"))

      const ciEnv = {
        ...baseEnv,
        GITHUB_ACTIONS: "true",
        NORN_PARITY_PROFILE: profile,
        MBX_REMOTE_NAMESPACE: "norn-oss-checks",
        MBX_REMOTE_MODE: "read-only",
      }
      for (const name of ["checker-oracle", "cell-oracle", "demo-build", "demo"]) {
        const res = Effect.runSync(runCapture(cmdFor(name), { cwd: root, env: ciEnv }))
        expect(res.exitCode).toBe(0)
      }
      if (osType() === "Linux") {
        expect(readFileSync(join(root, "stripped"), "utf8").trim()).toBe(
          `--strip-unneeded ${root}/target/moon/native-parity/host/suites`,
        )
      }
      expect(readFileSync(join(root, "namespaces"), "utf8").trim().split(/\r?\n/)).toEqual([
        "norn-oss-checks/checker read-only",
        "norn-oss-checks/cell read-only",
        "norn-oss-checks/demo read-only",
      ])
      for (const [flag, code] of [
        ["SKIP", 1],
        ["HOST_STATUS", 19],
      ] as const) {
        const failed = Effect.runSync(runCapture(cmdFor("demo"), { cwd: root, env: { ...ciEnv, [flag]: "19" } }))
        expect(failed.exitCode).toBe(code)
      }
      for (const name of ["compare-checker", "compare-cell"]) {
        expect(Effect.runSync(runCapture(cmdFor(name), { cwd: root, env: { ...ciEnv, NODE_STATUS: "19" } })).exitCode).toBe(19)
      }
    })
  })

  test("warm cache matches CI producers and untrusted preinstalled tools fall back", () => {
    const bake = readFileSync(join(REPO, "scripts/ci/bake-warm-image.ts"), "utf8")
    const nativeScript = String((parseYamlFile("moon.yml").tasks as Record<string, Record<string, unknown>>).native!.script)
    expect(nativeScript).toContain("cargo build --locked -p norn-cli --bin norn -p norn-cell-do --bin norn-dev-host")
    const buildCmd = "cargo build --locked -p norn-cli --bin norn -p norn-cell-do --bin norn-dev-host"
    expect(bake.indexOf('MBX_REMOTE_NAMESPACE="norn-oss-checks"')).toBeLessThan(bake.indexOf(buildCmd))
    expect(bake.indexOf(buildCmd)).toBeLessThan(bake.indexOf('MBX_REMOTE_NAMESPACE="norn-oss-native-2"'))
    expect(bake).toContain("with-checks-cache wasm-target cargo check --locked -p norn-checker-wasm")
    expect(bake).toContain('MBX_CACHE_DIR="$HOME/.local/share/norn-ci/mbx"')
    expect(bake).toContain('UV_CACHE_DIR="$HOME/.local/share/norn-ci/uv"')
    expect(bake).toContain("openapi-spec-validator==0.9.0")
    expect(bake).toContain("sdks/python/examples/requirements.txt")
    expect(bake).toContain('MBX_REMOTE_MODE="read-only"')
    expect(bake).not.toContain('MBX_REMOTE_MODE="read-write"')

    withTempDirSync("wf-untrusted-", home => {
      const bin = join(home, "bin")
      makeStub(bin, "curl", "exit 33")
      for (const tool of ["moon", "mbx"] as const) {
        makeStub(home, `.local/bin/${tool}`, 'touch "$HOME/executed"')
        const res = Effect.runSync(
          runCapture(["bun", `scripts/ci/install-${tool}.ts`, join(home, "out")], {
            cwd: REPO,
            env: { HOME: home, TMPDIR: home, PATH: `${bin}:${currentEnv().PATH ?? ""}` },
          }),
        )
        expect(res.exitCode).toBe(33)
        expect(existsSync(join(home, "executed"))).toBe(false)
        expect(existsSync(join(home, "out", tool))).toBe(false)
      }
    })
  })

  test("wasm profile pairs share targets and follow main writers", () => {
    withTempDirSync("wf-wasm-build-", root => {
      copyScriptTree(root, ["scripts/ci/task-env.ts", "scripts/ci/wasm-build.ts"])
      writeFile(
        root,
        "crates/norn-checker-wasm/scripts/build-pkg.ts",
        `const e = Bun.env
process.stdout.write(\`\${e.MBX_REMOTE_NAMESPACE} \${e.MBX_REMOTE_MODE} \${e.CARGO_TARGET_DIR} \${e.CARGO_BUILD_JOBS} \${e.MBX_STATS_REPORT} \${process.argv[2]}\\n\`)
if (e.FAIL) process.exit(Number(e.FAIL))
`,
      )
      gitRun(root, ["init", "-q"])
      const prefix = "norn-oss-checks"
      for (const seeded of [false, true]) {
        if (!seeded) {
          writeFile(root, "scripts/ci/wasm-build.ts", "// legacy\n")
        } else {
          copyFileSync(join(REPO, "scripts/ci/wasm-build.ts"), join(root, "scripts/ci/wasm-build.ts"))
        }
        gitRun(root, ["add", "."])
        gitRun(root, ["commit", "-qm", "base", "--allow-empty"])
        copyFileSync(join(REPO, "scripts/ci/wasm-build.ts"), join(root, "scripts/ci/wasm-build.ts"))
        for (const mode of ["read-write", "read-only"] as const) {
          const env: Record<string, string> = {
            PATH: currentEnv().PATH ?? "",
            MBX_REMOTE_NAMESPACE: prefix,
            MBX_REMOTE_MODE: mode,
            NORN_CI_SCOPE: mode === "read-only" ? "affected" : "full",
            NORN_CI_BASE: "HEAD",
            NORN_CI_MBX_REPORTS: root,
            NORN_CI_AUX_JOBS: "4",
            CARGO_TARGET_DIR: "custom",
          }
          for (const name of ["checker", "cell", "cell-conformance"] as const) {
            const profile = name.startsWith("cell") ? "wasm-cell" : "wasm-release"
            const expected = `${prefix}${seeded || mode === "read-write" ? `/${profile}` : ""}`
            const res = Effect.runSync(runCapture(["bun", "scripts/ci/wasm-build.ts", name], { cwd: root, env }))
            expect(res.exitCode).toBe(0)
            const row = res.stdout.trim().split(/\s+/)
            expect(row.slice(0, 4)).toEqual([expected, mode, `custom/${profile}`, "4"])
            expect(row[4]).toMatch(new RegExp(`wasm-${name}\\.\\d+\\.json$`))
            expect(row[5]).toBe(`${root}/target/moon/wasm/${name}`)
            const fail = Effect.runSync(
              runCapture(["bun", "scripts/ci/wasm-build.ts", name], {
                cwd: root,
                env: { ...env, FAIL: "19", CARGO_BUILD_JOBS: "2" },
              }),
            )
            expect(fail.exitCode).toBe(19)
            expect(fail.stdout.trim().split(/\s+/)[3]).toBe("2")
          }
        }
      }
    })
  })

  test("feature planning skips only empty PR work and isolates cache keys", () => {
    const planStep = (jobs.plan!.steps as Record<string, unknown>[]).find(s => s.id === "plan")!
    expect((planStep.env as Record<string, string>).NORN_CI_FEATURES_MODE).toBe(
      (jobs.test!.env as Record<string, string>).NORN_CI_FEATURES_MODE,
    )
    const rootMoon = parseYamlFile("moon.yml")
    const inputs = (rootMoon.tasks as Record<string, Record<string, unknown>>).features!.inputs as string[]
    expect(inputs).toContain("$NORN_CI_FEATURES_MODE")
    expect(inputs).toContain("$NORN_FEATURES_KEY")
    expect(inputs).not.toContain("$NORN_CI_BASE")
    expect(inputs).not.toContain("$GITHUB_EVENT_NAME")

    withTempDirSync("wf-feat-plan-", root => {
      copyScriptTree(root, ["scripts/ci/features.ts", "scripts/ci/task-env.ts"])
      gitRun(root, ["init", "-q"])
      gitRun(root, ["add", "."])
      gitRun(root, ["commit", "-qm", "base"])
      let base = gitRun(root, ["rev-parse", "HEAD"])
      for (const [path, cratesVal, expected] of [
        ["other.rs", null, false],
        ["Cargo.lock", null, true],
        ["Cargo.lock", ["norn-ir"], false],
        ["crates/norn-cell/src/analytics/a.rs", ["norn-cell"], true],
      ] as const) {
        writeFile(root, path, String(cratesVal))
        gitRun(root, ["add", "."])
        gitRun(root, ["commit", "-qm", "change"])
        const plan = new Plan(BASE_TASKS, [], new Set(["rust:features"]), new Set(), { root })
        Effect.runSync(
          plan.pruneEmptyFeatures({
            env: { ...currentEnv(), NORN_CI_FEATURES_MODE: "pr", NORN_CI_BASE: base },
            cratesOverride: cratesVal,
          }),
        )
        expect(Effect.runSync(plan.groups())).toEqual(expected ? ["native-2"] : [])
        base = gitRun(root, ["rev-parse", "HEAD"])
      }
    })
  })

  test("docs and full features run in nightly, not PR checks, and duckdb targets both engines", () => {
    const scriptsTasks = parseYamlFile("scripts/moon.yml").tasks as Record<string, Record<string, unknown>>
    const checksDeps = scriptsTasks.checks!.deps as string[]
    for (const target of [
      "rust:clippy", "guard:clippy", "wasm:target", "wasm:demo",
      "wasm:compare-checker", "wasm:compare-cell", "authoring:suite", "authoring:dev-host", "~:clients",
    ]) {
      expect(checksDeps).toContain(target)
    }
    for (const target of ["rust:doc", "guard:doc", "rust:doctest", "guard:doctest"]) {
      expect(checksDeps).not.toContain(target)
    }
    expect(scriptsTasks.docs!.deps).toEqual(["rust:doc", "guard:doc", "rust:doctest", "guard:doctest"])
    expect((EXPLICIT_GROUPS as readonly string[]).includes("docs")).toBe(true)
    expect((GROUPS as readonly string[]).includes("docs")).toBe(false)

    const duckdb = readFileSync(join(REPO, "scripts/ci/duckdb.ts"), "utf8")
    expect(duckdb).toContain('"-p", "norn-cell-do", "--features", "datafusion", "--bin", "norn-olapd"')
    expect(duckdb).toContain('"-p", "norn-olap-datafusion", "--lib", "--no-tests", "fail"')
    expect(duckdb).toContain("test(/^datafusion::/)")
    expect(duckdb).toContain('"-p", "norn-cell", "--features", "duckdb", "--lib", "--test", "suites", "--no-tests", "fail"')
  })

  test("native-1 runs runnable-status after tests-1 and summary accepts only expected matrix skip", () => {
    const scriptsTasks = parseYamlFile("scripts/moon.yml").tasks as Record<string, Record<string, unknown>>
    const rustTasks = parseYamlFile("moon.yml").tasks as Record<string, Record<string, unknown>>
    expect(scriptsTasks["native-1"]!.deps).toEqual(["rust:tests-1", "~:runnable-status"])
    expect((scriptsTasks["native-1"]!.options as Record<string, unknown>).runDepsInParallel).toBe(false)
    expect(rustTasks["tests-1"]!.command).toBe("bun scripts/ci/rust-nextest.ts shard-1")
    expect(rustTasks["tests-1"]!.deps).toEqual(["~:refresh"])
    const reportPath = String(scriptsTasks["runnable-status"]!.command).split(" ").at(-1)!
    expect(rustTasks["tests-1"]!.outputs).toEqual([reportPath])

    const ciSteps = jobs.ci!.steps as Record<string, unknown>[]
    const summaryStep = ciSteps[0]!
    expect((summaryStep.env as Record<string, string>).TEST_GROUPS).toBe("${{ needs.plan.outputs.groups }}")
    for (const [event, plan, core, groupsVal, expected] of [
      ["pull_request", "success", "success", "[]", 0],
      ["pull_request", "success", "success", '["checks"]', 1],
      ["pull_request", "success", "failure", "[]", 1],
      ["pull_request", "failure", "skipped", "", 1],
      ["push", "success", "success", "[]", 1],
    ] as const) {
      const res = Effect.runSync(
        runCapture(["/bin/bash", "-c", String(summaryStep.run)], {
          env: {
            PATH: "/usr/bin:/bin",
            EVENT: event,
            DRAFT: "false",
            PLAN: plan,
            CORE: core,
            TEST_GROUPS: groupsVal,
            TEST: "skipped",
            VERUS: "success",
            SPOCK: "success",
          },
        }),
      )
      expect(res.exitCode).toBe(expected)
    }
  })

  test("duration notice excludes partial reruns and respects budget", () => {
    const ciSteps = jobs.ci!.steps as Record<string, unknown>[]
    const durationStep = ciSteps.at(-1)!
    const testSteps = jobs.test!.steps as Record<string, unknown>[]
    const workerStep = testSteps.at(-1)!
    withTempDirSync("wf-dur-", tmp => {
      const summary = join(tmp, "summary")
      for (const [attempt, seconds] of [
        ["1", 120],
        ["1", 121],
        ["2", 500],
      ] as const) {
        writeFileSync(summary, "", "utf8")
        const res = Effect.runSync(
          runCapture(["bash", "-eu", "-c", `date() { echo "$NOW"; }\n${String(durationStep.run)}`], {
            env: {
              PATH: "/usr/bin:/bin",
              STARTED: "1-1800000000",
              NOW: String(1800000000 + seconds),
              GITHUB_RUN_ATTEMPT: attempt,
              GITHUB_STEP_SUMMARY: summary,
            },
          }),
        )
        expect(res.exitCode).toBe(0)
        expect(res.stdout.includes("::notice")).toBe(attempt === "1" && seconds > 120)
        expect(readFileSync(summary, "utf8").includes(`${seconds}s`)).toBe(attempt === "1")
      }
      const workerRes = Effect.runSync(
        runCapture(["bash", "-eu", "-c", `date() { echo 1800000075; }\n${String(workerStep.run)}`], {
          env: {
            PATH: "/usr/bin:/bin",
            STARTED: "1800000000",
            RUNNER_ENVIRONMENT: "self-hosted",
            GITHUB_STEP_SUMMARY: summary,
          },
        }),
      )
      expect(workerRes.exitCode).toBe(0)
      expect(readFileSync(summary, "utf8")).toContain("75s on self-hosted")
    })
  })

  test("nightly requires both constant read-token kills", () => {
    const nightlyJobs = parseYamlFile(".github/workflows/nightly.yml").jobs as Record<string, Record<string, unknown>>
    const steps = nightlyJobs["mutants-kernel-authz"]!.steps as Record<string, unknown>[]
    const check = String(steps.find(s => String(s.run ?? "").includes("caught.txt"))!.run)
    withTempDirSync("wf-mutants-", root => {
      for (const values of [[], ["true"], ["false"], ["true", "false"]] as const) {
        writeFile(
          root,
          "mutants/mutants.out/caught.txt",
          values.map(v => `crates/norn-kernel/src/read_token_check.rs:104:5: replace validate_read_token -> bool with ${v}\n`).join(""),
        )
        const res = Effect.runSync(runCapture(["bash", "-c", check], { env: { PATH: "/usr/bin:/bin", RUNNER_TEMP: root } }))
        expect(res.exitCode).toBe(values.length === 2 ? 0 : 1)
      }
    })
  })

  test("wasm incremental profile tracks the base writer", () => {
    const testSteps = jobs.test!.steps as Record<string, unknown>[]
    const script = String(testSteps.find(s => s.id === "tasks")!.run)
    const testEnv = jobs.test!.env as Record<string, string>
    withTempDirSync("wf-wasm-inc-", root => {
      writeFile(
        root,
        "scripts/ci/moon-group.ts",
        'const e = Bun.env; process.stdout.write(`${e.CARGO_PROFILE_WASM_RELEASE_LTO} ${e.CARGO_PROFILE_WASM_CELL_LTO || "inherit"} ${e.CARGO_PROFILE_WASM_RELEASE_CODEGEN_UNITS}\\n`)\n',
      )
      gitRun(root, ["init", "-q"])
      for (const seeded of [false, true]) {
        writeFile(
          root,
          ".github/workflows/ci.yml",
          seeded ? readFileSync(join(REPO, ".github/workflows/ci.yml"), "utf8") : '      CARGO_PROFILE_WASM_RELEASE_LTO: "false"\n',
        )
        gitRun(root, ["add", ".github/workflows/ci.yml"])
        gitRun(root, ["commit", "-qm", "base"])
        for (const scope of ["affected", "full"] as const) {
          const env: Record<string, string> = { PATH: currentEnv().PATH ?? "" }
          for (const [k, v] of Object.entries(testEnv)) {
            if (k.startsWith("CARGO_PROFILE_WASM_")) env[k] = v
          }
          env.NORN_CI_BASE = "HEAD"
          env.NORN_CI_TASK = "checks-runtime"
          env.NORN_CI_SCOPE = scope
          const res = Effect.runSync(runCapture(["bash", "-eu", "-c", script], { cwd: root, env }))
          expect(res.exitCode).toBe(0)
          const expected = seeded || scope === "full" ? "off off 16" : "false inherit 16"
          expect(res.stdout.trim().split(/\r?\n/).at(-1)).toBe(expected)
        }
      }
    })
  })

  test("wasm package cache distinguishes CI optimization settings", () => {
    const groups = parseYamlFile(".moon/tasks/all.yml").fileGroups as Record<string, string[]>
    const testEnv = jobs.test!.env as Record<string, string>
    const knobs = Object.keys(testEnv).filter(k => k.startsWith("CARGO_PROFILE_WASM_") || k.startsWith("NORN_WASM_"))
    expect(knobs).toContain("NORN_WASM_OPT")
    const pkgOpts = new Set(groups["wasm-package-options"]!)
    for (const key of knobs) expect(pkgOpts.has(`$${key}`)).toBe(true)
  })

  test("lint cache restores only the current lint result", () => {
    const moonBin = which("moon")
    expect(moonBin).toBeDefined()
    const cacheSteps = jobs.cache!.steps as Record<string, unknown>[]
    const select = cacheSteps.find(s => s.id === "subsets")!
    expect(String(select.if)).toContain("matrix.task == 'checks'")
    const wasmTasks = parseYamlFile("crates/norn-checker-wasm/moon.yml").tasks as Record<string, Record<string, unknown>>
    for (const target of ARCHIVE_SUBSETS.cell) {
      for (const dep of (wasmTasks[target.split(":")[1]!]!.deps as string[])) {
        if (dep !== "rust:refresh" && dep !== "authoring:install") {
          expect(ARCHIVE_SUBSETS.cell.has(dep.replace("~:", "wasm:"))).toBe(true)
        }
      }
    }
    withTempDirSync("wf-lint-cache-", tmp => {
      const root = join(tmp, "workspace")
      const cache = join(root, ".moon/cache")
      mkdirSync(cache, { recursive: true })
      writeFile(root, ".moon/workspace.yml", "projects: {rust: rust, wasm: wasm}\n")
      writeFile(root, "wasm/moon.yml", "tasks:\n  demo-build: {command: echo demo}\n")
      writeFile(root, "rust/moon.yml", "tasks:\n  clippy: {command: echo lint}\n  native: {command: echo binary}\n")
      copyScriptTree(root, ["scripts/ci/affected.ts"])
      const env: Record<string, string> = {
        PATH: currentEnv().PATH ?? "",
        HOME: tmp,
        RUNNER_TEMP: tmp,
        MOON_CACHE: "read-write",
        GITHUB_OUTPUT: join(root, "output"),
      }
      gitRun(root, ["init", "-q", "-b", "main"], env)
      gitRun(root, ["add", "."], env)
      gitRun(root, ["commit", "-qm", "base"], env)
      expect(Effect.runSync(runCapture(["moon", "run", "rust:clippy", "rust:native", "wasm:demo-build"], { cwd: root, env })).exitCode).toBe(0)
      const archives = taskArchives(cache, "lint")
      const current = taskArchives(cache)
      const cell = taskArchives(cache, "cell")
      expect(archives.length).toBe(1)
      expect(current.length).toBe(3)
      expect(cell.length).toBe(1)

      const stale = `${"a".repeat(64)}.tar.gz`
      copyFileSync(join(cache, "outputs", current[0]!), join(cache, "outputs", stale))
      const testSteps = jobs.test!.steps as Record<string, unknown>[]
      const pack = testSteps.find(s => String(s.name ?? "").startsWith("Pack the Moon"))!
      const manifest = join(tmp, "moon-cache/lint-archives")
      const bundle = join(tmp, "moon-cache/cache.tar")
      const corrupt = join(cache, "states/rust/other/lastRun.json")
      mkdirSync(dirname(corrupt), { recursive: true })
      for (const [outcome, damaged] of [
        ["failure", false],
        ["success", true],
        ["success", false],
      ] as const) {
        if (damaged) writeFileSync(corrupt, "{", "utf8")
        else rmSync(corrupt, { force: true })
        const expected = outcome === "success" && !damaged ? [...current].sort() : [...current, stale].sort()
        const packRes = Effect.runSync(
          runCapture(["bash", "-c", String(pack.run)], {
            cwd: root,
            env: { ...env, NORN_CI_TASK: "checks", NORN_CI_TOOLCHAIN: "abc", TASK_RESULT: outcome },
          }),
        )
        expect(packRes.exitCode).toBe(0)
        const files = Effect.runSync(runCapture(["tar", "-tf", bundle], { cwd: root, env })).stdout
          .trim()
          .split(/\r?\n/)
          .filter(f => f.endsWith(".tar.gz"))
          .map(f => f.split("/").at(-1)!)
          .sort()
        expect(files).toEqual(expected)
        expect(readFileSync(manifest, "utf8").trim().split(/\r?\n/)).toEqual(archives)
      }
      expect(Effect.runSync(runCapture(["bash", "-c", String(select.run)], { cwd: root, env })).exitCode).toBe(0)
      expect(readdirSync(join(cache, "outputs"))).toEqual(archives)
      expect(readFileSync(join(root, "output"), "utf8").trim().split(/\r?\n/)).toEqual(["lint=true", "cell=true"])
    })
  })

  test("low-core full checks execute shared producers once", () => {
    const moonBin = which("moon")
    expect(moonBin).toBeDefined()
    withTempDirSync("wf-lowcore-", tmp => {
      const root = join(tmp, "workspace")
      const bin = join(tmp, "bin")
      makeStub(bin, "nproc", "echo 4")
      makeStub(bin, "moon", 'echo "$*" >> calls\nexec "$REAL_MOON" "$@"')
      copyScriptTree(root, ["scripts/ci/moon-group.ts", "scripts/ci/affected.ts", "scripts/ci/task-env.ts"])
      writeFile(root, ".moon/workspace.yml", "projects: {scripts: scripts, authoring: authoring}\n")
      writeFile(
        root,
        "scripts/moon.yml",
        [
          "tasks:",
          "  checks:",
          "    command: noop",
          '    deps: ["authoring:suite", "~:clients"]',
          "  clients:",
          "    script: |",
          '      bun ci/task-env.ts with-checks-cache lint sh -c \'echo \'\\\'\'{"version":6,"session_duration_ns":1000000000,"hits":2,"misses":1,"unconsulted":0,"prefetched_actions":4,"downloaded_bytes":1048576,"uploaded_bytes":0,"predictions_loaded":8,"remote_manifest_lookups":1,"remote_failures":0,"remote_skipped":0}\'\\\'\' > "$MBX_STATS_REPORT"\'',
          '      echo "clients $CARGO_BUILD_JOBS" >> ../trace',
          "    env:",
          '      CARGO_BUILD_JOBS: "${NORN_CI_AUX_JOBS:-8}"',
          '    deps: ["authoring:install"]',
        ].join("\n") + "\n",
      )
      writeFile(
        root,
        "authoring/moon.yml",
        [
          "tasks:",
          "  install:",
          "    script: echo install >> ../trace",
          "    options: {cache: false}",
          "  prepare:",
          "    command: noop",
          '    deps: ["~:install"]',
          "    options: {cache: false}",
          "  suite:",
          "    script: echo test >> ../trace",
          '    deps: ["~:prepare"]',
        ].join("\n") + "\n",
      )
      const env: Record<string, string> = {
        PATH: `${bin}:${currentEnv().PATH ?? ""}`,
        HOME: tmp,
        RUNNER_TEMP: tmp,
        MOON_CACHE: "read",
        RUNNER_ENVIRONMENT: "github-hosted",
        REAL_MOON: moonBin!,
        GITHUB_STEP_SUMMARY: join(tmp, "summary"),
      }
      gitRun(root, ["init", "-q", "-b", "main"], env)
      gitRun(root, ["add", "."], env)
      gitRun(root, ["commit", "-qm", "base"], env)
      const res = Effect.runSync(
        runCapture(["bun", "scripts/ci/moon-group.ts", "checks", "--summary", "detailed"], { cwd: root, env }),
      )
      expect(res.exitCode).toBe(0)
      const summary = readFileSync(join(tmp, "summary"), "utf8")
      expect(summary.split("Moon pass took").length - 1).toBe(2)
      expect(summary).toContain("| lint | 1.0 | 2 | 1 | 0 | 4 | 1.0 |")
      expect(summary).toContain("`scripts:clients`")
      expect(summary).toContain("`authoring:suite`")
      expect(readFileSync(join(root, "calls"), "utf8").trim().split(/\r?\n/)).toEqual([
        "query tasks",
        "run scripts:clients authoring:prepare --summary detailed",
        "run authoring:suite --upstream none --cache off --summary detailed",
      ])
      expect(readFileSync(join(root, "trace"), "utf8").trim().split(/\r?\n/)).toEqual(["install", "clients 2", "test"])
    })
  })

  test("interop overlaps downloads and checks cached and extracted bytes", () => {
    const buildStoredZip = (name: string, payload: Uint8Array): Uint8Array => {
      const nameBytes = new TextEncoder().encode(name)
      const localHeader = new Uint8Array(30 + nameBytes.length + payload.length)
      const lv = new DataView(localHeader.buffer)
      lv.setUint32(0, 0x04034b50, true)
      lv.setUint16(4, 20, true)
      lv.setUint32(18, payload.length, true)
      lv.setUint32(22, payload.length, true)
      lv.setUint16(26, nameBytes.length, true)
      localHeader.set(nameBytes, 30)
      localHeader.set(payload, 30 + nameBytes.length)

      const cdHeader = new Uint8Array(46 + nameBytes.length)
      const cv = new DataView(cdHeader.buffer)
      cv.setUint32(0, 0x02014b50, true)
      cv.setUint16(4, 20, true)
      cv.setUint16(6, 20, true)
      cv.setUint32(20, payload.length, true)
      cv.setUint32(24, payload.length, true)
      cv.setUint16(28, nameBytes.length, true)
      cdHeader.set(nameBytes, 46)

      const eocd = new Uint8Array(22)
      const ev = new DataView(eocd.buffer)
      ev.setUint32(0, 0x06054b50, true)
      ev.setUint16(8, 1, true)
      ev.setUint16(10, 1, true)
      ev.setUint32(12, cdHeader.length, true)
      ev.setUint32(16, localHeader.length, true)

      const out = new Uint8Array(localHeader.length + cdHeader.length + eocd.length)
      out.set(localHeader, 0)
      out.set(cdHeader, localHeader.length)
      out.set(eocd, localHeader.length + cdHeader.length)
      return out
    }

    const scriptsMoon = Bun.YAML.parse(readFileSync(join(REPO, "scripts/moon.yml"), "utf8")) as {
      tasks: Record<string, { deps?: string[]; command?: string; options?: { cache?: boolean } }>
    }
    expect(scriptsMoon.tasks.fixtures?.deps).toContain("~:interop-fixtures")
    expect(scriptsMoon.tasks.fixtures?.command).toBe("bun scripts/ci/fixtures.ts --core-only")
    expect(scriptsMoon.tasks["interop-fixtures"]?.options?.cache).toBe(false)

    const fixtureBytes = new TextEncoder().encode("fixture")
    const schemaBytes = new TextEncoder().encode("schema")
    const zipBytes = buildStoredZip("member", fixtureBytes)
    const data: Record<string, Uint8Array> = { "one.ttl": schemaBytes, "two.zip": zipBytes }
    const members: Record<string, string> = { member: sha256Bytes(fixtureBytes) }
    const pins: Record<string, InteropPin> = {
      "one.ttl": { url: "one.ttl", sha256: sha256Bytes(schemaBytes) },
      "two.zip": { url: "two.zip", sha256: sha256Bytes(zipBytes), extractTo: "corpus", members },
    }

    const tmp = mkdtempSync(join("/tmp", "wf-interop-unit-"))
    const repo = join(tmp, "repo")
    const lock = join(repo, "scripts/importers/erpnext-runtime.lock.json")
    mkdirSync(dirname(lock), { recursive: true })
    writeFileSync(lock, JSON.stringify({ interop: pins }), "utf8")
    const cache = join(tmp, "cache")
    const env = { NORN_INTEROP_CACHE: cache }

    let inFlight = 0
    let maxInFlight = 0
    const concurrentFetch = (name: string, accept: string) =>
      Effect.gen(function* () {
        expect(accept === "text/turtle").toBe(name.endsWith(".ttl"))
        inFlight += 1
        if (inFlight > maxInFlight) maxInFlight = inFlight
        yield* Effect.sleep("20 millis")
        inFlight -= 1
        const payload = data[name]
        if (!payload) {
          return yield* Effect.fail(new ScriptError({ message: `missing mock pin ${name}` }))
        }
        return payload
      })

    return Effect.runPromise(
      Effect.gen(function* () {
        yield* acquireInterop(tmp, { root: repo, env, fetchFn: concurrentFetch })
        expect(maxInFlight).toBe(2)
        expect(new TextDecoder().decode(readFileSync(join(tmp, "corpus/member")))).toBe("fixture")

        const unexpectedFetch = () =>
          Effect.fail(new ScriptError({ message: "unexpected download" }))
        yield* acquireInterop(tmp, { root: repo, env, fetchFn: unexpectedFetch })

        members.member = "0".repeat(64)
        writeFileSync(lock, JSON.stringify({ interop: pins }), "utf8")
        const memberMismatch = yield* Effect.result(
          acquireInterop(tmp, { root: repo, env, fetchFn: unexpectedFetch }),
        )
        expect(Result.isFailure(memberMismatch)).toBe(true)
        if (Result.isFailure(memberMismatch)) {
          expect(memberMismatch.failure._tag).toBe("ScriptError")
          if (memberMismatch.failure._tag === "ScriptError") {
            expect(memberMismatch.failure.message).toContain("member digest mismatch")
          }
        }

        writeFileSync(join(cache, "one.ttl"), "corrupt", "utf8")
        const wrongFetch = () => Effect.succeed(new TextEncoder().encode("wrong"))
        const interopMismatch = yield* Effect.result(
          acquireInterop(tmp, { root: repo, env, fetchFn: wrongFetch }),
        )
        expect(Result.isFailure(interopMismatch)).toBe(true)
        if (Result.isFailure(interopMismatch)) {
          expect(interopMismatch.failure._tag).toBe("ScriptError")
          if (interopMismatch.failure._tag === "ScriptError") {
            expect(interopMismatch.failure.message).toContain("interop digest mismatch")
          }
        }
        expect(new TextDecoder().decode(readFileSync(join(tmp, "one.ttl")))).toBe("schema")
      }).pipe(
        Effect.ensuring(
          Effect.sync(() => {
            rmSync(tmp, { recursive: true, force: true })
          }),
        ),
      ),
    )
  })

  test("native consumers validate private fixtures before running", () => {
    withTempDirSync("wf-interop-", tmp => {
      const root = join(tmp, "workspace")
      copyScriptTree(root, [
        "scripts/ci/task-env.ts",
        "scripts/ci/rust-nextest.ts",
        "scripts/ci/features.ts",
        "scripts/importers/erpnext-runtime.ts",
      ])
      writeFile(root, "scripts/ci/affected.ts", 'process.stdout.write("--workspace\\n")\n')
      const bin = join(root, "bin")
      makeStub(
        bin,
        "cargo",
        'if [ "$2" = --version ]; then echo "cargo-nextest 0.9.152 test"; exit; fi\n[ "$(cat "$NORN_UPSTREAM_FIXTURE_DIR/sample")" = verified ] || exit 29\necho "$NORN_UPSTREAM_FIXTURE_DIR" >> ran',
      )
      const pin = { url: "data:,verified", sha256: sha256Bytes("verified") }
      const lockPath = join(root, "scripts/importers/erpnext-runtime.lock.json")
      const env = {
        PATH: `${bin}:${currentEnv().PATH ?? ""}`,
        RUNNER_TEMP: tmp,
        NORN_CI_CRATES: "norn-ir",
        NORN_CI_FEATURES_MODE: "full",
      }
      const commands: readonly (readonly [string, ...string[]])[] = [
        ["bun", "scripts/ci/rust-nextest.ts", "shard-1"],
        ["bun", "scripts/ci/rust-nextest.ts", "shard-2"],
        ["bun", "scripts/ci/features.ts"],
      ]
      for (const cmd of commands) {
        writeFileSync(lockPath, JSON.stringify({ interop: { sample: pin } }), "utf8")
        const res = Effect.runSync(runCapture(cmd, { cwd: root, env }))
        expect(res.exitCode).toBe(0)
        pin.url = "data:,invalid"
      }
      const paths = readFileSync(join(root, "ran"), "utf8").trim().split(/\r?\n/)
      expect(new Set(paths).size).toBe(3)
      expect(paths.every(p => !existsSync(p))).toBe(true)
      writeFileSync(join(tmp, "norn-interop-cache/sample"), "corrupt", "utf8")
      for (const cmd of commands) {
        const failed = Effect.runSync(runCapture(cmd, { cwd: root, env }))
        expect(failed.exitCode).not.toBe(0)
        expect(failed.stderr).toContain("pinned interop digest mismatch")
      }
      expect(readFileSync(join(root, "ran"), "utf8").trim().split(/\r?\n/)).toEqual(paths)
    })
  })
})

describe("MoonCratesTests", () => {
  function setupCrateGraph(root: string): void {
    writeFile(root, "Cargo.toml", '[workspace]\nmembers = ["crates/a", "crates/b", "crates/c", "vendor/z"]\n')
    writeFile(root, "crates/a/Cargo.toml", '[package]\nname = "a"\n[dependencies]\nz = { path = "../../vendor/z" }\n')
    writeFile(
      root,
      "crates/b/Cargo.toml",
      '[package]\nname = "b"\n[dependencies]\nalias = { package = "a", path = "../a" }\n[dev-dependencies]\nc = { path = "../c" }\n',
    )
    writeFile(
      root,
      "crates/c/Cargo.toml",
      '[package]\nname = "c"\n[dependencies]\nb = { path = "../b" }\n[target.\'cfg(unix)\'.build-dependencies]\na = { path = "../a" }\n',
    )
    writeFile(root, "vendor/z/Cargo.toml", '[package]\nname = "z"\n')
    writeFile(root, "crates/c/moon.yml", "tasks:\n  x:\n    command: noop\n")
    writeFile(root, ".moon/workspace.yml", 'projects:\n  rust: "."\n  cee: "crates/c"\n')
  }

  test("lock edges follow the resolving workspace", () => {
    withTempDirSync("mc-locks-", root => {
      setupCrateGraph(root)
      writeFile(
        root,
        "Cargo.toml",
        readFileSync(join(root, "Cargo.toml"), "utf8") +
          '[workspace.dependencies]\nrenamed = { package = "a", path = "crates/a" }\n',
      )
      writeFile(
        root,
        "crates/b/Cargo.toml",
        '[package]\nname = "b"\n[dependencies]\nrenamed.workspace = true\nopt = { package = "z", path = "../../vendor/z", optional = true }\n[dev-dependencies]\nc = { path = "../c" }\n',
      )
      writeFile(
        root,
        "tools/probe/Cargo.toml",
        '[workspace]\n[package]\nname = "probe"\n[dependencies]\nb = { path = "../../crates/b" }\n',
      )
      const lock = (edges: Record<string, string[]>) =>
        Object.entries(edges)
          .map(([name, deps]) => `[[package]]\nname = "${name}"\ndependencies = ${JSON.stringify(deps)}\n`)
          .join("")

      const main = { a: ["z"], b: ["a", "z", "c"], c: ["a", "b"], z: [] }
      writeFile(root, "Cargo.lock", lock(main))
      for (const [deps, expected] of [
        [["a 0.1.0"], []],
        [["a", "z"], []],
        [["a", "c 1.0.0 (registry+url)"], []],
        [["a", "c"], ["stale path dependency b -> c"]],
        [[], ["missing path dependency b -> a"]],
      ] as const) {
        writeFile(root, "tools/probe/Cargo.lock", lock({ probe: ["b"], b: [...deps], a: ["z"], z: [] }))
        expect(Effect.runSync(lockDrift(root))).toEqual(expected.map(e => `tools/probe/Cargo.lock: ${e}`))
      }
      writeFile(root, "tools/probe/Cargo.lock", lock({ probe: ["b"], b: ["a"], a: ["z"], z: [] }))
      writeFile(root, "Cargo.lock", lock({ ...main, c: ["b"] }))
      expect(Effect.runSync(lockDrift(root))).toEqual(["Cargo.lock: missing path dependency c -> a"])
    })
  })

  test("writes Cargo graph, detects drift, refuses broken markers, and generates fileGroups", () => {
    withTempDirSync("mc-graph-", root => {
      setupCrateGraph(root)
      expect(Effect.runSync(runMoonCrates(["--root", root, "--check"]))).toBe(1)
      expect(Effect.runSync(runMoonCrates(["--root", root]))).toBe(0)
      expect(Effect.runSync(runMoonCrates(["--root", root, "--check"]))).toBe(0)
      const workspace = readFileSync(join(root, ".moon/workspace.yml"), "utf8")
      expect(workspace).toContain('  a: "crates/a"\n  b: "crates/b"\n')
      expect(workspace.replace('cee: "crates/c"', "")).not.toContain('c: "crates/c"')
      expect(workspace).not.toContain("vendor/z")
      expect(readFileSync(join(root, "crates/b/moon.yml"), "utf8")).toContain(
        "tags: [rust-crate]\ndependsOn:\n  - a\nproject:\n  devDependsOn:\n    - cee\n",
      )
      const c = readFileSync(join(root, "crates/c/moon.yml"), "utf8")
      expect(c).toContain("dependsOn:\n  - a\n  - b\n")
      expect(c.endsWith("\ntasks:\n  x:\n    command: noop\n")).toBe(true)
      expect(readFileSync(join(root, "crates/a/moon.yml"), "utf8")).not.toContain("dependsOn")

      writeFile(root, "crates/a/Cargo.toml", '[package]\nname = "a"\n[dev-dependencies]\nb = { path = "../b" }\n')
      expect(Effect.runSync(runMoonCrates(["--root", root, "--check"]))).toBe(1)

      writeFile(root, "crates/a/moon.yml", readFileSync(join(root, "crates/a/moon.yml"), "utf8").replace(MOON_CRATES_END, ""))
      expect(Effect.runSync(runMoonCrates(["--root", root]))).toBe(2)
    })

    withTempDirSync("mc-groups-", root => {
      writeFile(root, "Cargo.toml", '[workspace]\nmembers = ["crates/norn-ir", "crates/norn-cell", "crates/norn-cli"]\n')
      writeFile(root, "crates/norn-ir/Cargo.toml", '[package]\nname = "norn-ir"\n')
      writeFile(root, "crates/norn-cell/Cargo.toml", '[package]\nname = "norn-cell"\n[dependencies]\nnorn-ir = { path = "../norn-ir" }\n')
      writeFile(root, "crates/norn-cli/Cargo.toml", '[package]\nname = "norn-cli"\n[dependencies]\nnorn-cell = { path = "../norn-cell" }\n')
      writeFile(root, ".moon/workspace.yml", 'projects:\n  rust: "."\n')
      writeFile(root, ".moon/tasks/all.yml", "fileGroups:\n  rust-shared:\n    - '/Cargo.toml'\n")
      expect(Effect.runSync(runMoonCrates(["--root", root, "--check"]))).toBe(1)
      expect(Effect.runSync(runMoonCrates(["--root", root]))).toBe(0)
      expect(Effect.runSync(runMoonCrates(["--root", root, "--check"]))).toBe(0)
      const tasksAll = readFileSync(join(root, ".moon/tasks/all.yml"), "utf8")
      expect(tasksAll).toContain('  crates-duckdb:\n    - "/crates/norn-cell/**/*"\n    - "/crates/norn-ir/**/*"')
      expect(tasksAll).not.toContain('  crates-duckdb:\n    - "/crates/norn-cell/**/*"\n    - "/crates/norn-cli/**/*"')
      expect(tasksAll).toContain('  crates-runnable-status:\n    - "/crates/norn-cell/**/*"\n    - "/crates/norn-ir/**/*"')
      expect(tasksAll).toContain(
        '  crates-rivet:\n' +
          '    - "/crates/norn-cell-rivet/**/*"\n' +
          '    - "/crates/norn-cell/**/*"\n' +
          '    - "/crates/norn-cell/tests/**/*"\n' +
          '    - "/crates/norn-ir/**/*"\n' +
          '    - "!/crates/norn-cell/tests/**/*.rs"\n' +
          '    - "!/crates/norn-ir/tests/**/*"',
      )
    })
  })
})
