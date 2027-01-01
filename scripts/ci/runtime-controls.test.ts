import { describe, test } from "bun:test"
import assert from "node:assert/strict"
import { createHash } from "node:crypto"
import { dirname, join, relative, resolve } from "node:path"
import { Arbitrary, Effect, between, checkProperty, constantFrom } from "../../tools/norn-ts/test/property.ts"
import {
  Result,
  existsSync,
  mkdirSync,
  readFileSync,
  readdirSync,
  runChecked,
  symlinkSync,
  withTempDir,
  writeFileSync,
} from "./lib/runtime.ts"
import {
  CONTROL_SUITES,
  CONTROL_SUITE_NAMES,
  CONTROLS_JOB,
  CONTROLS_WORKFLOW,
  SHARED_INPUTS,
  type ControlInputs,
  type ControlSuite,
  commitControls,
  controlInputs,
  runRuntimeControls,
  stageControls,
  workflowJob,
} from "./runtime-controls.ts"

const REPO_ROOT = resolve(dirname(new URL(import.meta.url).pathname), "../..")
const POLICY = "crates/norn-checker/src/proof_policy.json"
const PLATFORM = { os: "Linux", arch: "X64", toolchain: "1.100.0" }

const sha256 = (data: Uint8Array | string) => createHash("sha256").update(data).digest("hex")

const WORKFLOW = `jobs:
  plan:
    name: plan
  ${CONTROLS_JOB}:
    name: runtime controls
    steps:
      - run: first

      - run: second
  ci:
    name: ci
`

const MANIFESTS: Readonly<Record<string, string>> = {
  "norn-api": '[dependencies]\nnorn-cell = { path = "../norn-cell" }\n',
  "norn-cell": '[dependencies]\nnorn-kernel = { path = "../norn-kernel" }\n[dev-dependencies]\nnorn-testkit = { path = "../norn-testkit" }\n',
  "norn-ir": "",
  "norn-kernel": '[dependencies]\nnorn-ir = { path = "../norn-ir" }\n',
  "norn-match": '[dependencies]\nnorn-ir = { path = "../norn-ir" }\n',
  "norn-pack-lock": "",
  "norn-testkit": "",
  "norn-tests-core": '[dev-dependencies]\nnorn-cell = { path = "../norn-cell" }\n',
}

const FILES: Readonly<Record<string, string>> = {
  ".cargo/config.toml": "[build]\n",
  "Cargo.lock": "version = 4\n",
  "Cargo.toml": `[workspace]\nmembers = [${Object.keys(MANIFESTS).map(name => `"crates/${name}"`).join(", ")}]\n`,
  [CONTROLS_WORKFLOW]: WORKFLOW,
  [POLICY]: "{}\n",
  ...Object.fromEntries(
    SHARED_INPUTS.filter(path => /^(scripts|tools|verification)\//.test(path)).map(path => [path, "text\n"]),
  ),
  "crates/norn-api/tests/fixtures/v2_confidential_treasury.json": "{}\n",
  "fixtures/demo/explorer/three-systems.definitions.json": "{}\n",
  "fixtures/demo/scrap-yield-k1.csv": "{}\n",
  "verification/assurance/treasury-release.json": "{}\n",
  "fixtures/ir/a.json": "{}\n",
  "fixtures/law-ir/a.json": "{}\n",
  "fixtures/v2_conformance/a.json": "{}\n",
  "registry/core/a.json": "{}\n",
  "registry/packs/a.json": "{}\n",
  "tools/norn-ts/generated/diagnostics.json": "{}\n",
  "verification/kernel-v2/drivers/a.json": "{}\n",
  "docs/unrelated.md": "text\n",
  ...Object.fromEntries(
    Object.entries(MANIFESTS).flatMap(([name, dependencies]) => [
      [`crates/${name}/Cargo.toml`, `[package]\nname = "${name}"\n${dependencies}`],
      [`crates/${name}/src/lib.rs`, `pub mod ${name.replaceAll("-", "_")};\n`],
    ]),
  ),
}

const CELL = ["norn-cell", "norn-ir", "norn-kernel", "norn-testkit"]
const CLOSURES: Readonly<Record<ControlSuite, readonly string[]>> = {
  "engine-runtime": [...CELL, "norn-api", "norn-tests-core"],
  "match-runtime": ["norn-ir", "norn-match"],
  "batch-runtime": CELL,
  "evolution-engine-runtime": CELL,
  "evolution-cli-runtime": ["norn-pack-lock"],
}
const SHARED = new Set([".cargo/config.toml", CONTROLS_WORKFLOW, ...SHARED_INPUTS])

function affects(path: string, suite: ControlSuite): boolean {
  if (path === "docs/unrelated.md") return false
  if (path.startsWith("fixtures/demo/") || path.startsWith("verification/assurance/")) return suite === "engine-runtime"
  if (SHARED.has(path) || path.endsWith("/Cargo.toml")) return true
  const crate = /^crates\/([\w-]+)\/src\//.exec(path)?.[1]
  return crate === undefined ? suite !== "match-runtime" && suite !== "evolution-cli-runtime" : CLOSURES[suite].includes(crate)
}

const write = (root: string, path: string, text: string) => {
  mkdirSync(dirname(join(root, path)), { recursive: true })
  writeFileSync(join(root, path), text)
}

const seed = (root: string) =>
  Effect.gen(function* () {
    for (const [path, text] of Object.entries(FILES)) write(root, path, text)
    yield* runChecked(["git", "init", "-q"], { cwd: root })
    yield* runChecked(["git", "add", "-A"], { cwd: root })
  })

const allInputs = (root: string, platform = PLATFORM) =>
  Effect.forEach(CONTROL_SUITE_NAMES, suite => controlInputs({ root, suite, ...platform }))

const inputPath = (suite: ControlSuite) => suite === "match-runtime" ? "crates/norn-match/src/lib.rs"
  : suite === "evolution-cli-runtime" ? "crates/norn-pack-lock/src/lib.rs" : "crates/norn-cell/src/lib.rs"

function report(suite: ControlSuite, inputs: ControlInputs, change: Record<string, unknown> = {}): string {
  const path = inputPath(suite)
  const recorded = suite === "match-runtime" ? { "lib.rs": inputs.files[path] } : { [path]: inputs.files[path] }
  return JSON.stringify({
    scope: "sampled",
    policy_sha256: inputs.files[POLICY],
    [CONTROL_SUITES[suite].section]: {
      [suite === "match-runtime" || suite === "batch-runtime" ? "inputs" : "inputs_sha256"]: recorded,
      rejected_mutants: { planted: { failure: "refused" } },
    },
    ...change,
  })
}

const writeInputs = (dir: string, inputs: readonly ControlInputs[]) => {
  mkdirSync(dir, { recursive: true })
  for (const entry of inputs) writeFileSync(join(dir, `${entry.suite}.json`), JSON.stringify(entry))
}

const readStaged = (dir: string) => readdirSync(dir).sort().map(name => ({ name, data: new Uint8Array(readFileSync(join(dir, name))) }))

const refused = <A, E, R>(work: Effect.Effect<A, E, R>) => Effect.map(Effect.result(work), Result.isFailure)

describe("runtime control reuse", () => {
  test("a key changes exactly when a file the suite can read, the job or the platform changes", () =>
    Effect.runPromise(
      withTempDir("runtime-control-keys-", root =>
        Effect.gen(function* () {
          yield* seed(root)
          const before = yield* allInputs(root)
          for (const inputs of before) {
            assert.deepEqual(
              Object.keys(inputs.files).sort(),
              Object.keys(FILES).filter(path => path !== CONTROLS_WORKFLOW && affects(path, inputs.suite)).sort(),
            )
          }
          for (const [path, text] of Object.entries(FILES)) {
            const edited = path === CONTROLS_WORKFLOW ? text.replace("second", "other") : `${text}\n`
            write(root, path, edited)
            const after = yield* allInputs(root)
            write(root, path, text)
            for (const [at, suite] of CONTROL_SUITE_NAMES.entries()) {
              assert.equal(after[at]!.key !== before[at]!.key, affects(path, suite), `${path} and ${suite}`)
            }
          }
          write(root, CONTROLS_WORKFLOW, WORKFLOW.replace("name: ci", "name: other"))
          assert.deepEqual(yield* allInputs(root), before)
          for (const platform of [{ ...PLATFORM, os: "macOS" }, { ...PLATFORM, arch: "ARM64" }, { ...PLATFORM, toolchain: "1.99.0" }]) {
            const other = yield* allInputs(root, platform)
            assert(other.every((inputs, at) => inputs.key !== before[at]!.key))
          }
          assert.equal(new Set(before.map(inputs => inputs.key)).size, CONTROL_SUITE_NAMES.length)
        }),
      ),
    ), 30_000)

  test("keys refuse untracked, linked and missing inputs and a missing job", () =>
    Effect.runPromise(
      withTempDir("runtime-control-refusals-", root =>
        Effect.gen(function* () {
          yield* seed(root)
          const key = controlInputs({ root, suite: "match-runtime", ...PLATFORM })
          assert.equal(yield* refused(key), false)
          write(root, CONTROLS_WORKFLOW, WORKFLOW.replace(CONTROLS_JOB, "renamed"))
          assert(yield* refused(key))
          write(root, CONTROLS_WORKFLOW, WORKFLOW)
          symlinkSync("lib.rs", join(root, "crates/norn-match/src/link.rs"))
          yield* runChecked(["git", "add", "-A"], { cwd: root })
          assert(yield* refused(key))
          yield* runChecked(["git", "rm", "-qf", "crates/norn-match/src/link.rs"], { cwd: root })
          assert.equal(yield* refused(key), false)
          yield* runChecked(["git", "rm", "-q", "--cached", "verification/engine/controls.py"], { cwd: root })
          assert(yield* refused(key))
          assert(yield* refused(controlInputs({ root, suite: "match-runtime", ...PLATFORM, os: "" })))
        }),
      ),
    ), 30_000)

  test("only reports that match their key and manifest are reused, one suite at a time", () =>
    Effect.runPromise(
      withTempDir("runtime-control-reports-", dir =>
        Effect.gen(function* () {
          const root = join(dir, "repo")
          mkdirSync(root)
          yield* seed(root)
          const inputs = yield* allInputs(root)
          const inputsDir = join(dir, "inputs")
          const reports = join(dir, "reports")
          writeInputs(inputsDir, inputs)
          mkdirSync(reports)
          for (const entry of inputs) writeFileSync(join(reports, CONTROL_SUITES[entry.suite].report), report(entry.suite, entry))
          const staged = join(dir, "staged")
          yield* stageControls({ inputs: inputsDir, reports, outDir: staged })
          const entries = readStaged(staged)
          let run = 0

          yield* checkProperty(
            "a suite is reused exactly when its own key is unchanged",
            Arbitrary.all({ changed: between(0, (1 << CONTROL_SUITE_NAMES.length) - 1) }),
            ({ changed }) =>
              Effect.gen(function* () {
                run += 1
                const current = join(dir, `current-${run}`)
                const dest = join(dir, `dest-${run}`)
                writeInputs(current, inputs.map((entry, at) => ((changed >> at) & 1) === 1 ? { ...entry, key: sha256(entry.key) } : entry))
                const expected = CONTROL_SUITE_NAMES.filter((_, at) => ((changed >> at) & 1) === 0)
                const result = yield* Effect.result(commitControls(entries, current, dest))
                assert.equal(Result.isSuccess(result), expected.length > 0)
                assert.deepEqual(
                  existsSync(dest) ? readdirSync(dest).sort() : [],
                  expected.map(suite => CONTROL_SUITES[suite].report as string).sort(),
                )
              }),
            { runs: 64 },
          )

          const tampered = (name: string, data: string | undefined) =>
            entries.flatMap(entry => entry.name !== name ? [entry] : data === undefined ? [] : [{ name, data: new TextEncoder().encode(data) }])
          const resigned = (suite: ControlSuite, text: string) => {
            const manifest = JSON.parse(readFileSync(join(staged, "manifest.json"), "utf8")) as {
              suites: Record<string, { key: string; sha256: string }>
            }
            manifest.suites[suite]!.sha256 = sha256(text)
            return tampered(CONTROL_SUITES[suite].report, text).map(entry =>
              entry.name === "manifest.json" ? { name: entry.name, data: new TextEncoder().encode(JSON.stringify(manifest)) } : entry)
          }
          yield* checkProperty(
            "tampered, missing, extra, stale and empty reports are refused whole",
            Arbitrary.all({
              suite: constantFrom(CONTROL_SUITE_NAMES),
              fault: constantFrom(["bytes", "missing", "extra", "manifest", "policy", "mutants", "input", "field"] as const),
            }),
            ({ suite, fault }) =>
              Effect.gen(function* () {
                const entry = inputs.find(item => item.suite === suite)!
                const { report: name, section } = CONTROL_SUITES[suite]
                const bad = fault === "bytes" ? tampered(name, `${report(suite, entry)} `)
                  : fault === "missing" ? tampered(name, undefined)
                  : fault === "extra" ? [...entries, { name: "extra.json", data: new Uint8Array() }]
                  : fault === "manifest" ? tampered("manifest.json", "{}")
                  : fault === "policy" ? resigned(suite, report(suite, entry, { policy_sha256: "0".repeat(64) }))
                  : fault === "mutants" ? resigned(suite, report(suite, entry, { [section]: { inputs: { a: "b" }, rejected_mutants: {} } }))
                  : fault === "input" ? resigned(suite, report(suite, { ...entry, files: { ...entry.files, [inputPath(suite)]: "0".repeat(64) } }))
                  : resigned(suite, report(suite, entry, { extra: true }))
                const dest = join(dir, "refused")
                assert(yield* refused(commitControls(bad, inputsDir, dest)))
                assert.equal(existsSync(dest), false)
              }),
            { runs: 120 },
          )

          writeFileSync(join(reports, CONTROL_SUITES["batch-runtime"].report), "{}")
          assert(yield* refused(stageControls({ inputs: inputsDir, reports, outDir: join(dir, "bad-stage") })))
          assert.equal(existsSync(join(dir, "bad-stage")), false)
        }),
      ),
    ), 30_000)

  test("the key covers the pinned inputs and every file the reuse scripts import", () => {
    const transpiler = new Bun.Transpiler({ loader: "ts" })
    const pending = ["scripts/ci/main-artifacts.ts", "scripts/ci/runtime-controls.ts"]
    const seen = new Set<string>()
    while (pending.length > 0) {
      const path = pending.pop()!
      if (seen.has(path)) continue
      seen.add(path)
      for (const { path: target } of transpiler.scanImports(readFileSync(join(REPO_ROOT, path), "utf8"))) {
        if (target.startsWith(".")) pending.push(relative(REPO_ROOT, resolve(REPO_ROOT, dirname(path), target)))
      }
    }
    assert(seen.size >= 8)
    for (const path of [
      ".cargo", "Cargo.lock", "Cargo.toml", POLICY, "scripts/ci/install-mbx.ts", "tools/norn-ts/bun.lock",
      "verification/engine/controls.py", "verification/engine/formal-controls.json", "verification/engine/report.py",
      "verification/engine/runtime-faults.json",
    ]) {
      assert(SHARED_INPUTS.includes(path), `${path} must be part of every key`)
    }
    assert.deepEqual([...seen].filter(path => !SHARED_INPUTS.includes(path)), [])
  })

  test("this repository can key every suite and its workflow job stays readable", () =>
    Effect.runPromise(
      withTempDir("runtime-control-cli-", dir =>
        Effect.gen(function* () {
          const job = workflowJob(readFileSync(join(REPO_ROOT, CONTROLS_WORKFLOW), "utf8"), CONTROLS_JOB)
          assert(job?.startsWith(`  ${CONTROLS_JOB}:\n`) && job.includes("controls.py") && !job.includes("\n  cache:"))
          const flags = ["--root", REPO_ROOT, "--os", "Linux", "--arch", "X64", "--toolchain", "1.100.0", "--out-dir", dir]
          assert.equal(yield* runRuntimeControls(["keys", ...flags]), 0)
          assert.deepEqual(readdirSync(dir).sort(), CONTROL_SUITE_NAMES.map(suite => `${suite}.json`).sort())
          assert(yield* refused(runRuntimeControls(["keys", ...flags.slice(2)])))
          assert(yield* refused(runRuntimeControls(["fetch", ...flags])))
        }),
      ),
    ), 30_000)
})
