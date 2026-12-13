import { spawnSync } from "../src/runtime-process.ts"
import { test } from "bun:test"
import assert from "node:assert/strict"
import { createHash } from "node:crypto"
import { mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from "../src/file-system.ts"
import { tmpdir } from "node:os"
import { join } from "node:path"
import sequence from "../fixtures/flows/sequence.builder.ts"
import route from "../fixtures/flows/route.builder.ts"
import typedFailure from "../fixtures/flows/typed-failure.builder.ts"
import retryTimer from "../fixtures/flows/retry-timer.builder.ts"
import terminalFact from "../fixtures/flows/terminal-fact.builder.ts"
import routeMessage from "../fixtures/vertical/route-message.builder.ts"
import { lowerFlow, type FlowDef } from "../src/builder/index.ts"
import { canonicalJson, parseArtifactJson } from "../src/canonical.ts"
import { compileFile, compileFiles, compileModule, resolveNornBin } from "../src/native-compiler.ts"
import { compilePack, admissionInput } from "../src/pack.ts"
import { TOOL_ROOT } from "../src/profile.ts"
import { checker } from "./checker.ts"
import { Arbitrary, Effect, Schema, between, checkContract, checkOracle, checkProperty, literals, matching, shuffled } from "./property.ts"
const root = join(TOOL_ROOT, "../..")
const scope = { orgId: "org_demo", environmentId: "dev" }
function parity(artifacts: readonly unknown[], context: unknown, admitted: boolean) {
  return Effect.runSync(Effect.acquireUseRelease(
    Effect.sync(() => mkdtempSync(join(tmpdir(), "norn-check-"))),
    dir => Effect.sync(() => {
      const file = join(dir, "artifacts.json")
      const base = join(dir, "context.json")
      writeFileSync(base, JSON.stringify(context))
      writeFileSync(file, JSON.stringify(artifacts))
      const result = spawnSync(resolveNornBin(), ["check", "--artifacts", file, "--context", base, "--json"], { encoding: "utf8", maxBuffer: 16 * 1024 * 1024 })
      assert.equal(result.status, admitted ? 0 : 1, result.stderr)
      if (!checker) assert.fail("WASM checker required")
      const web = checker.checkArtifactSet(artifacts, context)
      assert.equal(web.admitted, admitted, JSON.stringify(web.diagnostics))
      const native = JSON.parse(result.stdout) as Record<string, unknown>
      const sidecars = ["anchoring", "cardinality", "grades", "obligations", "ontologyLint", "redTeam", "structural", "verification"]
      for (const key of sidecars) {
        if (!Object.hasOwn(web, key)) delete native[key]
      }
      assert.deepEqual(native, web)
      assert.match(web.receiptSha256 ?? "", /^[a-f0-9]{64}$/)
      assert.equal((web.receipt as { admitted: boolean }).admitted, admitted)
      return web
    }),
    dir => Effect.sync(() => rmSync(dir, { recursive: true, force: true })),
  ))
}
type ArtifactDigest = {
  readonly artifactId: string
  readonly kind: string
  readonly sha256: string
  readonly version: string
}
type FlowIrDigest = {
  readonly artifacts: readonly ArtifactDigest[]
  readonly bytes: number
  readonly sha256: string
}
const utf8 = new TextEncoder()
const sha256 = (text: string) => createHash("sha256").update(utf8.encode(text)).digest("hex")
function digestFlowArtifacts(artifacts: readonly unknown[], canonical = canonicalJson(artifacts)): FlowIrDigest {
  return {
    artifacts: artifacts.map((entry, index) => {
      assert(typeof entry === "object" && entry !== null && !Array.isArray(entry), `artifact[${index}] must be an object`)
      const record = entry as Record<string, unknown>
      const artifactId = record["artifactId"]
      const kind = record["kind"]
      const version = record["version"]
      if (typeof artifactId !== "string" || typeof kind !== "string" || typeof version !== "string") {
        assert.fail(`artifact[${index}] missing identity fields`)
      }
      return {
        artifactId,
        kind,
        sha256: sha256(canonicalJson(entry)),
        version,
      }
    }),
    bytes: utf8.encode(canonical).byteLength,
    sha256: sha256(canonical),
  }
}
function readFlowDigests(folder: "flows" | "vertical"): Readonly<Record<string, FlowIrDigest>> {
  return JSON.parse(readFileSync(join(TOOL_ROOT, "fixtures", folder, "ir-digests.json"), "utf8")) as Record<string, FlowIrDigest>
}
const twins: Record<string, FlowDef> = {
  "sequence": sequence,
  "route": route,
  "typed-failure": typedFailure,
  "retry-timer": retryTimer,
  "terminal-fact": terminalFact,
  "route-message": routeMessage,
}
test("builder twins, typed sources and committed IR agree and admit identically in native and WASM", () => Effect.runPromise(checkOracle(
  "each flow fixture lowers to its committed IR digest from both surfaces",
  Object.keys(twins),
  {
    oracle: name => Effect.sync(() => {
      const folder = name === "route-message" ? "vertical" : "flows"
      const expected = readFlowDigests(folder)[name]
      if (!expected) assert.fail(`missing flow IR digest for ${folder}/${name}`)
      return {
        source: expected,
        builder: expected,
        builderRepeat: expected,
        twinMatch: true,
        retained: name === "retry-timer" ? expected : null,
        admitted: true,
      }
    }),
    subject: name => Effect.sync(() => {
      const vertical = name === "route-message"
      const folder = vertical ? "vertical" : "flows"
      const twin = twins[name]
      if (!twin) assert.fail(`unknown flow twin: ${name}`)
      const options = {
        scope: vertical ? { orgId: "tenant_acme", environmentId: "main" } : scope,
        sourcePath: `tools/norn-ts/fixtures/${folder}/${name}.${vertical ? "source" : "flow"}.ts`,
        sourceRoot: root,
      }
      const built = lowerFlow(twin, options)
      const builtRepeat = lowerFlow(twin, options)
      const compiled = compileFile(join(TOOL_ROOT, "fixtures", folder, name) + ".source.ts", options)
      if (!compiled.ok || !built.ok || !builtRepeat.ok) assert.fail(JSON.stringify({ compiled, built, builtRepeat }))
      const sourceText = canonicalJson(compiled.artifacts)
      const builderText = canonicalJson(built.artifacts)
      const builderRepeatText = canonicalJson(builtRepeat.artifacts)
      const retainedRaw = name === "retry-timer"
        ? parseArtifactJson(readFileSync(join(TOOL_ROOT, "fixtures", folder, name) + ".ir.json", "utf8"))
        : null
      if (name === "retry-timer" && !Array.isArray(retainedRaw)) assert.fail("retry-timer.ir.json must be an artifact array")
      return {
        source: digestFlowArtifacts(compiled.artifacts, sourceText),
        builder: digestFlowArtifacts(built.artifacts, builderText),
        builderRepeat: digestFlowArtifacts(builtRepeat.artifacts, builderRepeatText),
        twinMatch: sourceText === builderText && builderText === builderRepeatText,
        retained: Array.isArray(retainedRaw) ? digestFlowArtifacts(retainedRaw) : null,
        admitted: parity(compiled.artifacts, {}, true).admitted,
      }
    }),
  },
)), 60_000)
const REJECT = join(TOOL_ROOT, "corpus/reject")
const rejected = readdirSync(REJECT).filter(f => f.endsWith(".ts")).sort()
test("rejection diagnostics are independent of batch order", () => Effect.runPromise(checkOracle(
  "each refused construct retains its exact diagnostic and source span in any batch order",
  shuffled(rejected),
  {
    oracle: files => Effect.sync(() => files.map(file => JSON.parse(readFileSync(join(REJECT, file.replace(/\.ts$/, ".expected.json")), "utf8")).diagnostics)),
    subject: files => Effect.sync(() => compileFiles(files.map(f => join(REJECT, f)), { scope, sourceRoot: root, sourcePath: "tools/norn-ts/fixtures/flows/corpus.flow.ts" })
      .map((result, i) => {
        if (result.ok) assert.fail(`admitted ${files[i]}`)
        return result.diagnostics.map(d => ({ code: d.code, start: `${d.start.line}:${d.start.column}`, end: `${d.end.line}:${d.end.column}`, construct: d.construct }))
      })),
  },
  { runs: 3, maxShrinks: 0 },
)), 120_000)
test("host imports cannot escape the compiler profile", () => Effect.runPromise(checkContract(
  "a relative import that climbs out of an allowed package is refused",
  Arbitrary.all({ prefix: literals(["", "effect/", "@norn/authoring/", "@norn/units/"]), depth: between(1, 8), name: matching(/^[a-z][a-z0-9-]{0,10}$/), ext: literals([".ts", ".js", ""]) }),
  ({ prefix, depth, name, ext }) => Effect.sync(() => compileModule(`import x from "${prefix}${"../".repeat(depth)}${name}${ext}"`, scope)),
  (input, result) => Effect.sync(() => assert(!result.ok, JSON.stringify(input))),
  { runs: 20, maxShrinks: 4 },
)), 60_000)
const CONTRACTS = [["governed-create", "cell"], ["delivery-race", "cell"], ["custody-transfer", "cell"], ["action-writer", "kernel"], ["refusal-access", "api"]] as const
const contractPack = (name: string, crate: string) => {
  const fixture = join(TOOL_ROOT, "fixtures", crate === "api" ? "host" : "decisions", name + ".source.ts")
  const pack = compilePack(fixture, { scope, root: crate === "api" ? TOOL_ROOT : root, modules: [fixture] })
  if (!pack.ok) assert.fail(JSON.stringify(pack.failures))
  return pack.artifacts
}
test("typed definitions agree with the Rust crate contracts", () => Effect.runPromise(checkOracle(
  "each typed fixture compiles to the artifacts its Rust crate tests consume",
  CONTRACTS,
  {
    oracle: ([name, crate]) => Effect.sync(() => JSON.parse(readFileSync(join(root, `crates/norn-${crate}/tests/fixtures/${name}.json`), "utf8"))),
    subject: ([name, crate]) => Effect.sync(() => contractPack(name, crate)),
  },
)), 60_000)
test("governed creates admit only with derived writes and independent approval", () => Effect.runPromise(checkProperty(
  "removing derive or independence is refused with its own diagnostic in native and WASM",
  [[true, true], [true, false], [false, true], [false, false]] as const,
  ([derive, independent]) => Effect.sync(() => {
    const artifacts = structuredClone(contractPack("governed-create", "cell"))
    const payload = (id: string) => (artifacts.find(a => (a as { artifactId: string }).artifactId === id) as { payload: Record<string, unknown> }).payload
    if (!derive) delete payload("ledger.invoice.submit.action").derive
    if (!independent) payload("ledger.invoice.approve.action").independentOf = ["tax_code"]
    const input = admissionInput(artifacts, [])
    const codes = parity(input.artifacts, input.context, derive && independent).diagnostics.diagnostics.map(d => d.code)
    if (!derive) assert(codes.includes("artifact_set.action.target_not_writable"))
    if (!independent) assert(codes.includes("artifact_set.action.independent_actor"))
  }),
)), 60_000)
test("fold compiler output matches the Rust fold evaluator input", () => Effect.runPromise(checkOracle(
  "each fold fixture compiles to the decision golden the Rust evaluator reads",
  [["decisions/ordered-fold", "typed-ordered-fold"], ["jewelry/cp3-folds", "jewelry-folds"]] as const,
  {
    oracle: ([, golden]) => Effect.sync(() => canonicalJson(JSON.parse(readFileSync(join(root, "crates/norn-expr/tests/fixtures/decision", golden + ".json"), "utf8")))),
    subject: ([source, golden]) => Effect.sync(() => {
      const fixture = join(TOOL_ROOT, "fixtures", source + ".source.ts")
      const jewelry = golden === "jewelry-folds"
      const modules = jewelry ? [join(TOOL_ROOT, "fixtures/stock/stock.source.ts"), fixture] : [fixture]
      const pack = compilePack(fixture, { scope, root, modules })
      if (!pack.ok) assert.fail(JSON.stringify(pack.failures))
      return canonicalJson(jewelry ? pack.artifacts.filter(a => a && typeof a === "object" && "namespace" in a && a.namespace === "jewelry") : pack.artifacts)
    }),
  },
)), 60_000)
const FOLD = readFileSync(join(TOOL_ROOT, "fixtures/decisions/ordered-fold.source.ts"), "utf8")
const WIDENED = {
  items: FOLD.replace("items: Schema.Array(Item)", "items: Schema.Array(Schema.Struct({ id: Schema.String, amount: Schema.Finite, source: Schema.String }))"),
  initial: FOLD.replace("initial: State", "initial: Schema.Struct({ total: Schema.Finite, count: Schema.Int, ids: Schema.Array(Schema.String), segments: Schema.Array(Schema.Array(Schema.Finite)), source: Schema.String })"),
}
test("a wider schema cannot bypass closed fold operands through aliases", () => Effect.runPromise(checkContract(
  "only the closed fold program compiles, with or without operand aliases",
  Arbitrary.all({ operand: literals(["items", "initial", "closed"]), alias: Arbitrary.schema(Schema.Boolean), rows: matching(/^[a-z][a-zA-Z]{0,8}$/) }),
  ({ operand, alias, rows }) => Effect.sync(() => {
    const program = operand === "closed" ? FOLD : WIDENED[operand]
    const names = [`${rows}Rows`, `${rows}Seed`]
    const input = alias ? program.replace("const state = Norn.orderedFold", `const ${names[0]} = input.slice.items; const ${names[1]} = input.slice.initial; const state = Norn.orderedFold`)
      .replace("items: input.slice.items, initial: input.slice.initial", `items: ${names[0]}, initial: ${names[1]}`) : program
    return compileModule(input, scope)
  }),
  ({ operand }, result) => Effect.sync(() => {
    assert.equal(result.ok, operand === "closed")
    if (!result.ok) assert(result.diagnostics.some(d => d.code === "NORN-FLOW-TYPE"))
  }),
  { runs: 12, maxShrinks: 4 },
)), 120_000)
