import { networkInterfaces } from "node:os"
import { basename, join, resolve } from "node:path"
import {
  type AppError,
  Clock,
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
  readFileBytes,
  readFileText,
  readdirSync,
  removePath,
  runCapture,
  runCaptureBytes,
  runChecked,
  runInherit,
  runMain,
  sha256Bytes,
  sha256File,
  which,
  withTempDir,
  writeFileBytes,
  writeFileText,
  writeLine,
} from "./lib/runtime.ts"
import { installPublicApi } from "./install-public-api.ts"
import { defaultCargoTargetDir, ensureTool } from "./task-env.ts"

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value)
}

function runAdmissionCheck(filterBin: string): Effect.Effect<number, AppError> {
  return Effect.gen(function* () {
    const migrate = (source: Uint8Array) =>
      Effect.flatMap(runCaptureBytes([filterBin], { stdin: source }), res =>
        res.exitCode === 0
          ? Effect.succeed(res.stdout)
          : Effect.fail(new ScriptError({ message: `migrate_fork_ids exited ${res.exitCode}`, exitCode: 1 })),
      )

    const modBytes = yield* readFileBytes("crates/norn-cell/src/fork_evidence.rs")
    const modText = new TextDecoder().decode(modBytes)
    const legacyText = modText.replaceAll("pub cell_id: CellId,", "pub cell_id: String,")
    const legacyBytes = new TextEncoder().encode(legacyText)
    if (
      Buffer.compare(legacyBytes, modBytes) === 0 ||
      Buffer.compare(yield* migrate(legacyBytes), modBytes) !== 0 ||
      Buffer.compare(yield* migrate(modBytes), modBytes) !== 0
    ) {
      return yield* Effect.fail(new ScriptError({ message: "fork identity migration drift", exitCode: 1 }))
    }

    const fixture = [
      "// λ ForkCommitEvidence { cell_id: String }",
      "use norn_ir::cell_id::CellId;",
      "pub use ForkCommitEvidence as Export;",
      "type Card = SimulatedDecisionCardEvidence;",
      "struct Other { cell_id: String }",
      "mod generated { pub struct ForkCommitEvidence { pub cell_id: String } }",
      "pub struct ForkCommitEvidence { pub cell_id: /* keep */ TYPE }",
      "pub struct SimulatedDecisionCardEvidence { pub cell_id: TYPE }",
      "",
    ].join("\n")

    for (const [decl, name] of [
      ["use norn_ir::cell_id::CellId;", "CellId"],
      ["pub use norn_ir::cell_id::CellId as Identity;", "Identity"],
    ] as const) {
      const kase = fixture.replace("use norn_ir::cell_id::CellId;", decl)
      const expected = new TextEncoder().encode(kase.replaceAll("TYPE", name))
      const input = new TextEncoder().encode(kase.replaceAll("TYPE", "String"))
      if (
        Buffer.compare(yield* migrate(input), expected) !== 0 ||
        Buffer.compare(yield* migrate(expected), expected) !== 0
      ) {
        return yield* Effect.fail(new ScriptError({ message: "alias, re-export or trivia drift", exitCode: 1 }))
      }
    }

    for (const bad of [
      "",
      "use norn_ir::cell_id::CellId as String;",
      "use norn_ir::cell_id::CellId; use norn_ir::cell_id::CellId as Alias;",
    ]) {
      const input = new TextEncoder().encode(
        fixture.replace("use norn_ir::cell_id::CellId;", bad).replaceAll("TYPE", "String"),
      )
      const res = yield* runCaptureBytes([filterBin], { stdin: input })
      const stderr = new TextDecoder().decode(res.stderr)
      if (res.exitCode !== 1 || res.stdout.length > 0 || !stderr.includes("CellId import")) {
        return yield* Effect.fail(
          new ScriptError({ message: "unresolved or ambiguous identity import accepted", exitCode: 1 }),
        )
      }
    }

    const startNs = yield* Clock.currentTimeNanos
    const ifaces = Object.keys(networkInterfaces())
    if (ifaces.length !== 1 || ifaces[0] !== "lo") {
      return yield* Effect.fail(new ScriptError({ message: "requires an isolated network namespace", exitCode: 1 }))
    }
    const compiler = (yield* runChecked(["rustup", "which", "rustc"])).stdout.trim()
    const version = (yield* runChecked([compiler, "-V"])).stdout.trim()
    if (!version.startsWith("rustc 1.100.0 ")) {
      return yield* Effect.fail(new ScriptError({ message: "preload rustc 1.100.0", exitCode: 1 }))
    }

    const here = resolve("benchmarks/admission")
    const modulePath = resolve(here, "../../crates/norn-kernel/src/commit_versions.rs")
    const contractPath = join(here, "contract.rs")
    const sources = [modulePath, contractPath] as const
    const lock: Record<string, string> = {}
    for (const src of sources) {
      lock[basename(src)] = yield* sha256File(src)
    }
    const preloadNs = (yield* Clock.currentTimeNanos) - startNs
    yield* writeLine(JSON.stringify({ compiler: version, inputs: lock, preload: Number(preloadNs) / 1e9 }))

    const outputs: Uint8Array[] = []
    for (const trial of ["cold", "warm", "mutant", "missing"] as const) {
      const trialStart = yield* Clock.currentTimeNanos
      yield* withTempDir("norn-admission-", root =>
        Effect.gen(function* () {
          for (const src of sources) {
            const dest = join(root, basename(src))
            yield* Effect.sync(() => copyFileSync(src, dest))
            const got = yield* sha256File(dest)
            if (got !== lock[basename(src)]) {
              return yield* Effect.fail(new ScriptError({ message: `input changed: ${basename(src)}`, exitCode: 1 }))
            }
          }
          const home = join(root, "home")
          yield* ensureDir(home)
          const cleanEnv: EnvMap = { PATH: "/usr/bin:/bin", HOME: home, LC_ALL: "C", TMPDIR: root }
          const ready = yield* Clock.currentTimeNanos

          const runTrial = (mutant: boolean) =>
            Effect.gen(function* () {
              for (const [name, expected] of Object.entries(lock)) {
                const got = yield* sha256File(join(root, name))
                if (got !== expected) {
                  return yield* Effect.fail(new ScriptError({ message: `unlocked input: ${name}`, exitCode: 1 }))
                }
              }
              if (mutant) {
                const modFile = join(root, basename(modulePath))
                const src = yield* readFileText(modFile)
                const needle = "if current != expected"
                if (src.split(needle).length - 1 !== 1) {
                  return yield* Effect.fail(new ScriptError({ message: "CAS mutation site changed", exitCode: 1 }))
                }
                yield* writeFileText(modFile, src.replace(needle, "if current < expected"))
              }
              yield* runChecked([compiler, "--edition=2024", "contract.rs"], { cwd: root, env: cleanEnv })
              const res = yield* runCaptureBytes(["./contract"], { cwd: root, env: cleanEnv })
              if (mutant) {
                const errText = new TextDecoder().decode(res.stderr)
                if (res.exitCode !== 101 || !errText.includes("cas_safe expected=0 actual=1")) {
                  return yield* Effect.fail(new ScriptError({ message: "missing minimal CAS witness", exitCode: 1 }))
                }
              } else if (res.exitCode !== 0) {
                return yield* Effect.fail(new ScriptError({ message: `contract exited ${res.exitCode}`, exitCode: 1 }))
              }
              return res.stdout
            })

          if (trial === "missing") {
            yield* removePath(join(root, basename(modulePath)))
            const res = yield* Effect.result(runTrial(false))
            if (res._tag === "Success") {
              return yield* Effect.fail(new ScriptError({ message: "accepted missing module", exitCode: 1 }))
            }
          } else {
            const output = yield* runTrial(trial === "mutant")
            if (trial !== "mutant") outputs.push(output)
          }
          const done = yield* Clock.currentTimeNanos
          yield* writeLine(
            JSON.stringify({
              trial,
              setup: Number(ready - trialStart) / 1e9,
              elapsed: Number(done - ready) / 1e9,
            }),
          )
        }),
      )
    }

    if (outputs.length < 2 || outputs[0]!.length === 0 || Buffer.compare(outputs[0]!, outputs[1]!) !== 0) {
      return yield* Effect.fail(new ScriptError({ message: "unstable contract result", exitCode: 1 }))
    }
    yield* writeLine(`${new TextDecoder().decode(outputs[0]!).trim()} ${sha256Bytes(outputs[0]!)}`)
    return 0
  })
}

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
        const dest = join(replayRoot, rel)
        cpSync(join(cwd, rel), dest, { recursive: true })
      }
    })

    yield* ensureDir(join(replayRoot, "crates/norn-ui-checker/src"))
    const consumer = join(replayRoot, "crates/norn-cell-do/tests")
    yield* ensureDir(consumer)
    yield* writeFileText(join(consumer, "suites.rs"), '#[path = "source_freshness.rs"] mod source_freshness;')
    yield* writeFileText(
      join(consumer, "source_freshness.rs"),
      '#[path = "../../norn-api/tests/support/rest.rs"] mod rest;',
    )
    const support = join(replayRoot, "crates/norn-api/tests/support/rest.rs")
    yield* writeFileText(support, 'fn cell_scope() { crate::cell_fixture::physical_scope("org_demo", "dev"); }')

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
        const pattern = new RegExp(`\\s*CodeDecl\\s*\\{\\s*code:\\s*"${escaped}"[\\s\\S]*?since:\\s*"[^"]*",\\s*\\},\\n?`)
        if (pattern.test(updated)) {
          updated = updated.replace(pattern, "")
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
    const dispatcher = join(replayRoot, "crates/norn-skeleton-guard/src/workspace.rs")
    const writeDispatcher = (lines: number) =>
      writeFileText(dispatcher, `impl Workspace {\nfn check(&self) {\n${"step();\n".repeat(lines)}}\n}\n`)
    yield* writeDispatcher(101)

    interface GuardReport {
      readonly ok: boolean
      readonly checks?: readonly { readonly name: string; readonly violations: readonly { readonly rule: string; readonly message: string }[] }[]
      readonly warnings?: readonly { readonly rule: string; readonly message: string }[]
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
          "shared-fixture-root,diagnostic-registry,guard-function-length,dev-only-import",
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
        for (const c of report.checks ?? []) checks.set(c.name, c.violations)
        const rules = ["shared-fixture-root", "diagnostic-registry", "guard-function-length", "dev-only-import"]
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
    if ((broken.get("guard-function-length") ?? []).length !== 1) {
      return yield* Effect.fail(new ScriptError({ message: "missed 101-line guard method", exitCode: 1 }))
    }
    yield* writeDispatcher(100)
    const shared = broken.get("shared-fixture-root") ?? []
    if (shared.length !== 1 || !shared[0]!.message.includes("crate::cell_fixture is absent")) {
      return yield* Effect.fail(new ScriptError({ message: `missed shared module regression: ${JSON.stringify(shared)}`, exitCode: 1 }))
    }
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
    yield* writeFileText(support, 'fn physical_scope(_: &str, _: &str) {} fn cell_scope() { physical_scope("org_demo", "dev"); }')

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

    const seeded = join(replayRoot, "seeded/package.json")
    const tsrsFixturesRaw = yield* readFileText(join(cwd, "crates/norn-skeleton-guard/tests/fixtures/tsrs-only.json"))
    const tsrsFixtures = yield* Effect.try({
      try: () => JSON.parse(tsrsFixturesRaw) as [unknown, number][],
      catch: cause => new ScriptError({ message: String(cause), exitCode: 1 }),
    })
    for (const [manifestObj, expected] of tsrsFixtures) {
      yield* writeFileText(seeded, JSON.stringify(manifestObj))
      const res = yield* runCapture([binary, "check", "--root", replayRoot, "--no-cargo", "--json", "--only", "tsrs-only"])
      const report = yield* parseReport(res.stdout)
      const found = (report.checks ?? [])
        .flatMap(c => c.violations)
        .map(v => v.message)
        .filter(msg => msg.startsWith("seeded/"))
      if (found.length !== expected) {
        return yield* Effect.fail(new ScriptError({ message: `tsrs-only missed a seeded type checker: ${JSON.stringify(found)}`, exitCode: 1 }))
      }
    }
    yield* removePath(join(replayRoot, "seeded"))

    yield* runChecked([
      "git", "-C", replayRoot, "-c", "user.name=Replay", "-c", "user.email=replay@example.invalid",
      "commit", "-q", "--allow-empty", "-m", "base",
    ])

    for (const [rule, body, expected] of [
      ["similar-binding", "let score = scope;", 1],
      ["similar-binding", "let assessment = scope;", 0],
      ["assert-empty", 'assert!(closed_fact_records("[]").expect("empty list").is_empty());', 1],
      ["assert-empty", "assert!(items.is_empty(),);", 1],
      ["assert-empty", "assert!(!signed_ack.is_empty());", 1],
      [
        "assert-empty",
        'assert!(!items.is_empty(), "details"); assert!(items.is_empty(), "details"); ' +
          'assert!(!ready && items.is_empty()); assert_ne!(signed_ack, ""); ' +
          "assert!(ready && items.is_empty()); assert_eq!(items, []); " +
          "debug_assert!(items.is_empty()); assert!(items.is_empty(1));",
        0,
      ],
    ] as const) {
      yield* writeFileText(placement, `fn evaluate(scope: u64) { ${body} }`)
      const res = yield* runChecked([binary, "lint", "--root", replayRoot, "--base", "HEAD", "--json"])
      const report = yield* parseReport(res.stdout)
      const hits = (report.warnings ?? []).filter(w => w.rule === rule)
      if (hits.length !== expected || !report.ok) {
        return yield* Effect.fail(new ScriptError({ message: `unexpected ${rule} advisory for ${body}: ${res.stdout}`, exitCode: 1 }))
      }
    }

    for (const [rule, expression, expected] of [
      ["string-index-write", 'mixed["body"] = body', 1],
      ["string-index-write", 'outer["nested"][r"key"] = value', 1],
      [
        "string-index-write",
        '{ #[cfg(test)] mod cases { fn helper() { x["body"] = y; } } ' +
          '#[test] fn probe() { x["body"] = y; } ' +
          'values[0] = 1; map[key] = v; x.as_object_mut()?.insert("body".into(), body); ' +
          'x["body"] == body }',
        0,
      ],
      ["unchecked-count-sum", "descriptions.len() + matches.count()", 1],
      ["unchecked-count-sum", "matches.count() + descriptions.len()", 1],
      ["unchecked-count-sum", "descriptions.len().saturating_add(matches.count())", 0],
      ["unchecked-count-sum", "matches.count().checked_add(descriptions.len())", 0],
      ["discarded-error", "decode(input).map_err(|_| actor_corrupt(seq))", 1],
      ["discarded-error", "usize::try_from(PAGE).map_err(|_| FederationError::Placement)", 1],
      ["discarded-error", "decode(input).map_err(|_| { INVALID_UPLOAD })", 1],
      ["discarded-error", "decode(input).map_err(|_invalid| INVALID_UPLOAD)", 0],
      ["discarded-error", "decode(input).map_err(|error| corrupt(seq, error.line()))", 0],
    ] as const) {
      yield* writeFileText(placement, `fn total() { let n = ${expression}; }`)
      const res = yield* runCapture([binary, "lint", "--root", replayRoot, "--base", "HEAD", "--json"])
      const report = yield* parseReport(res.stdout)
      const hits = (report.violations ?? []).filter(v => v.rule === rule)
      if (res.exitCode !== expected || hits.length !== expected || report.ok !== (expected === 0)) {
        return yield* Effect.fail(new ScriptError({ message: `unexpected ${rule} lint for ${expression}: ${res.stdout}`, exitCode: 1 }))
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

    yield* writeSnapshot({ mode: arg })
    const docs = join(replayRoot, "crates/norn-skeleton-guard/md-doc-baseline.json")
    yield* writeFileText(docs, JSON.stringify({ editable: { "README.md": 1024 }, shrink_only: {} }))
    const readme = join(replayRoot, "README.md")
    yield* writeFileText(readme, "[contract](crates/norn-cli/cli.contract.json)")
    yield* runChecked(["git", "-C", replayRoot, "add", contract, docs, readme])
    yield* runChecked([
      "git", "-C", replayRoot, "-c", "user.name=Replay", "-c", "user.email=replay@example.invalid",
      "commit", "-qm", "contract",
    ])

    const checkRule = (guardName: string, rule: string, expected: number) =>
      Effect.gen(function* () {
        const res = yield* runCapture([binary, "check", "--root", replayRoot, "--base", "HEAD", "--no-cargo", "--json", "--only", guardName])
        if (res.exitCode !== expected) {
          return yield* Effect.fail(new ScriptError({ message: `${guardName}: ${res.stdout} ${res.stderr}`, exitCode: 1 }))
        }
        const report = yield* parseReport(res.stdout)
        const rules = (report.checks ?? []).flatMap(c => c.violations).map(v => v.rule)
        const expectedRules = Array.from({ length: expected }, () => rule)
        if (JSON.stringify(rules) !== JSON.stringify(expectedRules)) {
          return yield* Effect.fail(new ScriptError({ message: `${guardName}: unexpected findings ${JSON.stringify(rules)}`, exitCode: 1 }))
        }
      })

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

    for (const [pathStr, expected] of [
      ["gone.md", 1],
      ["crates/norn-cli/cli.contract.json#format", 0],
    ] as const) {
      yield* writeFileText(readme, `[contract](${pathStr})`)
      yield* checkRule("markdown-budget", "documentation-path", expected)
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
    const ok = 'echo "verification results:: 1 verified, 0 errors"'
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
    for (const bad of ["exit 0", ok.replace("1 verified", "0 verified"), `${ok}\n${ok}`]) {
      for (let attempt = 0; attempt < 2; attempt += 1) {
        yield* replayTool(prove(), "verus", verusVersion + bad, 2, "missing or ambiguous proof results")
      }
    }
    yield* replayTool(prove(), "verus", `${verusVersion}${ok}\nexit 1`, 2, "verus failed")
    yield* writeLine("norn-gate replay passed, including visibility, imports, CLI and documentation controls")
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

export function runGuardSuite(argv: readonly string[]): Effect.Effect<number, AppError> {
  return Effect.gen(function* () {
    const cwd = currentProcess().cwd()
    const baseEnv = currentEnv()
    const env: EnvMap = { ...baseEnv, CARGO_TARGET_DIR: defaultCargoTargetDir(cwd, baseEnv) }
    const guardDir = join(cwd, "crates/norn-skeleton-guard")
    const guardManifest = ["--manifest-path", "crates/norn-skeleton-guard/Cargo.toml"] as const
    const guardTarget = ["--target-dir", join(guardDir, "target")] as const
    const nornGuard = join(guardDir, "target/release/norn-gate")

    if (argv[0] === "--admission") {
      const filterBin = argv[1]
      if (!filterBin) {
        return yield* Effect.fail(new ScriptError({ message: "pass the migrate_fork_ids executable", exitCode: 2 }))
      }
      return yield* runAdmissionCheck(filterBin)
    }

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
              if (env.NORN_GATE_PREBUILT === "true" && isExecutableFile(nornGuard)) {
                // Prebuilt binary handed down from the gate build job.
              } else if (env.NORN_GUARD_CACHE_HIT !== "true" || !isExecutableFile(nornGuard)) {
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
              for (const args of [
                ["zen-dependency-tree", "--root", cwd],
                ["moon-crates", "--root", cwd, "--check"],
                ["size-budget", "--root", cwd],
                ["report", "--root", cwd, "--tests"],
              ] as const) {
                const code = yield* runInherit([nornGuard, ...args], { cwd, env })
                if (code !== 0) return code
              }
              return 0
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

          guardCheck: () => runInherit([nornGuard, "check", "--root", cwd, "--base", baseSha], { cwd, env }),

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
                    "crates/norn-canonical/src/",
                    "crates/norn-canonical/Cargo.toml",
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
