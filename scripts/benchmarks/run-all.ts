#!/usr/bin/env bun
/** Run all 5 empirical proof & cross-oracle benchmark pillars and emit summary.json. */
import { machine, release as osRelease, type as osType } from "node:os"
import { dirname, join, relative, resolve } from "node:path"
import {
  type AppError,
  Clock,
  Effect,
  ScriptError,
  currentEnv,
  currentProcess,
  existsSync,
  readFileText,
  readdirSync,
  realpathSync,
  runCapture,
  runMain,
  sha256Bytes,
  sha256File,
  statSync,
  withTempDir,
  writeErrLine,
  writeFileText,
  writeLine,
} from "../ci/lib/runtime.ts"
import {
  type JsonRecord,
  SEED,
  discoverTools,
  isRecord,
  stringifySorted,
} from "./common.ts"
import { runPillar1 } from "./p1-world-model.ts"
import { runPillar2 } from "./p2-tpcdi-metric-oracle.ts"
import { runPillar3 } from "./p3-noninterference.ts"
import { runPillar4 } from "./p4-bird-questions.ts"
import { runPillar5 } from "./p5-solver-ocr-oracle.ts"

const REQUIRED_PILLARS = new Set([1, 2, 3, 4, 5])
const BOUNDS_MODULE = "datafusion::tests_bounds::"
const BOUNDS_TESTS = [
  "an_unreadable_field_type_refuses_before_any_batch_decodes",
  "datafusion_bounds_cases",
  "staged_parts_are_written_without_dictionaries",
  "the_field_bound_is_the_same_for_csv_and_parquet",
]
  .map(name => `${BOUNDS_MODULE}${name}`)
  .sort()

const ADAPTER = "norn-olap-datafusion"
const CRATES_IO = "registry+https://github.com/rust-lang/crates.io-index"
const CHECKSUM_RE = /^[0-9a-f]{64}$/
const SIBLING_ENGINES = new Set(["cedar-policy", "datafox", "duckdb", "hegeltest", "redb"])
const WORKSPACE_CONFIGS = [
  "Cargo.toml",
  ".cargo/config.toml",
  ".cargo/config",
  "rust-toolchain.toml",
  "rust-toolchain",
] as const
const BUILD_ENV_BLOCKLIST = new Set([
  "RUSTC",
  "RUSTFLAGS",
  "CARGO_ENCODED_RUSTFLAGS",
  "CARGO_BUILD_RUSTFLAGS",
])
const RUNTIME_ENV_SCRUB = new Set(["RUST_LOG", "RUST_TEST_NOCAPTURE", "RUST_TEST_THREADS"])
const METRICS = ["wall_sec", "peak_rss_kib", "user_cpu_sec", "system_cpu_sec"] as const
type MetricName = (typeof METRICS)[number]

const BUILD_CMD: readonly [string, ...string[]] = [
  "cargo",
  "test",
  "--locked",
  "-p",
  ADAPTER,
  "--lib",
  "--no-run",
  "--message-format=json-render-diagnostics",
]

export function verdict(
  selected: ReadonlySet<number>,
  results: readonly JsonRecord[],
  bugs: readonly JsonRecord[],
): JsonRecord {
  const partial =
    selected.size !== REQUIRED_PILLARS.size || [...REQUIRED_PILLARS].some(p => !selected.has(p))
  const passed = results.filter(r => r.passed === true).length
  const complete = results.length === selected.size && passed === results.length
  return {
    required_pillars: [...REQUIRED_PILLARS].sort((a, b) => a - b),
    selected_pillars: [...selected].sort((a, b) => a - b),
    partial_run: partial,
    total_pillars: results.length,
    pillars_passed: passed,
    all_passed: !partial && complete && bugs.length === 0,
  }
}

interface LockPackage {
  readonly name: string
  readonly version: string
  readonly source?: string
  readonly checksum?: string
  readonly dependencies?: readonly string[]
}

interface LockGraphResult {
  readonly versions: Readonly<Record<string, readonly string[]>>
  readonly checksums: Readonly<Record<string, string>>
  readonly sources: Readonly<Record<string, string>>
  readonly datafusion_crates: number
  readonly workspace_crates: readonly string[]
  readonly sibling_engines: Readonly<Record<string, readonly { readonly version: string; readonly source: string; readonly checksum: string }[]>>
  readonly other_direct_deps: Readonly<Record<string, readonly string[]>>
}

function parseToml(text: string, path: string): Effect.Effect<JsonRecord, ScriptError> {
  return Effect.try({
    try: () => {
      const parsed = Bun.TOML.parse(text) as unknown
      return isRecord(parsed) ? parsed : {}
    },
    catch: cause => new ScriptError({ message: `${path}: invalid TOML: ${String(cause)}` }),
  })
}

function walkFilesRecursive(dir: string): readonly string[] {
  const out: string[] = []
  const stack = [dir]
  while (stack.length > 0) {
    const current = stack.pop()!
    for (const entry of readdirSync(current, { withFileTypes: true })) {
      const full = join(current, entry.name)
      if (entry.isDirectory()) {
        stack.push(full)
      } else if (entry.isFile()) {
        out.push(full)
      }
    }
  }
  return out.sort()
}

function lockGraph(root: string): Effect.Effect<LockGraphResult, AppError> {
  return Effect.gen(function* () {
    const lockPath = join(root, "Cargo.lock")
    const lockText = yield* readFileText(lockPath)
    const parsed = yield* parseToml(lockText, lockPath)
    const rawPackages = Array.isArray(parsed.package) ? parsed.package : []
    const packages: LockPackage[] = rawPackages.filter(isRecord).map(p => ({
      name: String(p.name ?? ""),
      version: String(p.version ?? ""),
      ...(typeof p.source === "string" ? { source: p.source } : {}),
      ...(typeof p.checksum === "string" ? { checksum: p.checksum } : {}),
      ...(Array.isArray(p.dependencies) ? { dependencies: p.dependencies.map(String) } : {}),
    }))

    const resolveDep = (ref: string): Effect.Effect<LockPackage, ScriptError> => {
      const name = ref.split(" ")[0] ?? ""
      const matches = packages.filter(
        p =>
          p.name === name &&
          (ref === name ||
            ref === `${name} ${p.version}` ||
            ref === `${name} ${p.version} (${p.source ?? ""})`),
      )
      if (matches.length !== 1) {
        return Effect.fail(new ScriptError({ message: `${lockPath}: missing or ambiguous dependency ${JSON.stringify(ref)}` }))
      }
      return Effect.succeed(matches[0]!)
    }

    const resolvePkg = (name: string, parent?: LockPackage): Effect.Effect<LockPackage, ScriptError> => {
      if (parent !== undefined) {
        const refs = (parent.dependencies ?? []).filter(dep => (dep.split(" ")[0] ?? "") === name)
        if (refs.length !== 1) {
          return Effect.fail(new ScriptError({ message: `${lockPath}: expected one ${parent.name} -> ${name} edge` }))
        }
        return resolveDep(refs[0]!)
      }
      const matches = packages.filter(p => p.name === name)
      if (matches.length !== 1) {
        return Effect.fail(new ScriptError({ message: `${lockPath}: missing or ambiguous ${name} package` }))
      }
      return Effect.succeed(matches[0]!)
    }

    const requireRegistry = (pkg: LockPackage): Effect.Effect<void, ScriptError> => {
      if (pkg.source !== CRATES_IO || !pkg.checksum || !CHECKSUM_RE.test(pkg.checksum)) {
        return Effect.fail(
          new ScriptError({ message: `${lockPath}: ${pkg.name} ${pkg.version} must be a checksummed crates.io package` }),
        )
      }
      return Effect.void
    }

    const adapter = yield* resolvePkg(ADAPTER)
    if (adapter.source !== undefined) {
      return yield* Effect.fail(new ScriptError({ message: `${lockPath}: ${ADAPTER} must be a local workspace package` }))
    }
    const engine = yield* resolvePkg("datafusion", adapter)
    const parquet = yield* resolvePkg("parquet", adapter)
    const arrow = yield* resolvePkg("arrow", engine)
    if ((yield* resolvePkg("parquet", engine)) !== parquet) {
      return yield* Effect.fail(new ScriptError({ message: "adapter and DataFusion resolve different Parquet packages" }))
    }
    const arrowArray = yield* resolvePkg("arrow-array", arrow)
    if (arrowArray !== (yield* resolvePkg("arrow-array", parquet))) {
      return yield* Effect.fail(new ScriptError({ message: "Arrow and Parquet resolve different arrow-array packages" }))
    }
    const arrowSchema = yield* resolvePkg("arrow-schema", arrow)
    if (arrowSchema !== (yield* resolvePkg("arrow-schema", parquet))) {
      return yield* Effect.fail(new ScriptError({ message: "Arrow and Parquet resolve different arrow-schema packages" }))
    }
    if ((yield* resolvePkg("arrow-schema", engine)) !== arrowSchema) {
      return yield* Effect.fail(new ScriptError({ message: "DataFusion and Arrow resolve different schema packages" }))
    }

    const arrowDepNames = new Set((arrow.dependencies ?? []).map(dep => dep.split(" ")[0] ?? ""))
    for (const dep of parquet.dependencies ?? []) {
      const dname = dep.split(" ")[0] ?? ""
      if (dname.startsWith("arrow-") && arrowDepNames.has(dname)) {
        const pqPkg = yield* resolvePkg(dname, parquet)
        if (pqPkg !== (yield* resolvePkg(dname, arrow))) {
          return yield* Effect.fail(new ScriptError({ message: `Arrow and Parquet resolve different ${dname} packages` }))
        }
        yield* requireRegistry(pqPkg)
      }
    }

    const family = [engine, parquet, arrow, arrowArray, arrowSchema] as const
    for (const pkg of family) yield* requireRegistry(pkg)

    const dfSeen = new Set<string>()
    const dfQueue: LockPackage[] = [engine]
    while (dfQueue.length > 0) {
      const pkg = dfQueue.shift()!
      const key = `${pkg.name}\0${pkg.version}\0${pkg.source ?? ""}`
      if (dfSeen.has(key)) continue
      dfSeen.add(key)
      yield* requireRegistry(pkg)
      if (pkg.version !== engine.version) {
        return yield* Effect.fail(
          new ScriptError({ message: `${lockPath}: ${pkg.name} ${pkg.version} disagrees with datafusion ${engine.version}` }),
        )
      }
      for (const dep of pkg.dependencies ?? []) {
        const dname = dep.split(" ")[0] ?? ""
        if (dname === "datafusion" || dname.startsWith("datafusion-")) {
          dfQueue.push(yield* resolveDep(dep))
        } else if (dname === "parquet" && (yield* resolveDep(dep)) !== parquet) {
          return yield* Effect.fail(new ScriptError({ message: `${lockPath}: ${pkg.name} resolves a different parquet package` }))
        } else if (dname === "arrow" && (yield* resolveDep(dep)) !== arrow) {
          return yield* Effect.fail(new ScriptError({ message: `${lockPath}: ${pkg.name} resolves a different arrow package` }))
        } else if (dname === "arrow-schema" && (yield* resolveDep(dep)) !== arrowSchema) {
          return yield* Effect.fail(new ScriptError({ message: `${lockPath}: ${pkg.name} resolves a different arrow-schema package` }))
        } else if (dname === "arrow-array" && (yield* resolveDep(dep)) !== arrowArray) {
          return yield* Effect.fail(new ScriptError({ message: `${lockPath}: ${pkg.name} resolves a different arrow-array package` }))
        }
      }
    }

    const wsSeen = new Set<string>()
    const wsQueue: LockPackage[] = [adapter]
    const workspaceCrates = new Set<string>()
    const siblingEngines = new Map<string, Set<string>>()
    const otherDirectDeps = new Map<string, Set<string>>()
    while (wsQueue.length > 0) {
      const pkg = wsQueue.shift()!
      const key = `${pkg.name}\0${pkg.version}`
      if (wsSeen.has(key)) continue
      wsSeen.add(key)
      if (pkg.name !== ADAPTER) workspaceCrates.add(pkg.name)
      for (const dep of pkg.dependencies ?? []) {
        const child = yield* resolveDep(dep)
        if (child.source === undefined) {
          wsQueue.push(child)
          continue
        }
        const cname = child.name
        if (SIBLING_ENGINES.has(cname)) {
          const set = siblingEngines.get(cname) ?? new Set<string>()
          set.add(`${child.version}\0${child.source}\0${child.checksum ?? ""}`)
          siblingEngines.set(cname, set)
        } else if (
          cname !== "datafusion" &&
          cname !== "parquet" &&
          cname !== "arrow" &&
          !cname.startsWith("datafusion-") &&
          !cname.startsWith("arrow-")
        ) {
          const marker = child.checksum || child.source || ""
          const set = otherDirectDeps.get(cname) ?? new Set<string>()
          set.add(`${child.version}@${marker}`)
          otherDirectDeps.set(cname, set)
        }
      }
    }

    const versions: Record<string, readonly string[]> = {}
    const checksums: Record<string, string> = {}
    const sources: Record<string, string> = {}
    for (const p of family) {
      versions[p.name] = [p.version]
      checksums[p.name] = p.checksum ?? ""
      sources[p.name] = p.source ?? ""
    }
    const siblingOut: Record<string, readonly { readonly version: string; readonly source: string; readonly checksum: string }[]> = {}
    for (const name of [...siblingEngines.keys()].sort()) {
      const entries = [...(siblingEngines.get(name) ?? [])].sort().map(encoded => {
        const [version = "", source = "", checksum = ""] = encoded.split("\0")
        return { version, source, checksum }
      })
      siblingOut[name] = entries
    }
    const otherOut: Record<string, readonly string[]> = {}
    for (const name of [...otherDirectDeps.keys()].sort()) {
      otherOut[name] = [...(otherDirectDeps.get(name) ?? [])].sort()
    }
    return {
      versions,
      checksums,
      sources,
      datafusion_crates: dfSeen.size,
      workspace_crates: [...workspaceCrates].sort(),
      sibling_engines: siblingOut,
      other_direct_deps: otherOut,
    }
  })
}

function buildAdapter(
  root: string,
  versions: Readonly<Record<string, readonly string[]>>,
  sources: Readonly<Record<string, string>>,
): Effect.Effect<readonly [string, JsonRecord], AppError> {
  return Effect.gen(function* () {
    const env = currentEnv()
    const overrides = Object.entries(env)
      .filter(([k, v]) => v && (BUILD_ENV_BLOCKLIST.has(k) || /^CARGO_TARGET_.+_RUSTFLAGS$/.test(k)))
      .map(([k]) => k)
      .sort()
    if (overrides.length > 0) {
      return yield* Effect.fail(new ScriptError({ message: `ambient build override env vars set: ${overrides.join(", ")}` }))
    }
    const cleanEnv: Record<string, string | undefined> = { RUSTUP_TOOLCHAIN: "1.100.0" }
    for (const k of Object.keys(env)) {
      if (k.startsWith("CARGO_PROFILE_")) cleanEnv[k] = undefined
    }
    const proc = yield* runCapture(BUILD_CMD, { cwd: root, env: cleanEnv })
    if (proc.exitCode !== 0) {
      return yield* Effect.fail(new ScriptError({ message: `locked adapter build failed in ${root} (${proc.exitCode})` }))
    }
    const messages: JsonRecord[] = []
    for (const line of proc.stdout.split(/\r?\n/)) {
      if (!line.trim()) continue
      const parsed = yield* Effect.try({
        try: () => JSON.parse(line) as unknown,
        catch: cause => new ScriptError({ message: `invalid Cargo JSON message: ${String(cause)}` }),
      })
      if (isRecord(parsed)) messages.push(parsed)
    }
    const last = messages[messages.length - 1]
    if (!last || last.reason !== "build-finished" || last.success !== true) {
      return yield* Effect.fail(new ScriptError({ message: `${root}: missing successful Cargo completion` }))
    }
    const artifacts = messages.filter(m => m.reason === "compiler-artifact")
    const manifest = resolve(root, "crates", ADAPTER, "Cargo.toml")
    const tests = artifacts.filter(m => {
      const target = isRecord(m.target) ? m.target : {}
      const profile = isRecord(m.profile) ? m.profile : {}
      const kinds = Array.isArray(target.kind) ? target.kind : []
      return (
        resolve(String(m.manifest_path ?? "")) === manifest &&
        kinds.length === 1 &&
        kinds[0] === "lib" &&
        profile.test === true &&
        typeof m.executable === "string" &&
        m.executable.length > 0
      )
    })
    if (tests.length !== 1) {
      return yield* Effect.fail(new ScriptError({ message: `${root}: expected one adapter library test executable` }))
    }
    const testArt = tests[0]!
    const packages: Record<string, string> = {}
    const dependencyProfiles: Record<string, unknown> = {}
    const dependencyFeatures: Record<string, readonly string[]> = {}
    for (const artifact of artifacts) {
      const target = isRecord(artifact.target) ? artifact.target : {}
      const profile = isRecord(artifact.profile) ? artifact.profile : {}
      const kinds = Array.isArray(target.kind) ? target.kind : []
      const name = String(target.name ?? "").replaceAll("_", "-")
      if (!(name in versions) || kinds.length !== 1 || kinds[0] !== "lib" || profile.test === true) {
        continue
      }
      const mPath = String(artifact.manifest_path ?? "")
      const mToml = yield* parseToml(yield* readFileText(mPath), mPath)
      const pkg = isRecord(mToml.package) ? mToml.package : {}
      if (pkg.name !== name) continue
      const pkgVer = String(pkg.version ?? "")
      if (!(versions[name] ?? []).includes(pkgVer)) {
        return yield* Effect.fail(
          new ScriptError({ message: `${root}: compiled unexpected ${name} ${pkgVer} (expected ${JSON.stringify(versions[name])})` }),
        )
      }
      const pkgId = String(artifact.package_id ?? "")
      const expectedSrc = sources[name] ?? CRATES_IO
      if (!pkgId.includes(expectedSrc)) {
        return yield* Effect.fail(
          new ScriptError({ message: `${root}: compiled ${name} package_id ${JSON.stringify(pkgId)} does not match locked source ${JSON.stringify(expectedSrc)}` }),
        )
      }
      if (packages[name] !== undefined && packages[name] !== pkgId) {
        return yield* Effect.fail(new ScriptError({ message: `${root}: ambiguous compiled dependency ${name}` }))
      }
      packages[name] = pkgId
      dependencyProfiles[name] = artifact.profile
      dependencyFeatures[name] = Array.isArray(artifact.features) ? artifact.features.map(String).sort() : []
    }
    const missing = Object.keys(versions).filter(k => !(k in packages)).sort()
    if (missing.length > 0) {
      return yield* Effect.fail(new ScriptError({ message: `${root}: missing compiled dependencies ${JSON.stringify(missing)}` }))
    }
    const resolvedExe = realpathSync(String(testArt.executable))
    return [
      resolvedExe,
      {
        command: [...BUILD_CMD],
        toolchain: "1.100.0",
        profile_overrides_removed: true,
        packages,
        dependency_profiles: dependencyProfiles,
        dependency_features: dependencyFeatures,
        profile: testArt.profile,
        features: Array.isArray(testArt.features) ? testArt.features.map(String).sort() : [],
        fresh: testArt.fresh,
      },
    ] as const
  })
}

function findCases(binary: string): Effect.Effect<readonly [readonly string[], readonly string[]], ScriptError> {
  return Effect.gen(function* () {
    const proc = yield* runCapture([binary, "--list"])
    if (proc.exitCode !== 0) {
      return yield* Effect.fail(new ScriptError({ message: `${binary} --list failed (${proc.exitCode}): ${proc.stderr.trim()}` }))
    }
    const lines = proc.stdout.split(/\r?\n/)
    const allTests = lines.filter(line => line.endsWith(": test")).map(line => line.slice(0, -": test".length))
    if (allTests.length !== new Set(allTests).size) {
      return yield* Effect.fail(new ScriptError({ message: `${binary}: duplicate test names in --list` }))
    }
    const benches = lines
      .filter(line => line.endsWith(": benchmark") && line.includes(BOUNDS_MODULE))
      .map(line => line.slice(0, -": benchmark".length))
      .sort()
    if (benches.length > 0) {
      return yield* Effect.fail(
        new ScriptError({ message: `${binary}: unexpected benchmarks matching ${JSON.stringify(BOUNDS_MODULE)}: ${JSON.stringify(benches)}` }),
      )
    }
    const matches = allTests.filter(name => name.includes(BOUNDS_MODULE)).sort()
    if (matches.length !== BOUNDS_TESTS.length || matches.some((m, i) => m !== BOUNDS_TESTS[i])) {
      return yield* Effect.fail(
        new ScriptError({ message: `${binary}: expected ${JSON.stringify(BOUNDS_TESTS)} in --list, found ${JSON.stringify(matches)}` }),
      )
    }
    return [matches, [...allTests].sort()] as const
  })
}

function runOnce(
  binary: string,
  root: string,
  timeoutSec: number,
  totalTests: number,
): Effect.Effect<Record<MetricName, number>, AppError> {
  return Effect.gen(function* () {
    if (osType() !== "Linux") {
      return yield* Effect.fail(new ScriptError({ message: "per-process peak RSS measurement requires Linux" }))
    }
    const command = [binary, BOUNDS_MODULE, "--test-threads=1", "--format=pretty", "--color=never"]
    const expectedFiltered = totalTests - BOUNDS_TESTS.length
    const summaryRe = new RegExp(
      `^test result: ok\\. ${BOUNDS_TESTS.length} passed; 0 failed; 0 ignored; 0 measured; (\\d+) filtered out; finished in [0-9]+(?:\\.[0-9]+)?s$`,
    )
    return yield* withTempDir("norn-df-pair-", tmpdir =>
      Effect.gen(function* () {
        const env: Record<string, string> = {}
        for (const [key, value] of Object.entries(currentEnv())) {
          if (!RUNTIME_ENV_SCRUB.has(key) && !key.startsWith("DATAFUSION_")) {
            env[key] = value
          }
        }
        env.LC_ALL = "C"
        env.RUST_BACKTRACE = "0"
        env.TMPDIR = tmpdir

        const startedNs = yield* Clock.currentTimeNanos
        const outcome = yield* Effect.tryPromise({
          try: () => {
            const sub = Bun.spawn(command, {
              cwd: root,
              env,
              stdin: "ignore",
              stdout: "pipe",
              stderr: "pipe",
              timeout: Math.ceil(timeoutSec * 1000),
            })
            return Promise.all([
              sub.exited,
              new Response(sub.stdout).text(),
              new Response(sub.stderr).text(),
            ]).then(([exitCode, stdoutText, stderrText]) => ({
              exitCode,
              stdoutText,
              stderrText,
              usage: sub.resourceUsage(),
              killed: sub.killed,
            }))
          },
          catch: cause => new ScriptError({ message: `${binary}: ${String(cause)}` }),
        })
        const elapsedSec = Number((yield* Clock.currentTimeNanos) - startedNs) / 1e9
        if (outcome.killed) {
          return yield* Effect.fail(new ScriptError({ message: `${binary} timed out after ${timeoutSec}s` }))
        }
        const usage = outcome.usage
        if (!usage) {
          return yield* Effect.fail(new ScriptError({ message: `${binary}: missing child resourceUsage()` }))
        }
        const stdoutLines = outcome.stdoutText.split(/\r?\n/)
        const runningLines = stdoutLines.filter(line => /^running \d+ tests?$/.test(line))
        const tests = [...outcome.stdoutText.matchAll(/^test (.+?) \.\.\. (.+)$/gm)]
          .map(m => `${m[1] ?? ""}\0${m[2] ?? ""}`)
          .sort()
        const expectedTests = BOUNDS_TESTS.map(c => `${c}\0ok`)
        const results = stdoutLines.filter(line => line.startsWith("test result:"))
        const summaryMatch = results.length === 1 ? summaryRe.exec(results[0]!) : null

        const testsMatch =
          tests.length === expectedTests.length && tests.every((t, i) => t === expectedTests[i])
        if (
          outcome.exitCode !== 0 ||
          runningLines.length !== 1 ||
          runningLines[0] !== `running ${BOUNDS_TESTS.length} tests` ||
          !testsMatch ||
          !summaryMatch ||
          Number(summaryMatch[1]) !== expectedFiltered
        ) {
          return yield* Effect.fail(
            new ScriptError({
              message:
                `${binary} did not pass exactly ${JSON.stringify(BOUNDS_TESTS)} with ${expectedFiltered} filtered out ` +
                `(exit ${outcome.exitCode}); stdout:\n${outcome.stdoutText.slice(-2000)}\nstderr:\n${outcome.stderrText.slice(-2000)}`,
            }),
          )
        }
        return {
          wall_sec: elapsedSec,
          peak_rss_kib: usage.maxRSS / 1024,
          user_cpu_sec: Number(usage.cpuTime.user) / 1e6,
          system_cpu_sec: Number(usage.cpuTime.system) / 1e6,
        }
      }),
    )
  })
}

function adapterInputs(
  root: string,
): Effect.Effect<readonly [string, JsonRecord, Record<string, string>], AppError> {
  return Effect.gen(function* () {
    const adapterDir = join(root, "crates", ADAPTER)
    const manifestPath = join(adapterDir, "Cargo.toml")
    const manifest = yield* parseToml(yield* readFileText(manifestPath), manifestPath)
    const deps = isRecord(manifest.dependencies) ? manifest.dependencies : {}
    const reqs: Record<string, string> = {}
    for (const name of ["datafusion", "parquet"] as const) {
      const dependency = deps[name]
      const version = isRecord(dependency) ? dependency.version : undefined
      if (isRecord(dependency)) {
        delete dependency.version
      }
      if (typeof version !== "string" || !/^=\d+\.\d+\.\d+$/.test(version.trim())) {
        return yield* Effect.fail(new ScriptError({ message: `${root}: expected an exact direct ${name} pin (=X.Y.Z)` }))
      }
      reqs[name] = version.trim()
    }
    const files = [...walkFilesRecursive(join(adapterDir, "src"))]
    const buildRs = join(adapterDir, "build.rs")
    if (existsSync(buildRs)) files.push(buildRs)
    if (files.length === 0) {
      return yield* Effect.fail(new ScriptError({ message: `${adapterDir}: no adapter sources` }))
    }
    const inputs: Record<string, string> = {}
    for (const file of files) {
      inputs[relative(adapterDir, file).replaceAll("\\", "/")] = yield* sha256File(file)
    }
    const digest = sha256Bytes(JSON.stringify(Object.fromEntries(Object.entries(inputs).sort())))
    return [digest, manifest, reqs] as const
  })
}

function workspaceInputs(root: string, workspaceCrates: readonly string[]): Effect.Effect<string, AppError> {
  return Effect.gen(function* () {
    const rootManifest = join(root, "Cargo.toml")
    const rootToml = yield* parseToml(yield* readFileText(rootManifest), rootManifest)
    const inputs: Record<string, string> = {}
    for (const rel of WORKSPACE_CONFIGS) {
      const p = join(root, rel)
      if (existsSync(p)) inputs[rel] = yield* sha256File(p)
    }
    const ws = isRecord(rootToml.workspace) ? rootToml.workspace : {}
    const members = Array.isArray(ws.members) ? ws.members.map(String) : []
    const memberMap = new Map<string, string>()
    for (const member of members) {
      const memberPath = join(root, member)
      const memberToml = yield* parseToml(yield* readFileText(join(memberPath, "Cargo.toml")), join(memberPath, "Cargo.toml"))
      const pkg = isRecord(memberToml.package) ? memberToml.package : {}
      memberMap.set(String(pkg.name ?? ""), memberPath)
    }
    for (const crate of [...workspaceCrates].sort()) {
      const crateDir = memberMap.get(crate)
      if (!crateDir) {
        return yield* Effect.fail(new ScriptError({ message: `${root}: local dependency ${crate} is not a workspace member` }))
      }
      const files: string[] = [join(crateDir, "Cargo.toml")]
      if (crate === "norn-expr") {
        for (const rel of ["2025b", "2026c"]) {
          files.push(join(crateDir, "data/tzdb", `${rel}.tzdb`))
        }
      }
      if (existsSync(join(crateDir, "build.rs"))) files.push(join(crateDir, "build.rs"))
      const srcDir = join(crateDir, "src")
      if (statSync(srcDir, { throwIfNoEntry: false })?.isDirectory()) {
        files.push(...walkFilesRecursive(srcDir))
      }
      for (const file of files.sort()) {
        inputs[relative(root, file).replaceAll("\\", "/")] = yield* sha256File(file)
      }
    }
    return sha256Bytes(JSON.stringify(Object.fromEntries(Object.entries(inputs).sort())))
  })
}

function median(values: readonly number[]): number {
  const sorted = [...values].sort((a, b) => a - b)
  const mid = Math.floor(sorted.length / 2)
  return sorted.length % 2 === 1 ? sorted[mid]! : (sorted[mid - 1]! + sorted[mid]!) / 2
}

interface DatafusionPairArgs {
  readonly build: boolean
  readonly baselineRoot: string
  readonly candidateRoot: string
  readonly baselineBinary?: string
  readonly candidateBinary?: string
  readonly warmups: number
  readonly runs: number
  readonly timeout: number
  readonly out?: string
}

function measureDatafusion(args: DatafusionPairArgs): Effect.Effect<JsonRecord, AppError> {
  return Effect.gen(function* () {
    if (args.out !== undefined) {
      if (existsSync(args.out)) {
        return yield* Effect.fail(new ScriptError({ message: `output path already exists: ${args.out}` }))
      }
      if (!statSync(dirname(args.out), { throwIfNoEntry: false })?.isDirectory()) {
        return yield* Effect.fail(new ScriptError({ message: `output directory does not exist: ${dirname(args.out)}` }))
      }
    }
    const pins = new Map<string, string>()
    const variants: Record<string, JsonRecord> = {}
    const graphs: Record<string, LockGraphResult> = {}
    const manifests: JsonRecord[] = []
    const listedSuites: Record<string, readonly string[]> = {}

    for (const key of ["baseline", "candidate"] as const) {
      const rawRoot = key === "baseline" ? args.baselineRoot : args.candidateRoot
      const root = yield* Effect.try({
        try: () => realpathSync(rawRoot),
        catch: cause => new ScriptError({ message: `${rawRoot}: ${String(cause)}` }),
      })
      const source = join(root, "crates/norn-olap-datafusion/src/datafusion/tests_bounds.rs")
      const lock = join(root, "Cargo.lock")
      const manifest = join(root, "crates", ADAPTER, "Cargo.toml")
      for (const p of [source, lock, manifest]) {
        pins.set(p, yield* sha256File(p))
      }
      const graph = yield* lockGraph(root)
      const [adapterDigest, settings, reqs] = yield* adapterInputs(root)
      for (const [name, req] of Object.entries(reqs)) {
        const lockVer = graph.versions[name]?.[0] ?? ""
        if (req.replace(/^=/, "") !== lockVer) {
          return yield* Effect.fail(
            new ScriptError({ message: `${root}: manifest pin ${name} ${JSON.stringify(req)} disagrees with Cargo.lock ${JSON.stringify(lockVer)}` }),
          )
        }
      }
      const expectedMajor = key === "baseline" ? "55" : "56"
      const actualMajor = (graph.versions.datafusion?.[0] ?? "").split(".")[0]
      if (actualMajor !== expectedMajor) {
        return yield* Effect.fail(new ScriptError({ message: `${key} must use DataFusion ${expectedMajor}.x` }))
      }
      const wsDigest = yield* workspaceInputs(root, graph.workspace_crates)
      graphs[key] = graph
      manifests.push(settings)
      variants[key] = {
        adapter_source_sha256: adapterDigest,
        workspace_inputs_sha256: wsDigest,
        workspace_crates: graph.workspace_crates,
        root,
        adapter_manifest_sha256: pins.get(manifest),
        test_source_sha256: pins.get(source),
        cargo_lock_sha256: pins.get(lock),
        versions: graph.versions,
        family_checksums: graph.checksums,
        datafusion_crates: graph.datafusion_crates,
        sibling_engines: graph.sibling_engines,
        runs: [] as JsonRecord[],
      }
    }

    const base = variants.baseline!
    const candidate = variants.candidate!
    if (base.root === candidate.root) {
      return yield* Effect.fail(new ScriptError({ message: "baseline and candidate roots must be distinct" }))
    }
    if (base.test_source_sha256 !== candidate.test_source_sha256) {
      return yield* Effect.fail(new ScriptError({ message: "paired runs require identical tests_bounds.rs source" }))
    }
    if (base.adapter_source_sha256 !== candidate.adapter_source_sha256) {
      return yield* Effect.fail(new ScriptError({ message: "paired runs require identical adapter sources" }))
    }
    if (stringifySorted(manifests[0]) !== stringifySorted(manifests[1])) {
      return yield* Effect.fail(new ScriptError({ message: "adapter manifests differ outside DataFusion and Parquet versions" }))
    }
    if (base.workspace_inputs_sha256 !== candidate.workspace_inputs_sha256) {
      return yield* Effect.fail(new ScriptError({ message: "workspace build config or reachable workspace crates differ between roots" }))
    }
    if (stringifySorted(base.sibling_engines) !== stringifySorted(candidate.sibling_engines)) {
      return yield* Effect.fail(new ScriptError({ message: "sibling engine pins differ between roots; qualify engines independently" }))
    }

    for (const key of ["baseline", "candidate"] as const) {
      const variant = variants[key]!
      const graph = graphs[key]!
      let binary: string
      if (args.build) {
        const [builtBin, buildMeta] = yield* buildAdapter(String(variant.root), graph.versions, graph.sources)
        binary = builtBin
        variant.build = buildMeta
      } else {
        const rawBin = key === "baseline" ? args.baselineBinary! : args.candidateBinary!
        binary = yield* Effect.try({
          try: () => realpathSync(rawBin),
          catch: cause => new ScriptError({ message: `${rawBin}: ${String(cause)}` }),
        })
      }
      if (pins.has(binary)) {
        return yield* Effect.fail(new ScriptError({ message: `${binary} reused across pins` }))
      }
      const binSha = yield* sha256File(binary)
      pins.set(binary, binSha)
      const [boundsTests, allTests] = yield* findCases(binary)
      listedSuites[key] = allTests
      variant.binary = binary
      variant.binary_sha256 = binSha
      variant.tests = boundsTests
      variant.listed_test_count = allTests.length
    }

    if (stringifySorted(listedSuites.baseline) !== stringifySorted(listedSuites.candidate)) {
      return yield* Effect.fail(new ScriptError({ message: "paired binaries list different library test inventories" }))
    }

    let featureChanges: JsonRecord | null = null
    if (args.build) {
      const baseBuild = base.build as JsonRecord
      const candBuild = candidate.build as JsonRecord
      const left = baseBuild.dependency_features as Record<string, unknown>
      const right = candBuild.dependency_features as Record<string, unknown>
      featureChanges = {}
      for (const name of [...new Set([...Object.keys(left), ...Object.keys(right)])].sort()) {
        if (stringifySorted(left[name]) !== stringifySorted(right[name])) {
          featureChanges[name] = { baseline: left[name] ?? null, candidate: right[name] ?? null }
        }
      }
      for (const field of ["profile", "features", "dependency_profiles"] as const) {
        if (stringifySorted(baseBuild[field]) !== stringifySorted(candBuild[field])) {
          return yield* Effect.fail(new ScriptError({ message: `adapter build ${field} differs between pins` }))
        }
      }
    }
    if (base.binary_sha256 === candidate.binary_sha256) {
      return yield* Effect.fail(new ScriptError({ message: "the two binaries are byte-identical" }))
    }

    for (let index = -args.warmups; index < args.runs; index++) {
      const pair = index % 2 === 0 ? [base, candidate] : [candidate, base]
      for (let position = 0; position < pair.length; position++) {
        const variant = pair[position]!
        const sample = yield* runOnce(
          String(variant.binary),
          String(variant.root),
          args.timeout,
          Number(variant.listed_test_count),
        )
        if (index >= 0) {
          const runsArr = variant.runs as JsonRecord[]
          runsArr.push({
            ...sample,
            round: index,
            order: position === 0 ? "first" : "second",
          })
        }
      }
    }

    for (const [path, digest] of pins) {
      if ((yield* sha256File(path)) !== digest) {
        return yield* Effect.fail(new ScriptError({ message: `${path} changed during measurement` }))
      }
    }
    for (const variant of [base, candidate]) {
      const root = String(variant.root)
      const [adapterDigest] = yield* adapterInputs(root)
      if (adapterDigest !== variant.adapter_source_sha256) {
        return yield* Effect.fail(new ScriptError({ message: `${root}: adapter sources changed during measurement` }))
      }
      const wsDigest = yield* workspaceInputs(root, variant.workspace_crates as readonly string[])
      if (wsDigest !== variant.workspace_inputs_sha256) {
        return yield* Effect.fail(new ScriptError({ message: `${root}: workspace build config or dependency crates changed during measurement` }))
      }
    }

    const baseOther = graphs.baseline!.other_direct_deps
    const candOther = graphs.candidate!.other_direct_deps
    const nonFamilyChanges: JsonRecord = {}
    for (const name of [...new Set([...Object.keys(baseOther), ...Object.keys(candOther)])].sort()) {
      const bVal = baseOther[name] ?? []
      const cVal = candOther[name] ?? []
      if (stringifySorted(bVal) !== stringifySorted(cVal)) {
        nonFamilyChanges[name] = { baseline: bVal, candidate: cVal }
      }
    }

    const ratios: Record<string, number | null> = {}
    const pairedRatios: Record<string, JsonRecord | null> = {}
    for (const metric of METRICS) {
      for (const variant of [base, candidate]) {
        const runsArr = variant.runs as readonly JsonRecord[]
        const values = runsArr.map(row => Number(row[metric]))
        const med = median(values)
        const mediansObj = (variant.medians as JsonRecord | undefined) ?? {}
        mediansObj[metric] = med
        variant.medians = mediansObj
        const spreadObj = (variant.spread as JsonRecord | undefined) ?? {}
        spreadObj[metric] = { min: Math.min(...values), median: med, max: Math.max(...values) }
        variant.spread = spreadObj
      }
      const baseMed = Number((base.medians as JsonRecord)[metric])
      const candMed = Number((candidate.medians as JsonRecord)[metric])
      ratios[metric] = baseMed ? candMed / baseMed : null
      const baseRuns = base.runs as readonly JsonRecord[]
      const candRuns = candidate.runs as readonly JsonRecord[]
      const roundRatios: number[] = []
      for (let i = 0; i < args.runs; i++) {
        const denom = Number(baseRuns[i]![metric])
        if (denom) roundRatios.push(Number(candRuns[i]![metric]) / denom)
      }
      pairedRatios[metric] =
        roundRatios.length === args.runs
          ? { min: Math.min(...roundRatios), median: median(roundRatios), max: Math.max(...roundRatios) }
          : null
    }

    return {
      schema: "norn.datafusion-paired-measurement/v3",
      evidence: "sampled",
      host: { system: osType(), release: osRelease(), machine: machine() },
      warmups_per_pin: args.warmups,
      measured_runs_per_pin: args.runs,
      variants,
      non_family_dependency_changes: nonFamilyChanges,
      dependency_feature_changes: featureChanges,
      datafusion_majors: { baseline: 55, candidate: 56 },
      candidate_over_baseline_median: ratios,
      paired_round_ratios: pairedRatios,
      limits: [
        args.build
          ? "Cargo artifact selection permits cache reuse and does not attest reproducible builds."
          : "Prebuilt binaries have no checked build provenance.",
        "Wall time and Linux wait4 peak RSS cover process startup and the full bounds module together.",
        "Adapter sources, workspace build config, reachable workspace crates and sibling engines are paired; other third-party transitive dependencies may still differ.",
        "Dependency feature differences can affect timings. Prebuilt feature parity is unknown.",
        "Host contention, clock speed and thermal state are uncontrolled.",
      ],
    }
  })
}

function parseDatafusionPairArgs(argv: readonly string[]): Effect.Effect<DatafusionPairArgs, ScriptError> {
  return Effect.suspend(() => {
    let build = false
    let baselineRoot: string | undefined
    let candidateRoot: string | undefined
    let baselineBinary: string | undefined
    let candidateBinary: string | undefined
    let warmups = 2
    let runs = 7
    let timeout = 180
    let out: string | undefined
    for (let i = 0; i < argv.length; i++) {
      const arg = argv[i]!
      if (arg === "-h" || arg === "--help") {
        return Effect.fail(
          new ScriptError({
            message:
              "usage: run-all.ts datafusion-pair [--build] --baseline-root DIR --candidate-root DIR [--baseline-binary BIN --candidate-binary BIN] [--warmups N] [--runs N] [--timeout SEC] [--out PATH]",
            exitCode: 0,
          }),
        )
      } else if (arg === "--build") {
        build = true
      } else if (arg === "--baseline-root") {
        baselineRoot = argv[++i]
      } else if (arg === "--candidate-root") {
        candidateRoot = argv[++i]
      } else if (arg === "--baseline-binary") {
        baselineBinary = argv[++i]
      } else if (arg === "--candidate-binary") {
        candidateBinary = argv[++i]
      } else if (arg === "--warmups") {
        warmups = Number.parseInt(argv[++i] ?? "", 10)
      } else if (arg === "--runs") {
        runs = Number.parseInt(argv[++i] ?? "", 10)
      } else if (arg === "--timeout") {
        timeout = Number.parseFloat(argv[++i] ?? "")
      } else if (arg === "--out") {
        out = argv[++i]
      } else {
        return Effect.fail(new ScriptError({ message: `unexpected argument: ${arg}`, exitCode: 2 }))
      }
    }
    if (!baselineRoot || !candidateRoot) {
      return Effect.fail(new ScriptError({ message: "--baseline-root and --candidate-root are required", exitCode: 2 }))
    }
    if (build && (baselineBinary || candidateBinary)) {
      return Effect.fail(new ScriptError({ message: "--build cannot use externally selected binaries", exitCode: 2 }))
    }
    if (!build && !(baselineBinary && candidateBinary)) {
      return Effect.fail(new ScriptError({ message: "supply --build or both prebuilt binaries", exitCode: 2 }))
    }
    if (!Number.isInteger(warmups) || warmups < 1 || !Number.isInteger(runs) || runs < 3 || !Number.isFinite(timeout) || timeout <= 0) {
      return Effect.fail(
        new ScriptError({ message: "require at least one warmup, three measured runs, and a positive timeout", exitCode: 2 }),
      )
    }
    return Effect.succeed({
      build,
      baselineRoot,
      candidateRoot,
      ...(baselineBinary !== undefined ? { baselineBinary } : {}),
      ...(candidateBinary !== undefined ? { candidateBinary } : {}),
      warmups,
      runs,
      timeout,
      ...(out !== undefined ? { out } : {}),
    })
  })
}

function runDatafusionPair(argv: readonly string[]): Effect.Effect<number, AppError> {
  return Effect.gen(function* () {
    const args = yield* parseDatafusionPairArgs(argv)
    const measured = yield* measureDatafusion(args).pipe(
      Effect.mapError(err =>
        new ScriptError({
          message: `measurement refused: ${err._tag === "ScriptError" || err._tag === "IoError" ? err.message : String(err)}`,
          exitCode: 2,
        }),
      ),
    )
    const encoded = stringifySorted(measured)
    if (args.out !== undefined) {
      yield* writeFileText(args.out, `${encoded}\n`)
    }
    yield* writeLine(encoded)
    return 0
  })
}

const main = Effect.gen(function* () {
  const argv = currentProcess().argv.slice(2)
  if (argv[0] === "datafusion-pair") {
    return yield* runDatafusionPair(argv.slice(1))
  }

  let outPath: string | undefined
  let pillarsRaw = "1,2,3,4,5"
  for (let i = 0; i < argv.length; i++) {
    const arg = argv[i]!
    if (arg === "-h" || arg === "--help") {
      yield* writeErrLine(
        "usage: run-all.ts [--out PATH] [--pillars 1,2,3,4,5]\nFor the independent adapter comparison use run-all.ts datafusion-pair --help.",
      )
      return 0
    } else if (arg === "--out") {
      outPath = argv[++i]
    } else if (arg.startsWith("--out=")) {
      outPath = arg.slice("--out=".length)
    } else if (arg === "--pillars") {
      pillarsRaw = argv[++i] ?? ""
    } else if (arg.startsWith("--pillars=")) {
      pillarsRaw = arg.slice("--pillars=".length)
    } else {
      return yield* Effect.fail(new ScriptError({ message: `unexpected argument: ${arg}`, exitCode: 2 }))
    }
  }

  const selected = new Set<number>()
  for (const tok of pillarsRaw.split(",")) {
    const trimmed = tok.trim()
    if (!trimmed) continue
    const num = Number.parseInt(trimmed, 10)
    if (!Number.isInteger(num) || String(num) !== trimmed) {
      return yield* Effect.fail(new ScriptError({ message: `invalid pillar number: ${trimmed}`, exitCode: 2 }))
    }
    selected.add(num)
  }
  const unknown = [...selected].filter(p => !REQUIRED_PILLARS.has(p)).sort((a, b) => a - b)
  if (unknown.length > 0 || selected.size === 0) {
    return yield* Effect.fail(
      new ScriptError({
        message: `--pillars must name pillars from [1, 2, 3, 4, 5], got ${JSON.stringify(unknown)}`,
        exitCode: 2,
      }),
    )
  }

  const tools = yield* discoverTools()
  const runners = [
    [1, runPillar1],
    [2, runPillar2],
    [3, runPillar3],
    [4, runPillar4],
    [5, runPillar5],
  ] as const

  const suiteStart = yield* Clock.currentTimeMillis
  const results: JsonRecord[] = []
  const allBugs: JsonRecord[] = []

  for (const [num, fn] of runners) {
    if (!selected.has(num)) continue
    const t0 = yield* Clock.currentTimeMillis
    const res = yield* fn(tools)
    const durationSec = Math.round(((yield* Clock.currentTimeMillis) - t0) / 1000 * 1000) / 1000
    results.push({ ...res, duration_sec: durationSec })
    if (Array.isArray(res.bugs)) {
      for (const bug of res.bugs) {
        if (isRecord(bug)) allBugs.push(bug)
      }
    }
  }

  const summary: JsonRecord = {
    schema: "norn.empirical-benchmark-summary/v1",
    seed: SEED,
    ...verdict(selected, results, allBugs),
    total_duration_sec: Math.round(((yield* Clock.currentTimeMillis) - suiteStart) / 1000 * 1000) / 1000,
    bugs_discovered: allBugs,
    pillars: results,
  }

  const encoded = stringifySorted(summary)
  if (outPath !== undefined) {
    yield* writeFileText(outPath, `${encoded}\n`)
  }
  yield* writeLine(encoded)
  return summary.all_passed === true ? 0 : 1
})

if (import.meta.main) {
  await Effect.runPromise(runMain(main))
}
