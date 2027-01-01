import { join, resolve } from "node:path"
import {
  type AppError,
  Effect,
  type EnvMap,
  ScriptError,
  chmodSync,
  copyFileSync,
  cpSync,
  currentEnv,
  currentProcess,
  ensureDir,
  existsSync,
  isExecutableFile,
  readFileText,
  readdirSync,
  rmSync,
  runCapture,
  runChecked,
  runInherit,
  runMain,
  which,
  withTempDir,
  writeFileText,
  writeLine,
} from "./lib/runtime.ts"
import { installPublicApi } from "./install-public-api.ts"
import { defaultCargoTargetDir, ensureTool } from "./task-env.ts"

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value)
}

function verusFixture(raw: unknown) {
  if (!isRecord(raw)) throw new Error("expected registered Verus modules")
  const literal = (value: string) => "'" + value.replaceAll("'", "'\\''") + "'"
  const cases = Object.entries(raw).map(([path, contracts]) => {
    if (!isRecord(contracts)) throw new Error(`expected contracts for ${path}`)
    const queries = Object.keys(contracts).map(name => ({
      function: name.replace(/^proof:/, ""),
      "mode:": name.startsWith("proof:") ? "proof" : "exec",
      success: true,
    }))
    const result = JSON.stringify({
      "verification-results": {
        success: true,
        "is-verifying-entire-crate": true,
        "encountered-error": false,
        "encountered-vir-error": false,
        errors: 0,
        verified: queries.length,
      },
      "times-ms": { smt: { "smt-run-module-times": [{ "function-breakdown": queries }] } },
    })
    return `${literal(path)}) printf '%s\\n' ${literal(result)} ;;`
  })
  return ['for unit in "$@"; do :; done', 'case "$unit" in', ...cases, "*) exit 3 ;;", "esac"].join("\n")
}

type Fault = { target?: string; before: string; after: string }
type Bridge = {
  path: string
  link: string
  failure_kind?: string
  queries: Record<string, { mode: string; faults?: Record<string, Fault> }>
}
type Control = { name: string; law: string; module: string; function: string; before: string; after: string }
type FormalControls = {
  controls: Control[]
  bridges: Record<string, Bridge>
  local_compositions: Record<string, Bridge>
}

type RuntimeFault = { suite?: string; test?: string; failure: string; edits: { path: string; before: string; after: string }[] }
type RuntimeFaults = { moves?: Record<string, { approval: string; reason: string; controls: string[] }>; groups: Record<string, { faults: Record<string, RuntimeFault>; suites?: Record<string, { tests: string; source: string }> }> }

export function replayGateFailures(binary: string, replayRoot: string): Effect.Effect<void, AppError> {
  return Effect.gen(function* () {
    const cwd = currentProcess().cwd()
    yield* ensureDir(replayRoot)
    yield* runChecked(["git", "init", "-q", replayRoot])

    const checker = "crates/norn-checker"
    const registry = join(checker, "conformance/diagnostics")
    yield* Effect.sync(() => {
      cpSync(join(cwd, registry), join(replayRoot, registry), { recursive: true })
      cpSync(join(cwd, checker, "conformance/messages"), join(replayRoot, checker, "conformance/messages"), {
        recursive: true,
      })
      for (const rel of [
        join(checker, "conformance/diagnostic-guidance.json"),
        join(checker, "tests/non_code_literals.baseline.json"),
        "tools/norn-ts/generated/diagnostics.json",
      ]) {
        cpSync(join(cwd, rel), join(replayRoot, rel), { recursive: true })
      }
    })

    const codes = [
      "invalid_contract",
      "missing_provider",
      "incompatible_binding",
      "review_binding",
      "ambiguous_provider",
    ].map(name => `core.composition.${name}`)

    yield* writeFileText(
      join(replayRoot, checker, "src/bindings.rs"),
      `fn emit() {\n${codes.map(code => `emit_code("${code}");\n`).join("")}}`,
    )
    const removed = new Set<string>()
    const mutatedFiles: string[] = []
    const declFiles = readdirSync(join(replayRoot, registry))
      .filter(name => name.endsWith(".rs") && name !== "mod.rs")
      .sort()
    for (const name of declFiles) {
      const declPath = join(replayRoot, registry, name)
      const original = yield* readFileText(declPath)
      let updated = original
      for (const code of codes) {
        const escaped = code.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")
        const structPattern = new RegExp(`\\s*CodeDecl\\s*\\{\\s*code:\\s*"${escaped}"[\\s\\S]*?since:\\s*"[^"]*",\\s*\\},\\n?`)
        const macroPattern = new RegExp(`[ \\t]*"${escaped}",\\s*[A-Za-z0-9_]+,\\s*[A-Za-z0-9_]+,\\s*"[^"]*",\\s*"[^"]*";\\n?`)
        if (structPattern.test(updated)) {
          updated = updated.replace(structPattern, "")
          removed.add(code)
        } else if (macroPattern.test(updated)) {
          updated = updated.replace(macroPattern, "")
          removed.add(code)
        }
      }
      if (updated !== original) {
        yield* writeFileText(declPath, updated)
        mutatedFiles.push(name)
      }
    }
    const missingCodes = codes.filter(code => !removed.has(code))
    if (missingCodes.length > 0) {
      return yield* Effect.fail(
        new ScriptError({ message: `failed to remove replay codes from declarations: ${missingCodes.join(", ")}`, exitCode: 1 }),
      )
    }

    const manifest = join(replayRoot, checker, "Cargo.toml")
    yield* writeFileText(
      manifest,
      '[package]\nname = "norn-checker"\n[dev-dependencies]\nserde = "1"\n' +
        '[target."cfg(unix)".dev-dependencies]\nnorn-checker = { path = "." }\n',
    )
    yield* writeFileText(join(replayRoot, checker, "src/bin/restore.rs"), "use norn_checker::restore;")
    yield* writeFileText(join(replayRoot, checker, "src/tests.rs"), "#![cfg(test)]\nuse serde::Serialize;")
    const placement = join(replayRoot, checker, "src/lib.rs")
    yield* writeFileText(placement, "use serde::Serialize;")

    interface GuardReport {
      readonly ok: boolean
      readonly checks?: readonly { readonly name: string; readonly violations: readonly { readonly rule: string; readonly message: string }[] }[]
      readonly guards?: {
        readonly checks?: readonly { readonly name: string; readonly violations: readonly { readonly rule: string; readonly message: string }[] }[]
      }
      readonly violations?: readonly { readonly rule: string; readonly message: string }[]
    }

    const parseReport = (stdout: string): Effect.Effect<GuardReport, ScriptError> =>
      Effect.try({
        try: () => JSON.parse(stdout) as GuardReport,
        catch: cause => new ScriptError({ message: `bad guard JSON: ${String(cause)}`, exitCode: 1 }),
      })

    const runReplay = (expected: number) =>
      Effect.gen(function* () {
        const res = yield* runCapture([
          binary,
          "check",
          "--root",
          replayRoot,
          "--no-cargo",
          "--json",
          "--only",
          "diagnostic-registry,dev-only-import",
        ])
        if (res.exitCode !== expected) {
          return yield* Effect.fail(
            new ScriptError({
              message: `replay expected exit ${expected}, got ${res.exitCode}: ${res.stdout}`,
              exitCode: 1,
            }),
          )
        }
        const report = yield* parseReport(res.stdout)
        const checks = new Map<string, readonly { readonly rule: string; readonly message: string }[]>()
        for (const c of report.guards?.checks ?? report.checks ?? []) checks.set(c.name, c.violations)
        const rules = ["diagnostic-registry", "dev-only-import"]
        if (checks.size !== rules.length || rules.some(r => !checks.has(r)) || report.ok !== (expected === 0)) {
          return yield* Effect.fail(new ScriptError({ message: `unexpected replay result: ${res.stdout}`, exitCode: 1 }))
        }
        return checks
      })

    const broken = yield* runReplay(1)
    const imports = broken.get("dev-only-import") ?? []
    if (imports.length !== 1 || !imports[0]!.message.includes("src/lib.rs: production code imports test-only dependency serde")) {
      return yield* Effect.fail(new ScriptError({ message: "missed production use of a test dependency", exitCode: 1 }))
    }
    yield* writeFileText(placement, "#[cfg(test)] use serde::Serialize;")
    const diagViolations = broken.get("diagnostic-registry") ?? []
    for (const code of codes) {
      if (!diagViolations.some(v => v.message.includes(`emitted diagnostic ${code} is unregistered`))) {
        return yield* Effect.fail(new ScriptError({ message: `missed unregistered diagnostic ${code}`, exitCode: 1 }))
      }
    }
    for (const name of mutatedFiles) {
      const rel = join(registry, name)
      yield* Effect.sync(() => copyFileSync(join(cwd, rel), join(replayRoot, rel)))
    }

    for (const declaration of ["dev-dependencies", "dependencies"] as const) {
      yield* writeFileText(
        manifest,
        `[package]\nname = "norn-checker"\n[target."cfg(unix)".${declaration}]\nwire-test = { package = "serde", version = "1" }\n`,
      )
      for (const edge of [
        "use wire_test as codec;",
        "pub use {wire_test::{self as codec, Serialize}};",
        "extern crate wire_test as codec;",
      ]) {
        yield* writeFileText(placement, edge)
        const expected = declaration === "dev-dependencies" ? 1 : 0
        const findings = (yield* runReplay(expected)).get("dev-only-import") ?? []
        if (findings.length !== expected || findings.some(v => !v.message.includes("dependency wire_test"))) {
          return yield* Effect.fail(
            new ScriptError({ message: `unexpected import result for ${declaration} ${edge}: ${JSON.stringify(findings)}`, exitCode: 1 }),
          )
        }
      }
    }

    for (const [visibility, expected] of [
      ["pub(crate)", 1],
      ["pub", 0],
    ] as const) {
      const res = yield* runCapture(
        ["rustc", "--crate-type=lib", "--emit=metadata", "-Ddead_code", "--error-format=json", "-o", join(replayRoot, "visibility.rmeta"), "-"],
        { stdin: `mod inner { pub fn repair() {} } ${visibility} use inner::repair as fix;` },
      )
      let dead = false
      for (const line of res.stderr.split(/\r?\n/)) {
        if (!line.trim().startsWith("{")) continue
        const parsed = yield* Effect.result(
          Effect.try({ try: () => JSON.parse(line) as unknown, catch: () => "bad" }),
        )
        if (
          parsed._tag === "Success" &&
          isRecord(parsed.success) &&
          isRecord(parsed.success.code) &&
          parsed.success.code.code === "dead_code"
        ) {
          dead = true
          break
        }
      }
      if (res.exitCode !== expected || dead !== (expected !== 0)) {
        return yield* Effect.fail(new ScriptError({ message: `unexpected visibility result for ${visibility}: ${res.stderr}`, exitCode: 1 }))
      }
    }

    const cleanReplay = yield* runReplay(0)
    for (const violations of cleanReplay.values()) {
      if (violations.length > 0) {
        return yield* Effect.fail(new ScriptError({ message: "corrected inputs were rejected", exitCode: 1 }))
      }
    }

    yield* runChecked([
      "git", "-C", replayRoot, "-c", "user.name=Replay", "-c", "user.email=replay@example.invalid",
      "commit", "-q", "--allow-empty", "-m", "base",
    ])

    for (const [rule, source, expected] of [
      ["no-ambient-env", 'fn probe() { let _ = std::env::var("X"); }', 1],
      ["no-ambient-wall-clock", "fn probe() { let _ = std::time::SystemTime::now(); }", 1],
      ["raw-json-bytes", "fn probe() { let _ = serde_json::to_vec(&1); }", 1],
      ["no-ambient-env", "fn probe() { let _ = 1u64; }", 0],
    ] as const) {
      yield* writeFileText(placement, source)
      const res = yield* runCapture([binary, "lint", "--root", replayRoot, "--base", "HEAD", "--json"])
      const report = yield* parseReport(res.stdout)
      const hits = (report.guards?.checks ?? []).flatMap(c => c.violations).filter(v => v.rule === rule)
      if (res.exitCode !== expected || hits.length !== expected || report.ok !== (expected === 0)) {
        return yield* Effect.fail(new ScriptError({ message: `unexpected ${rule} lint for ${source}: ${res.stdout}`, exitCode: 1 }))
      }
    }

    const contract = join(replayRoot, "crates/norn-cli/cli.contract.json")
    const arg = {
      long: "mode",
      short: "m",
      aliases: ["style"],
      positional: false,
      takes_value: true,
      multiple: true,
      required: false,
      default: ["fast"],
      values: ["fast", "safe"],
    }
    const writeSnapshot = (argsObj: Record<string, unknown>) =>
      writeFileText(
        contract,
        JSON.stringify({ format: "norn-cli-contract/1", args: {}, subcommands: { run: { args: argsObj, subcommands: {} } } }),
      )

    const comparedFiles = [
      "crates/norn-skeleton-guard/verus-manifest.json",
      "crates/norn-skeleton-guard/src/laws/registry.rs",
      "crates/norn-skeleton-guard/src/ci/size_budget/budgets.rs",
      "crates/norn-skeleton-guard/style-baseline.json",
      "crates/norn-checker/tests/non_code_literals.baseline.json",
      "verification/engine/formal-controls.json",
      "verification/engine/runtime-faults.json",
    ]
    yield* Effect.sync(() => {
      for (const path of comparedFiles) cpSync(join(cwd, path), join(replayRoot, path))
    })
    const commitBase = (...change: readonly string[]) =>
      Effect.gen(function* () {
        yield* runChecked(["git", "-C", replayRoot, ...change])
        yield* runChecked([
          "git", "-C", replayRoot, "-c", "user.name=Replay", "-c", "user.email=replay@example.invalid",
          "commit", "-qm", "base",
        ])
      })

    yield* writeSnapshot({ mode: arg })
    yield* commitBase("add", contract, ...comparedFiles)

    const checkRule = (guardName: string, rule: string, expected: number) =>
      Effect.gen(function* () {
        const res = yield* runCapture([binary, "check", "--root", replayRoot, "--base", "HEAD", "--no-cargo", "--json", "--only", guardName])
        if (res.exitCode !== expected) {
          return yield* Effect.fail(new ScriptError({ message: `${guardName}: ${res.stdout} ${res.stderr}`, exitCode: 1 }))
        }
        const report = yield* parseReport(res.stdout)
        const rules = (report.guards?.checks ?? report.checks ?? []).flatMap(c => c.violations).map(v => v.rule)
        const expectedRules = Array.from({ length: expected }, () => rule)
        if (JSON.stringify(rules) !== JSON.stringify(expectedRules)) {
          return yield* Effect.fail(new ScriptError({ message: `${guardName}: unexpected findings ${JSON.stringify(rules)}`, exitCode: 1 }))
        }
      })

    const commentProbe = join(replayRoot, "tests/comment_probe.rs")
    yield* ensureDir(join(replayRoot, "tests"))
    for (const text of ["fn f() {} // trailing", "/* outer /* nested */ */", "//// banner", "/// Contract.\nstruct X;", "//! Module", "/** API */ struct X;", "/*! Module */", '#[doc = "manual rule"] struct X;']) {
      yield* writeFileText(commentProbe, text)
      yield* checkRule("source-comments", "source-comment", 1)
    }
    yield* writeFileText(commentProbe, '#[doc = "CLI help"]\n#[derive(clap::Args)] struct Args {}\nconst TEXT: &str = r#"// /*"#;')
    yield* checkRule("source-comments", "source-comment", 0)

    const dockerProbe = join(replayRoot, "Dockerfile.probe")
    yield* writeFileText(dockerProbe, "FROM scratch\n  # comment\n")
    yield* checkRule("source-comments", "source-comment", 1)
    yield* writeFileText(dockerProbe, "FROM scratch\n")
    yield* checkRule("source-comments", "source-comment", 0)

    const leanProbe = join(replayRoot, "tests/model_probe.lean")
    yield* writeFileText(leanProbe, "def s := \"-- ok\"\ndef x := 1 -- comment\n")
    yield* checkRule("source-comments", "source-comment", 1)
    yield* writeFileText(leanProbe, "def s := \"-- ok\"\n/- outer /- inner -/ -/\n")
    yield* checkRule("source-comments", "source-comment", 1)
    yield* writeFileText(leanProbe, "def s := \"-- ok\"\ndef x := 1\n")
    yield* checkRule("source-comments", "source-comment", 0)

    const quintProbe = join(replayRoot, "tests/model_probe.qnt")
    yield* writeFileText(quintProbe, "val s = \"// ok\"\nval x = 1 // comment\n")
    yield* checkRule("source-comments", "source-comment", 1)
    yield* writeFileText(quintProbe, "val s = \"// ok\"\nval x = 1\n")
    yield* checkRule("source-comments", "source-comment", 0)

    const spockProbe = join(replayRoot, "tests/model_probe.spock")
    yield* writeFileText(spockProbe, "/* outer /* inner */ */\n")
    yield* checkRule("source-comments", "source-comment", 1)
    yield* writeFileText(spockProbe, "const s = \"/* ok */\"\n")
    yield* checkRule("source-comments", "source-comment", 0)

    const rivetDir = join(replayRoot, "crates/norn-cell-rivet/src")
    yield* ensureDir(rivetDir)
    const rivetRoot = join(rivetDir, "lib.rs")
    yield* writeFileText(rivetRoot, "pub mod probe;\n")
    yield* checkRule("source-comments", "rivet-doc", 1)
    yield* writeFileText(rivetRoot, '#![doc = module_path!()]\n\n#[doc = "`pub mod probe`"]\npub mod probe;\n')
    yield* checkRule("source-comments", "rivet-doc", 0)

    const rivetProbe = join(rivetDir, "probe.rs")
    yield* writeFileText(rivetProbe, "pub fn ping() -> Result<(), ()> {\n    Ok(())\n}\n")
    yield* checkRule("source-comments", "rivet-doc", 1)
    yield* writeFileText(
      rivetProbe,
      '#[doc = "`pub fn ping() -> Result<(), ()>`\\n\\n# Errors\\n\\n`Result<(), ()>`"]\npub fn ping() -> Result<(), ()> {\n    Ok(())\n}\n',
    )
    yield* checkRule("source-comments", "rivet-doc", 0)

    for (const [change, expected] of [
      [{ aliases: [] }, 1],
      [{ required: true }, 1],
      [{ short: null }, 1],
      [{ values: ["fast"] }, 1],
      [{ multiple: false }, 1],
      [{ long: "kind", aliases: ["style", "mode"] }, 0],
      [{ values: ["fast", "safe", "new"] }, 0],
    ] as const) {
      yield* writeSnapshot({ mode: { ...arg, ...change } })
      yield* checkRule("baseline-shrink-only", "cli-contract", expected)
    }
    const controlsPath = "verification/engine/formal-controls.json"
    const controlsText = yield* readFileText(join(cwd, controlsPath))
    const formal = yield* Effect.try({
      try: () => JSON.parse(controlsText) as FormalControls,
      catch: error => new ScriptError({ message: String(error), exitCode: 1 }),
    })
    const control = formal.controls[0]
    const [bridge, spec] = Object.entries(formal.bridges)[0] ?? []
    const [query, fault, edit] = Object.entries(spec?.queries ?? {})
      .flatMap(([name, entry]) => Object.entries(entry.faults ?? {}).map(([key, value]) => [name, key, value] as const))[0] ?? []
    if (!control || !bridge || !spec || !query || !fault || !edit) {
      return yield* Effect.fail(new ScriptError({ message: `${controlsPath}: incomplete fixture`, exitCode: 1 }))
    }
    const moduleControls = formal.controls.filter(entry => entry.module === control.module).map(entry => entry.name)
    const source = yield* readFileText(join(cwd, control.module))
    for (const path of [control.module, spec.path]) {
      yield* ensureDir(join(replayRoot, path, ".."))
      yield* Effect.sync(() => cpSync(join(cwd, path), join(replayRoot, path)))
    }
    const checkNames = (path: string, rule: string, label: string, text: string, expected: readonly string[]) =>
      Effect.gen(function* () {
        yield* writeFileText(join(replayRoot, path), text)
        const res = yield* runCapture([binary, "check", "--root", replayRoot, "--base", "HEAD", "--no-cargo", "--json", "--only", "baseline-shrink-only"])
        const report = res.exitCode > 1 ? undefined : yield* parseReport(res.stdout)
        const violations = (report?.guards?.checks ?? report?.checks ?? []).flatMap(check => check.violations)
        const found = violations.map(entry => (entry.rule === rule ? entry.message.split(" ")[1] : entry.rule))
        if (res.exitCode !== (expected.length > 0 ? 1 : 0) || JSON.stringify(found.toSorted()) !== JSON.stringify(expected.toSorted())) {
          return yield* Effect.fail(new ScriptError({ message: `${label}: ${res.stdout}${res.stderr}`, exitCode: 1 }))
        }
      })
    const checkControls = (label: string, text: string, expected: readonly string[]) =>
      checkNames(controlsPath, "proof-control-regression", label, text, expected)
    const changed = (edit: (manifest: FormalControls) => void) => {
      const manifest: FormalControls = JSON.parse(controlsText)
      edit(manifest)
      return JSON.stringify(manifest)
    }
    const first = (manifest: FormalControls, edit: Partial<Control>) => Object.assign(manifest.controls[0] ?? {}, edit)
    const queried = (manifest: FormalControls) => manifest.bridges[bridge]?.queries[query]
    const faulted = (manifest: FormalControls, edit: Partial<Fault>) => Object.assign(queried(manifest)?.faults?.[fault] ?? {}, edit)
    const weaker = changed(manifest => { first(manifest, { after: `${control.after} && true` }) })
    const withoutModule = changed(manifest => { manifest.controls = manifest.controls.filter(entry => entry.module !== control.module) })
    const added = { ...control, name: "added-control" }
    const cases: readonly (readonly [string, string, readonly string[]])[] = [
      ["unchanged", controlsText, []],
      ["added control", changed(manifest => { manifest.controls.push(added) }), []],
      ["removed control", changed(manifest => { manifest.controls.shift() }), [control.name]],
      ["swapped control", changed(manifest => { manifest.controls[0] = added }), [control.name]],
      ["removed module", withoutModule, moduleControls],
      ["changed law", changed(manifest => { first(manifest, { law: "another" }) }), [control.name]],
      ["changed module", changed(manifest => { first(manifest, { module: spec.path }) }), [control.name]],
      ["changed function", changed(manifest => { first(manifest, { function: "another" }) }), [control.name]],
      ["weaker edit", weaker, [control.name]],
      ["removed bridge", changed(manifest => { delete manifest.bridges[bridge] }), [bridge]],
      ["changed failure", changed(manifest => { Object.assign(manifest.bridges[bridge] ?? {}, { failure_kind: "assertion-or-postcondition" }) }), [bridge]],
      ["removed query", changed(manifest => { delete manifest.bridges[bridge]?.queries[query] }), [`${bridge}/${query}`]],
      ["changed mode", changed(manifest => { Object.assign(queried(manifest) ?? {}, { mode: "another" }) }), [`${bridge}/${query}`]],
      ["removed fault", changed(manifest => { delete queried(manifest)?.faults?.[fault] }), [`${bridge}/${query}/${fault}`]],
      ["changed target", changed(manifest => { faulted(manifest, { target: "another" }) }), [`${bridge}/${query}/${fault}`]],
      ["weaker fault", changed(manifest => { faulted(manifest, { after: `${edit.after} ` }) }), [`${bridge}/${query}/${fault}`]],
    ]
    for (const [label, text, expected] of cases) yield* checkControls(label, text, expected)

    yield* writeFileText(join(replayRoot, control.module), source.replaceAll(control.before, "another_expression()"))
    yield* checkControls("edit for changed source", changed(manifest => { first(manifest, { before: "another_expression()" }) }), [])
    yield* checkControls("edit that does not apply", weaker, [control.name])
    yield* writeFileText(join(replayRoot, control.module), source)

    const engineContracts = join(replayRoot, "verification/engine/contracts.toml")
    const retirement = ["", "[retired.probe]", 'approval = "#1"', 'reason = "Not used"', `paths = ["${control.module}"]`, `units = ["${control.module}"]`, ""]
    yield* writeFileText(engineContracts, (yield* readFileText(join(cwd, "verification/engine/contracts.toml"))) + retirement.join("\n"))
    yield* checkControls("retired module", withoutModule, [])
    yield* Effect.sync(() => rmSync(engineContracts))

    for (const [text, problem] of [
      [changed(manifest => { manifest.controls.push(control) }), `duplicate control ${control.name}`],
      [controlsText.replace('"bridges": {', `"bridges": {${JSON.stringify(bridge)}: ${JSON.stringify(spec)},`), "duplicate"],
      [changed(manifest => { manifest.controls = [] }), "empty control list"],
    ] as const) {
      yield* writeFileText(join(replayRoot, controlsPath), text)
      const res = yield* runCapture([binary, "check", "--root", replayRoot, "--base", "HEAD", "--no-cargo", "--only", "baseline-shrink-only"])
      if (res.exitCode !== 2 || !res.stderr.includes(problem)) {
        return yield* Effect.fail(new ScriptError({ message: `${problem} was accepted (rc=${res.exitCode}): ${res.stdout}${res.stderr}`, exitCode: 1 }))
      }
    }
    yield* writeFileText(join(replayRoot, controlsPath), controlsText)

    const faultsPath = "verification/engine/runtime-faults.json"
    const faultsText = yield* readFileText(join(cwd, faultsPath))
    const planted = yield* Effect.try({
      try: () => JSON.parse(faultsText) as RuntimeFaults,
      catch: error => new ScriptError({ message: String(error), exitCode: 1 }),
    })
    const [name, planned] = Object.entries(planted.groups["runtime"]?.faults ?? {})[0] ?? []
    const suiteName = planned?.suite
    const suite = planted.groups["runtime"]?.suites?.[suiteName ?? ""]
    const site = planned?.edits[0]
    if (!name || !planned || !suiteName || !suite || !site) {
      return yield* Effect.fail(new ScriptError({ message: `${faultsPath}: incomplete fixture`, exitCode: 1 }))
    }
    const sources = [...new Set([suite.source, site.path])]
    for (const path of sources) {
      yield* ensureDir(join(replayRoot, path, ".."))
      yield* Effect.sync(() => cpSync(join(cwd, path), join(replayRoot, path)))
    }
    const checkFaults = (label: string, edit: (faults: Record<string, RuntimeFault>, manifest: RuntimeFaults) => void, expected: readonly string[]) => {
      const manifest: RuntimeFaults = JSON.parse(faultsText)
      edit(manifest.groups["runtime"]?.faults ?? {}, manifest)
      return checkNames(faultsPath, "runtime-control-regression", label, JSON.stringify(manifest), expected)
    }
    const suiteText = yield* readFileText(join(cwd, suite.source))
    const faultName = `runtime/${name}`
    yield* checkFaults("unchanged faults", () => {}, [])
    yield* checkFaults("added fault", faults => { faults["added-fault"] = { ...planned, edits: [{ ...site, after: `${site.after} ` }] } }, [])
    yield* checkFaults("removed fault", faults => { delete faults[name] }, [faultName])
    yield* checkFaults("swapped fault", faults => { delete faults[name]; faults["added-fault"] = planned }, [faultName])
    yield* checkFaults("changed test", faults => { faults[name] = { ...planned, test: "another" } }, [faultName])
    yield* checkFaults("changed failure", faults => { faults[name] = { ...planned, failure: "another" } }, [faultName])
    yield* checkFaults("weaker fault", faults => { faults[name] = { ...planned, edits: [{ ...site, after: `${site.after} ` }] } }, [faultName])
    yield* checkFaults("extra edit", faults => { faults[name] = { ...planned, edits: [...planned.edits, { path: suite.source, before: suiteText, after: `${suiteText} ` }] } }, [faultName])
    yield* checkFaults("recorded move", (faults, manifest) => {
      faults[name] = { ...planned, edits: [{ ...site, after: `${site.after} ` }] }
      manifest.moves = { example: { approval: "#1", reason: "Moved", controls: [faultName] } }
    }, [])
    yield* checkFaults("unused move", (_, manifest) => { manifest.moves = { example: { approval: "#1", reason: "Moved", controls: [faultName] } } }, [faultName])
    yield* checkFaults("removed group", (_, manifest) => { delete manifest.groups["match_runtime"] }, ["match_runtime"])
    yield* checkFaults("changed suite", (_, manifest) => { Object.assign(manifest.groups["runtime"]?.suites?.[suiteName] ?? {}, { tests: "another::" }) }, [`runtime/${suiteName}`])
    const original = yield* readFileText(join(cwd, site.path))
    yield* writeFileText(join(replayRoot, site.path), original.replaceAll(site.before, "another_expression()"))
    yield* checkFaults("fault for changed source", faults => { faults[name] = { ...planned, edits: [{ ...site, before: "another_expression()" }] } }, [])
    yield* checkFaults("fault that does not apply", faults => { faults[name] = { ...planned, edits: [{ ...site, before: "absent_expression()" }] } }, [faultName])
    yield* writeFileText(join(replayRoot, site.path), original)
    yield* writeFileText(join(replayRoot, faultsPath), faultsText)

    for (const path of ["crates/norn-cli/cli.contract.json", ...comparedFiles]) {
      yield* commitBase("rm", "-q", "--cached", path)
      const res = yield* runCapture([binary, "check", "--root", replayRoot, "--base", "HEAD", "--no-cargo", "--only", "baseline-shrink-only"])
      if (res.exitCode !== 2 || !res.stderr.includes(`${path}: the base revision lacks this required file`)) {
        return yield* Effect.fail(
          new ScriptError({ message: `a base without ${path} was accepted (rc=${res.exitCode}): ${res.stdout}${res.stderr}`, exitCode: 1 }),
        )
      }
      yield* commitBase("add", path)
    }

    const toolsDir = join(replayRoot, "tools")
    yield* ensureDir(toolsDir)
    const stubEnv: EnvMap = { ...currentEnv(), PATH: `${resolve(toolsDir)}:${currentEnv().PATH ?? ""}` }
    const replayTool = (command: string | readonly string[], tool: string, body: string, expected: number, marker: string) =>
      Effect.gen(function* () {
        const stub = join(toolsDir, tool)
        yield* writeFileText(stub, `#!/bin/sh\n${body}\n`)
        yield* Effect.sync(() => chmodSync(stub, 0o700))
        const args = typeof command === "string" ? [command] : command
        const res = yield* runCapture([binary, ...args], { env: stubEnv })
        if (res.exitCode !== expected || !(res.stderr + res.stdout).includes(marker)) {
          return yield* Effect.fail(
            new ScriptError({ message: `${args.join(" ")} replay failed (rc=${res.exitCode}): ${res.stdout}${res.stderr}`, exitCode: 1 }),
          )
        }
      })

    const verusVersion = 'if [ "$1" = --version ]; then echo "Version: 0.2026.11.22.1ce6a59"; exit 0; fi\n'
    const pins = yield* readFileText(join(cwd, "crates/norn-skeleton-guard/verus-obligations.json"))
    const ok = yield* Effect.try({
      try: () => verusFixture(JSON.parse(pins)),
      catch: cause => new ScriptError({ message: `invalid proof fixture: ${String(cause)}`, exitCode: 1 }),
    })
    const calls = join(replayRoot, "verus-calls")
    const counted = `echo run >> "${calls}"\n`
    const prove = (...flags: readonly string[]): readonly string[] => [
      "prove",
      "--verus",
      "--cache-dir",
      join(replayRoot, "proof-cache"),
      ...flags,
    ]
    const countRuns = () =>
      Effect.gen(function* () {
        if (!existsSync(calls)) return 0
        const text = yield* readFileText(calls)
        return text.split("run").length - 1
      })

    yield* replayTool(prove(), "verus", verusVersion + counted + ok, 0, "Implementation contract")
    const cold = yield* countRuns()
    yield* replayTool(prove(), "verus", verusVersion + counted + ok, 0, " cached, 0 proved, 0 failed")
    if (cold === 0 || (yield* countRuns()) !== cold) {
      return yield* Effect.fail(new ScriptError({ message: "an unchanged proof stage ran Verus again", exitCode: 1 }))
    }
    yield* replayTool(prove("--cold"), "verus", verusVersion + counted + ok, 0, "Implementation contract")
    if ((yield* countRuns()) !== 2 * cold) {
      return yield* Effect.fail(new ScriptError({ message: "--cold reused cached verdicts", exitCode: 1 }))
    }
    const malformed = "missing or malformed Verus result"
    for (const [bad, marker] of [
      ["exit 0", malformed],
      ['echo "verification results:: 1 verified, 0 errors"', malformed],
      [ok.replaceAll(/"verified":\d+/g, '"verified":0'), "incomplete proof verification"],
      [ok.replaceAll('"is-verifying-entire-crate":true', '"is-verifying-entire-crate":false'), "incomplete proof verification"],
      [ok.replaceAll('"mode:":"exec"', '"mode:":"proof"'), "no successful executable query"],
      [ok.replaceAll('"mode:":"proof"', '"mode:":"exec"'), "no successful proof query"],
      [`${ok}\n${ok}`, malformed],
    ] as const) {
      for (let attempt = 0; attempt < 2; attempt += 1) {
        yield* replayTool(prove(), "verus", verusVersion + bad, 2, marker)
      }
    }
    yield* replayTool(prove(), "verus", `${verusVersion}${ok}\nexit 1`, 2, "verus failed")
    yield* writeLine("norn-gate replay passed, including visibility, imports, CLI and proof controls")
  })
}

export interface GuardSuiteOps {
  readonly prepareGuard: () => Effect.Effect<number, AppError>
  readonly lockedFetch: () => Effect.Effect<number, AppError>
  readonly publicApiBoundary: () => Effect.Effect<number, AppError>
  readonly sourceReports: () => Effect.Effect<number, AppError>
  readonly dependencyPolicy: () => Effect.Effect<number, AppError>
  readonly guardCheck: () => Effect.Effect<number, AppError>
  readonly guardTests: () => Effect.Effect<number, AppError>
}

export function runGuardBranches(ops: GuardSuiteOps): Effect.Effect<number, AppError> {
  return Effect.gen(function* () {
    const [prepCode, fetchCode] = yield* Effect.all(
      [ops.prepareGuard(), ops.lockedFetch()],
      { concurrency: "unbounded" },
    )
    if (prepCode !== 0 || fetchCode !== 0) {
      return prepCode !== 0 ? prepCode : fetchCode
    }

    const workspaceChecks = Effect.gen(function* () {
      const [reportsCode, denyCode] = yield* Effect.all(
        [ops.sourceReports(), ops.dependencyPolicy()],
        { concurrency: "unbounded" },
      )
      if (reportsCode !== 0 || denyCode !== 0) {
        return reportsCode !== 0 ? reportsCode : denyCode
      }
      return yield* ops.guardCheck()
    })

    const [apiCode, wsCode, testsCode] = yield* Effect.all(
      [ops.publicApiBoundary(), workspaceChecks, ops.guardTests()],
      { concurrency: "unbounded" },
    )
    if (apiCode !== 0) return apiCode
    if (wsCode !== 0) return wsCode
    return testsCode
  })
}

export function checkFeaturePaths(): Effect.Effect<void, AppError> {
  return Effect.gen(function* () {
    const tracked = new Set((yield* runChecked(["git", "ls-files", "-z"])).stdout.split("\0").filter(Boolean))
    const read = (path: string) => Effect.gen(function* () {
      const text = yield* readFileText(path)
      return yield* Effect.try({
        try: () => JSON.parse(text) as unknown,
        catch: () => new ScriptError({ message: `Invalid JSON in ${path}`, exitCode: 1 }),
      })
    })
    const schema = yield* read("registry/features/schema.json")
    const api = yield* read("sdks/openapi/norn-api.openapi.json")
    const fail = (message: string) => Effect.fail(new ScriptError({ message: `Feature registry: ${message}`, exitCode: 1 }))
    if (!isRecord(schema) || !isRecord(schema.$defs) || !isRecord(schema.$defs.domain) ||
        !Array.isArray(schema.$defs.domain.enum) || !schema.$defs.domain.enum.length || !isRecord(api) || !isRecord(api.paths)) {
      return yield* fail("missing domains or OpenAPI paths")
    }
    const ids = new Set<string>()
    for (const domain of schema.$defs.domain.enum) {
      const path = `registry/features/${domain}.json`
      const file = yield* read(path)
      if (!tracked.has(path) || !isRecord(file) || file.domain !== domain || !Array.isArray(file.features) || !file.features.length) {
        return yield* fail(`invalid domain in ${path}`)
      }
      for (const feature of file.features) {
        if (!isRecord(feature) || feature.domain !== domain || typeof feature.id !== "string" || ids.has(feature.id)) {
          return yield* fail(`invalid or duplicate feature in ${path}`)
        }
        ids.add(feature.id)
        for (const field of ["sourcePaths", "specContracts"] as const) {
          const paths = feature[field]
          if (!Array.isArray(paths) || (!paths.length && feature.status !== "planned")) {
            return yield* fail(`${feature.id} needs ${field}`)
          }
          for (const ref of paths) {
            if (typeof ref !== "string" || !tracked.has(ref) || !existsSync(ref)) {
              return yield* fail(`${feature.id} has missing ${field} entry ${ref}`)
            }
          }
        }
        if (!Array.isArray(feature.surfaces)) return yield* fail(`${feature.id} needs surfaces`)
        for (const surface of feature.surfaces) {
          if (typeof surface !== "string") return yield* fail(`${feature.id} has invalid surface`)
          if (!surface.startsWith("http:") || feature.status === "planned") continue
          const [method, route, extra] = surface.slice(5).split(" ")
          const operations = route && api.paths[route]
          if (extra !== undefined || !method || !isRecord(operations) || !isRecord(operations[method.toLowerCase()])) {
            return yield* fail(`${feature.id} has no OpenAPI operation for ${surface}`)
          }
        }
      }
    }
  })
}

export function runGuardSuite(argv: readonly string[]): Effect.Effect<number, AppError> {
  return Effect.gen(function* () {
    const cwd = currentProcess().cwd()
    const baseEnv = currentEnv()
    const env: EnvMap = { ...baseEnv, CARGO_TARGET_DIR: defaultCargoTargetDir(cwd, baseEnv) }
    const guardDir = join(cwd, "crates/norn-skeleton-guard")
    const guardManifest = ["--manifest-path", "crates/norn-skeleton-guard/Cargo.toml"] as const
    const guardTarget = ["--target-dir", join(guardDir, "target")] as const
    const nornGuard = join(guardDir, "target/release/norn-gate")

    return yield* withTempDir("norn-moon.", upstream =>
      Effect.gen(function* () {
        if (argv[0] === "--replay") {
          const binary = env.NORN_GATE_BIN || (isExecutableFile(nornGuard) ? nornGuard : "norn-gate")
          yield* replayGateFailures(binary, join(upstream, "replay"))
          return 0
        }

        if ((env.CI === "true" || env.GITHUB_ACTIONS === "true") && !env.NORN_CI_BASE) {
          return yield* Effect.fail(new ScriptError({ message: "guards: NORN_CI_BASE must be set in CI", exitCode: 1 }))
        }
        yield* checkFeaturePaths()
        const baseRef = env.NORN_CI_BASE || "origin/main"
        const baseRes = yield* runCapture(["git", "rev-parse", "--verify", `${baseRef}^{commit}`], { cwd, env })
        if (baseRes.exitCode !== 0) {
          return yield* Effect.fail(new ScriptError({ message: `guards: cannot resolve comparison base ${baseRef}`, exitCode: 1 }))
        }
        const baseSha = baseRes.stdout.trim()
        const headSha = (yield* runChecked(["git", "rev-parse", "--verify", "HEAD^{commit}"], { cwd, env })).stdout.trim()
        if (baseSha === headSha) {
          return yield* Effect.fail(
            new ScriptError({
              message: `guards: comparison base ${baseRef} resolves to HEAD (${headSha}); refusing self-comparison`,
              exitCode: 1,
            }),
          )
        }
        const scope = env.NORN_CI_SCOPE || "full"

        return yield* runGuardBranches({
          prepareGuard: () =>
            Effect.gen(function* () {
              const reusable = env.NORN_GATE_PREBUILT === "true" || env.NORN_GUARD_CACHE_HIT === "true"
              if (!reusable || !isExecutableFile(nornGuard)) {
                const buildCode = yield* runInherit(
                  ["cargo", "build", "--locked", "--release", ...guardManifest, ...guardTarget, "--bin", "norn-gate"],
                  { cwd, env },
                )
                if (buildCode !== 0) return buildCode
              }
              yield* replayGateFailures(nornGuard, join(upstream, "replay"))
              return 0
            }),

          lockedFetch: () => runInherit(["cargo", "fetch", "--locked"], { cwd, env }),

          sourceReports: () =>
            Effect.gen(function* () {
              const moonCode = yield* runInherit(
                ["bun", "scripts/ci/moon-crates.ts", "--check", "--check-locks"],
                { cwd, env },
              )
              if (moonCode !== 0) return moonCode
              for (const args of [
                ["zen-dependency-tree", "--root", cwd],
                ["size-budget", "--root", cwd],
              ] as const) {
                const code = yield* runInherit([nornGuard, ...args], { cwd, env })
                if (code !== 0) return code
              }
              return yield* runInherit(["bun", "scripts/ci/affected.ts", "check-cargo-features"], { cwd, env })
            }),

          dependencyPolicy: () =>
            Effect.gen(function* () {
              yield* ensureTool("cargo-deny", "0.22.2", "cargo-deny", "cargo-deny", env)
              const c1 = yield* runInherit(["cargo", "deny", "--locked", "check"], { cwd, env })
              if (c1 !== 0) return c1
              return yield* runInherit(
                ["cargo", "deny", "--locked", "--config", join(cwd, "deny.toml"), ...guardManifest, "check"],
                { cwd, env },
              )
            }),

          guardCheck: () =>
            runInherit([nornGuard, "check", "--root", cwd, "--base", baseSha, "--no-proofs", "--no-locks"], { cwd, env }),

          publicApiBoundary: () =>
            Effect.gen(function* () {
              let apiChanges = ""
              if (scope === "affected") {
                const diff = yield* runChecked(
                  [
                    "git", "diff", "--name-only", "--no-renames", `${baseSha}...HEAD`, "--",
                    "crates/norn-expr/", "vendor/zen/", "Cargo.lock", "Cargo.toml",
                    "crates/norn-skeleton-guard/src/ci/public_api_boundary.rs",
                  ],
                  { cwd, env },
                )
                apiChanges = diff.stdout.trim()
              }
              if (scope !== "affected" || apiChanges.length > 0) {
                let apiEnv = env
                if (!which("cargo-public-api", env)) {
                  const binDir = join(upstream, "bin")
                  yield* installPublicApi(binDir)
                  apiEnv = { ...env, PATH: `${binDir}:${env.PATH ?? ""}` }
                }
                yield* ensureTool("cargo-public-api", "0.52.0", "cargo-public-api", "cargo-public-api", apiEnv)
                const rCode = yield* runInherit(
                  ["rustup", "toolchain", "install", "nightly-2026-08-18", "--profile", "minimal", "--no-self-update"],
                  { cwd, env: apiEnv },
                )
                if (rCode !== 0) return rCode
                return yield* runInherit(
                  [nornGuard, "public-api-boundary", "--root", cwd, "--toolchain", "nightly-2026-08-18"],
                  { cwd, env: apiEnv },
                )
              }
              yield* writeLine("Public API boundary inputs are unchanged")
              return 0
            }),

          guardTests: () =>
            Effect.gen(function* () {
              if (scope === "affected") {
                const mergeBase = (yield* runChecked(["git", "merge-base", baseSha, headSha], { cwd, env })).stdout.trim()
                const diff = yield* runChecked(
                  [
                    "git", "diff", "--name-only", "--no-renames", mergeBase, headSha, "--",
                    "crates/norn-skeleton-guard/src/",
                    "crates/norn-skeleton-guard/tests/",
                    "crates/norn-skeleton-guard/Cargo.toml",
                    "crates/norn-skeleton-guard/Cargo.lock",
                  ],
                  { cwd, env },
                )
                if (!diff.stdout.trim()) return 0
              }
              return yield* runInherit(
                ["cargo", "test", "--locked", "--no-fail-fast", ...guardManifest, ...guardTarget, "--", "--skip", "workspace_guards"],
                { cwd, env },
              )
            }),
        })
      }),
    )
  })
}

if (import.meta.main) {
  await Effect.runPromise(runMain(runGuardSuite(currentProcess().argv.slice(2))))
}
