import { spawnSync } from "../src/runtime-process.ts"
import { test } from "bun:test"
import assert from "node:assert/strict"
import { Data, Effect } from "effect"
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
import { canonicalJson } from "../src/canonical.ts"
import { compileFile, compileFiles, compileModule, resolveNornBin } from "../src/native-compiler.ts"
import { compilePack, admissionInput } from "../src/pack.ts"
import { TOOL_ROOT } from "../src/profile.ts"
import { checker } from "./checker.ts"

const root = join(TOOL_ROOT, "../..")
const scope = { orgId: "org_demo", environmentId: "dev" }

class OracleMismatch extends Data.TaggedError("OracleMismatch")<{
  readonly law: string
  readonly index: number
  readonly cause: unknown
}> {}

function oracleProperty<H, M, D>(spec: {
  law: string
  histories: Iterable<H>
  model: (history: H) => M
  driver: (history: H) => D
  check: (expected: M, actual: D) => void
}) {
  const histories = Array.from(spec.histories)
  assert(histories.length > 0, spec.law)
  return Effect.forEach(histories, (history, index) => Effect.try({
    try: () => spec.check(spec.model(history), spec.driver(history)),
    catch: cause => new OracleMismatch({ law: spec.law, index, cause }),
  }), { discard: true })
}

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

test.each(["sequence", "route", "typed-failure", "retry-timer", "terminal-fact", "route-message"])("%s has identical builder and source IR and native and WASM admission", name => {
  const vertical = name === "route-message"
  const folder = vertical ? "vertical" : "flows"
  const prefix = join(TOOL_ROOT, "fixtures", folder, name)
  const options = {
    scope: vertical ? { orgId: "tenant_acme", environmentId: "main" } : scope,
    sourcePath: `tools/norn-ts/fixtures/${folder}/${name}.${vertical ? "source" : "flow"}.ts`,
    sourceRoot: root,
  }
  const twins: Record<string, FlowDef> = {
    "sequence": sequence,
    "route": route,
    "typed-failure": typedFailure,
    "retry-timer": retryTimer,
    "terminal-fact": terminalFact,
    "route-message": routeMessage,
  }
  const built = lowerFlow(twins[name]!, options)
  const compiled = compileFile(prefix + ".source.ts", options)
  if (!compiled.ok || !built.ok) assert.fail(JSON.stringify({ compiled, built }))
  const json = canonicalJson(compiled.artifacts)
  assert.equal(json, canonicalJson(built.artifacts))
  assert.equal(json, readFileSync(prefix + ".ir.json", "utf8"))
  parity(compiled.artifacts, {}, true)
}, 30_000)

test.each(["forward", "reverse"])("rejection diagnostics are independent of %s batch order", order => {
  const dir = join(TOOL_ROOT, "corpus/reject")
  const files = readdirSync(dir).filter(f => f.endsWith(".ts")).sort()
  if (order === "reverse") files.reverse()
  const results = compileFiles(files.map(f => join(dir, f)), { scope, sourceRoot: root, sourcePath: "tools/norn-ts/fixtures/flows/corpus.flow.ts" })
  assert.equal(results.length, files.length)
  return Effect.runPromise(oracleProperty({
    law: "each refused construct retains its exact diagnostic and source span",
    histories: files.entries(),
    model: ([, file]) => JSON.parse(readFileSync(join(dir, file.replace(/\.ts$/, ".expected.json")), "utf8")).diagnostics,
    driver: ([i, file]) => {
      const result = results[i]!
      if (result.ok) assert.fail(`admitted ${file}`)
      return result.diagnostics.map(d => ({
        code: d.code, start: `${d.start.line}:${d.start.column}`, end: `${d.end.line}:${d.end.column}`, construct: d.construct,
      }))
    },
    check: (expected, actual) => assert.deepEqual(actual, expected),
  }))
}, 60_000)

test("host imports cannot escape the compiler profile", () => {
  for (const prefix of ["", "effect/", "@norn/authoring/"]) {
    for (let depth = 1; depth <= 4; depth++) {
      const path = prefix + "../".repeat(depth) + "private.ts"
      assert(!compileModule(`import x from "${path}"`, scope).ok, path)
    }
  }
}, 30_000)

test.each([
  ["governed-create", "cell"], ["delivery-race", "cell"], ["custody-transfer", "cell"],
  ["action-writer", "kernel"], ["refusal-access", "api"],
] as const)("%s typed definitions agree with the %s contract", (name, crate) => {
  const fixture = join(TOOL_ROOT, "fixtures", crate === "api" ? "host" : "decisions", name + ".source.ts")
  const pack = compilePack(fixture, { scope, root: crate === "api" ? TOOL_ROOT : root, modules: [fixture] })
  if (!pack.ok) assert.fail(JSON.stringify(pack.failures))
  assert.deepEqual(pack.artifacts, JSON.parse(readFileSync(join(root, `crates/norn-${crate}/tests/fixtures/${name}.json`), "utf8")))
  if (name !== "governed-create") return
  for (const derive of [true, false]) for (const independent of [true, false]) {
    const artifacts = structuredClone(pack.artifacts)
    const payload = (id: string) => (artifacts.find(a => (a as { artifactId: string }).artifactId === id) as { payload: Record<string, unknown> }).payload
    if (!derive) delete payload("ledger.invoice.submit.action").derive
    if (!independent) payload("ledger.invoice.approve.action").independentOf = ["tax_code"]
    const input = admissionInput(artifacts, [])
    const codes = parity(input.artifacts, input.context, derive && independent).diagnostics.diagnostics.map(d => d.code)
    if (!derive) assert(codes.includes("artifact_set.action.target_not_writable"))
    if (!independent) assert(codes.includes("artifact_set.action.independent_actor"))
  }
}, 60_000)

test.each([
  ["decisions/ordered-fold", "typed-ordered-fold"],
  ["jewelry/cp3-folds", "jewelry-folds"],
] as const)("the %s compiler output matches the Rust fold evaluator input", (source, golden) => {
  const fixture = join(TOOL_ROOT, "fixtures", source + ".source.ts")
  const jewelry = golden === "jewelry-folds"
  const modules = jewelry ? [join(TOOL_ROOT, "fixtures/stock/stock.source.ts"), fixture] : [fixture]
  const pack = compilePack(fixture, { scope, root, modules })
  if (!pack.ok) assert.fail(JSON.stringify(pack.failures))
  const artifacts = jewelry ? pack.artifacts.filter(a => a && typeof a === "object" && "namespace" in a && a.namespace === "jewelry") : pack.artifacts
  const expected = readFileSync(join(root, "crates/norn-expr/tests/fixtures/decision", golden + ".json"), "utf8")
  assert.equal(canonicalJson(artifacts), canonicalJson(JSON.parse(expected)))
}, 60_000)

test.each(["items", "initial"])("a wider %s schema cannot bypass closed fold operands through aliases", operand => {
  const source = readFileSync(join(TOOL_ROOT, "fixtures/decisions/ordered-fold.source.ts"), "utf8")
  const widened = operand === "items"
    ? source.replace("items: Schema.Array(Item)", "items: Schema.Array(Schema.Struct({ id: Schema.String, amount: Schema.Finite, source: Schema.String }))")
    : source.replace("initial: State", "initial: Schema.Struct({ total: Schema.Finite, count: Schema.Int, ids: Schema.Array(Schema.String), segments: Schema.Array(Schema.Array(Schema.Finite)), source: Schema.String })")
  for (const program of [source, widened]) for (const alias of [true, false]) {
    const input = alias ? program.replace("const state = Norn.orderedFold", "const rows = input.slice.items; const seed = input.slice.initial; const state = Norn.orderedFold")
      .replace("items: input.slice.items, initial: input.slice.initial", "items: rows, initial: seed") : program
    const result = compileModule(input, scope)
    assert.equal(result.ok, program === source)
    if (!result.ok) assert(result.diagnostics.some(d => d.code === "NORN-FLOW-TYPE"))
  }
}, 60_000)
