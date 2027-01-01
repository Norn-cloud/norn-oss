import { createHash } from "node:crypto"
import { join, resolve } from "node:path"
import {
  type AppError,
  Effect,
  ScriptError,
  currentProcess,
  existsSync,
  lstatSync,
  mkdirSync,
  readFileSync,
  rmSync,
  runChecked,
  runMain,
  writeFileSync,
  writeLine,
} from "./lib/runtime.ts"
import { crateClosure, crates } from "./moon-crates.ts"

export const CONTROLS_KEY_VERSION = "norn-runtime-controls-key/v1"
export const CONTROLS_WORKFLOW = ".github/workflows/ci.yml"
export const CONTROLS_JOB = "runtime_controls"
export const MAX_CONTROLS_ENTRIES = 6
export const MAX_CONTROLS_UNCOMPRESSED_BYTES = 4 * 1024 * 1024

const POLICY = "crates/norn-checker/src/proof_policy.json"
export const SHARED_INPUTS: readonly string[] = [
  ".cargo",
  "Cargo.lock",
  "Cargo.toml",
  POLICY,
  "scripts/ci/install-mbx.ts",
  "scripts/ci/lib/runtime.ts",
  "scripts/ci/main-artifacts.ts",
  "scripts/ci/moon-crates.ts",
  "scripts/ci/runtime-controls.ts",
  "tools/norn-ts/bun.lock",
  "tools/norn-ts/src/environment.ts",
  "tools/norn-ts/src/file-system.ts",
  "tools/norn-ts/src/runtime-process.ts",
  "tools/norn-ts/src/script-runtime.ts",
  "verification/engine/controls.py",
  "verification/engine/formal-controls.json",
  "verification/engine/report.py",
  "verification/engine/runtime-faults.json",
]
const CELL_FIXTURES: readonly string[] = [
  "crates/norn-api/tests/fixtures/v2_confidential_treasury.json",
  "fixtures/ir",
  "fixtures/law-ir",
  "fixtures/v2_conformance",
  "registry/core",
  "registry/packs",
  "tools/norn-ts/generated/diagnostics.json",
  "verification/kernel-v2/drivers",
]

interface SuiteSpec {
  readonly report: string
  readonly section: string
  readonly roots: readonly string[]
  readonly extra: readonly string[]
}

export const CONTROL_SUITES = {
  "engine-runtime": {
    report: "runtime-controls.json",
    section: "runtime",
    roots: ["norn-api", "norn-cell", "norn-tests-core"],
    extra: [
      ...CELL_FIXTURES,
      "fixtures/demo/explorer/three-systems.definitions.json",
      "fixtures/demo/scrap-yield-k1.csv",
      "verification/assurance/treasury-release.json",
    ],
  },
  "match-runtime": {
    report: "match-runtime-controls.json",
    section: "match_runtime",
    roots: ["norn-ir", "norn-match"],
    extra: [],
  },
  "batch-runtime": {
    report: "batch-runtime-controls.json",
    section: "batch_runtime",
    roots: ["norn-cell"],
    extra: CELL_FIXTURES,
  },
  "evolution-engine-runtime": {
    report: "evolution-engine-runtime-controls.json",
    section: "evolution_engine_runtime",
    roots: ["norn-cell", "norn-kernel"],
    extra: CELL_FIXTURES,
  },
  "evolution-cli-runtime": {
    report: "evolution-cli-runtime-controls.json",
    section: "evolution_cli_runtime",
    roots: ["norn-pack-lock"],
    extra: [],
  },
} as const satisfies Readonly<Record<string, SuiteSpec>>

export type ControlSuite = keyof typeof CONTROL_SUITES
export const CONTROL_SUITE_NAMES = Object.keys(CONTROL_SUITES) as readonly ControlSuite[]

export interface ControlInputs {
  readonly schema: 1
  readonly suite: ControlSuite
  readonly key: string
  readonly files: Readonly<Record<string, string>>
}

const SHA64_PATTERN = /^[0-9a-f]{64}$/

const fail = (message: string): Effect.Effect<never, ScriptError> =>
  Effect.fail(new ScriptError({ message, exitCode: 1 }))

const attempt = <A>(work: () => A): Effect.Effect<A, ScriptError> =>
  Effect.try({
    try: work,
    catch: cause => new ScriptError({ message: cause instanceof Error ? cause.message : String(cause), exitCode: 1 }),
  })

const sha256 = (data: Uint8Array | string) => createHash("sha256").update(data).digest("hex")

const isRecord = (value: unknown): value is Record<string, unknown> =>
  typeof value === "object" && value !== null && !Array.isArray(value)

const parseJson = (data: Uint8Array): Effect.Effect<unknown, ScriptError> =>
  attempt(() => JSON.parse(new TextDecoder("utf-8", { fatal: true }).decode(data)) as unknown)

export function workflowJob(source: string, job: string): string | undefined {
  const lines = source.split("\n")
  const starts = lines.flatMap((line, at) => (line === `  ${job}:` ? [at] : []))
  if (starts.length !== 1) return undefined
  const start = starts[0]!
  const length = lines.slice(start + 1).findIndex(line => /^ {0,2}\S/.test(line))
  return lines.slice(start, length < 0 ? undefined : start + 1 + length).join("\n").trimEnd()
}

function trackedFiles(root: string, paths: readonly string[]): Effect.Effect<readonly string[], AppError> {
  return Effect.gen(function* () {
    const listed = yield* runChecked(["git", "ls-files", "--stage", "-z", "--", ...paths], { cwd: root })
    const files: string[] = []
    for (const line of listed.stdout.split("\0")) {
      if (line === "") continue
      const match = /^(\d{6}) [0-9a-f]{40,64} (\d)\t(.+)$/s.exec(line)
      if (!match || match[2] !== "0" || (match[1] !== "100644" && match[1] !== "100755")) {
        return yield* fail(`Runtime control input is not a regular tracked file: ${line}`)
      }
      files.push(match[3]!)
    }
    for (const path of paths) {
      if (!files.some(file => file === path || file.startsWith(`${path}/`))) {
        return yield* fail(`Missing runtime control input: ${path}`)
      }
    }
    return [...new Set(files)].sort()
  })
}

export function controlInputs(options: {
  readonly root: string
  readonly suite: ControlSuite
  readonly os: string
  readonly arch: string
  readonly toolchain: string
}): Effect.Effect<ControlInputs, AppError> {
  return Effect.gen(function* () {
    const root = resolve(options.root)
    const identity = [options.os, options.arch, options.toolchain]
    if (identity.some(value => !value || /[\s\0/]/.test(value))) {
      return yield* fail("Invalid platform value for runtime control keys")
    }
    const graph = yield* crates(root).pipe(Effect.mapError(error => new ScriptError({ message: error.message, exitCode: 1 })))
    const spec: SuiteSpec = CONTROL_SUITES[options.suite]
    const absent = spec.roots.filter(name => !graph.has(name))
    if (absent.length > 0) return yield* fail(`Missing runtime control crate: ${absent.join(", ")}`)
    const folders = crateClosure(graph, spec.roots, true).map(name => graph.get(name)![0])
    const manifests = [...graph.values()].map(([folder]) => `${folder}/Cargo.toml`)
    const paths = yield* trackedFiles(root, [...new Set([...SHARED_INPUTS, ...spec.extra, ...manifests, ...folders])].sort())
    const job = workflowJob(yield* attempt(() => readFileSync(join(root, CONTROLS_WORKFLOW), "utf8")), CONTROLS_JOB)
    if (job === undefined) return yield* fail(`Missing ${CONTROLS_JOB} job in ${CONTROLS_WORKFLOW}`)

    const hash = createHash("sha256")
    for (const value of [CONTROLS_KEY_VERSION, options.suite, ...identity, String(Buffer.byteLength(job)), job]) {
      hash.update(value).update("\0")
    }
    const files: Record<string, string> = {}
    for (const path of paths) {
      const full = join(root, path)
      const content = yield* attempt(() => (lstatSync(full).isFile() ? readFileSync(full) : undefined))
      if (content === undefined) return yield* fail(`Runtime control input is not a regular file: ${path}`)
      files[path] = sha256(content)
      hash.update("F\0").update(path).update("\0").update(String(content.length)).update("\0").update(content).update("\0")
    }
    return { schema: 1, suite: options.suite, key: hash.digest("hex"), files }
  })
}

export function readControlInputs(dir: string, suite: ControlSuite): Effect.Effect<ControlInputs, ScriptError> {
  return Effect.gen(function* () {
    const value = yield* parseJson(yield* attempt(() => readFileSync(join(resolve(dir), `${suite}.json`))))
    if (
      !isRecord(value) || value.schema !== 1 || value.suite !== suite ||
      typeof value.key !== "string" || !SHA64_PATTERN.test(value.key) ||
      !isRecord(value.files) || !Object.values(value.files).every(item => typeof item === "string" && SHA64_PATTERN.test(item))
    ) {
      return yield* fail(`Invalid runtime control inputs for ${suite}`)
    }
    return value as unknown as ControlInputs
  })
}

export function checkControlReport(
  suite: ControlSuite,
  inputs: ControlInputs,
  data: Uint8Array,
): Effect.Effect<void, ScriptError> {
  return Effect.gen(function* () {
    const { section } = CONTROL_SUITES[suite]
    const report = yield* parseJson(data)
    if (!isRecord(report) || Object.keys(report).sort().join() !== ["policy_sha256", "scope", section].sort().join()) {
      return yield* fail(`Unexpected ${suite} report fields`)
    }
    if (report.policy_sha256 !== inputs.files[POLICY]) return yield* fail(`Stale proof policy in the ${suite} report`)
    const body = report[section]
    if (!isRecord(body) || !isRecord(body.rejected_mutants) || Object.keys(body.rejected_mutants).length === 0) {
      return yield* fail(`The ${suite} report rejected no mutants`)
    }
    const recorded = isRecord(body.inputs_sha256) ? body.inputs_sha256 : body.inputs
    if (!isRecord(recorded) || Object.keys(recorded).length === 0) return yield* fail(`The ${suite} report names no inputs`)
    for (const [path, digest] of Object.entries(recorded)) {
      const tracked = suite === "match-runtime" && !path.includes("/")
        ? `crates/norn-match/src/${path}`
        : suite === "match-runtime" ? `crates/norn-match/${path}` : path
      if (inputs.files[tracked] !== digest) return yield* fail(`Stale input ${path} in the ${suite} report`)
    }
  })
}

export function stageControls(options: {
  readonly inputs: string
  readonly reports: string
  readonly outDir: string
}): Effect.Effect<void, ScriptError> {
  return Effect.gen(function* () {
    const suites: Record<string, { readonly key: string; readonly sha256: string }> = {}
    const staged = new Map<string, Uint8Array>()
    for (const suite of CONTROL_SUITE_NAMES) {
      const { report } = CONTROL_SUITES[suite]
      const inputs = yield* readControlInputs(options.inputs, suite)
      const data = yield* attempt(() => readFileSync(join(resolve(options.reports), report)))
      yield* checkControlReport(suite, inputs, data)
      suites[suite] = { key: inputs.key, sha256: sha256(data) }
      staged.set(report, data)
    }
    staged.set("manifest.json", new TextEncoder().encode(`${JSON.stringify({ schema: 1, suites })}\n`))
    const outDir = resolve(options.outDir)
    yield* attempt(() => {
      rmSync(outDir, { recursive: true, force: true })
      mkdirSync(outDir, { recursive: true })
      for (const [name, data] of staged) writeFileSync(join(outDir, name), data)
    })
  })
}

export function commitControls(
  entries: readonly { readonly name: string; readonly data: Uint8Array }[],
  inputsDir: string,
  destDir: string,
): Effect.Effect<readonly ControlSuite[], ScriptError> {
  return Effect.gen(function* () {
    const files = new Map(entries.map(entry => [entry.name, entry.data]))
    const expected = ["manifest.json", ...CONTROL_SUITE_NAMES.map(suite => CONTROL_SUITES[suite].report)].sort()
    if (entries.length !== files.size || [...files.keys()].sort().join() !== expected.join()) {
      return yield* fail("Runtime controls archive has unexpected files")
    }
    const manifest = yield* parseJson(files.get("manifest.json")!)
    if (
      !isRecord(manifest) || manifest.schema !== 1 || !isRecord(manifest.suites) ||
      Object.keys(manifest.suites).sort().join() !== [...CONTROL_SUITE_NAMES].sort().join()
    ) {
      return yield* fail("Unsupported runtime controls manifest")
    }
    const reused: ControlSuite[] = []
    for (const suite of CONTROL_SUITE_NAMES) {
      const entry = manifest.suites[suite]
      const data = files.get(CONTROL_SUITES[suite].report)!
      if (!isRecord(entry) || typeof entry.key !== "string" || entry.sha256 !== sha256(data)) {
        return yield* fail(`The ${suite} report does not match its manifest`)
      }
      const inputs = yield* readControlInputs(inputsDir, suite)
      if (entry.key !== inputs.key) continue
      yield* checkControlReport(suite, inputs, data)
      reused.push(suite)
    }
    if (reused.length === 0) return yield* fail("No runtime control key matches current sources")
    const dest = resolve(destDir)
    if (existsSync(dest)) return yield* fail(`Runtime controls destination already exists: ${destDir}`)
    yield* attempt(() => {
      mkdirSync(dest, { recursive: true })
      for (const suite of reused) {
        const { report } = CONTROL_SUITES[suite]
        writeFileSync(join(dest, report), files.get(report)!)
      }
    })
    return reused
  })
}

export function runRuntimeControls(argv: readonly string[]): Effect.Effect<number, AppError> {
  return Effect.gen(function* () {
    const [command, ...args] = argv
    const names = command === "keys"
      ? ["root", "os", "arch", "toolchain", "out-dir"]
      : command === "stage" ? ["inputs", "reports", "out-dir"] : undefined
    if (names === undefined || args.length !== names.length * 2) {
      return yield* fail("Usage: runtime-controls.ts <keys --root --os --arch --toolchain --out-dir|stage --inputs --reports --out-dir>")
    }
    const flags = new Map<string, string>()
    for (let at = 0; at < args.length; at += 2) flags.set(args[at]!, args[at + 1]!)
    const missing = names.filter(name => !flags.get(`--${name}`))
    if (missing.length > 0) return yield* fail(`Missing required flag --${missing[0]}`)
    const flag = (name: string) => flags.get(`--${name}`)!
    if (command === "stage") {
      yield* stageControls({ inputs: flag("inputs"), reports: flag("reports"), outDir: flag("out-dir") })
      return 0
    }
    const outDir = resolve(flag("out-dir"))
    yield* attempt(() => mkdirSync(outDir, { recursive: true }))
    for (const suite of CONTROL_SUITE_NAMES) {
      const inputs = yield* controlInputs({
        root: flag("root"), suite, os: flag("os"), arch: flag("arch"), toolchain: flag("toolchain"),
      })
      yield* attempt(() => writeFileSync(join(outDir, `${suite}.json`), `${JSON.stringify(inputs)}\n`))
      yield* writeLine(`${suite} ${inputs.key} (${Object.keys(inputs.files).length} files)`)
    }
    return 0
  })
}

if (import.meta.main) {
  await Effect.runPromise(runMain(runRuntimeControls(currentProcess().argv.slice(2))))
}
