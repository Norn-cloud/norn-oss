import assert from "node:assert/strict"
import { createHash } from "node:crypto"
import { homedir } from "node:os"
import { join, relative, resolve, sep } from "node:path"
import { canonicalJson, parseArtifactJson, toJson } from "../../tools/norn-ts/src/canonical.ts"
import { existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from "../../tools/norn-ts/src/file-system.ts"
import { and, binary, call, eq, gt, lit, lowerCore, lt, ref, type Binding } from "../../tools/norn-ts/src/builder/expr.ts"
import { coreConstBool, coreConstText, type CoreWireProgram } from "../../tools/norn-ts/src/builder/core-program.ts"
import { boolean, integer, text } from "../../tools/norn-ts/src/builder/schema.ts"
import { lowerFlow, type FlowDef } from "../../tools/norn-ts/src/builder/index.ts"
import { compileDefinitionFiles, compileDefinitions, compileFile } from "../../tools/norn-ts/src/native-compiler.ts"
import ask from "../../tools/norn-ts/fixtures/flows/ask.builder.ts"
import melt from "../../tools/norn-ts/fixtures/flows/melt.builder.ts"
import guard, { questionGuard } from "../../tools/norn-ts/fixtures/flows/question-guard.builder.ts"
import pinnedTimer from "../../tools/norn-ts/fixtures/flows/pinned-timer.builder.ts"
import retryTimer from "../../tools/norn-ts/fixtures/flows/retry-timer.builder.ts"
import route from "../../tools/norn-ts/fixtures/flows/route.builder.ts"
import sequence from "../../tools/norn-ts/fixtures/flows/sequence.builder.ts"
import terminalFact from "../../tools/norn-ts/fixtures/flows/terminal-fact.builder.ts"
import typedFailure from "../../tools/norn-ts/fixtures/flows/typed-failure.builder.ts"
import routeMessage from "../../tools/norn-ts/fixtures/vertical/route-message.builder.ts"
import { artifactId, compilePack } from "../../tools/norn-ts/src/pack.ts"
import { TOOL_ROOT } from "../../tools/norn-ts/src/profile.ts"

export const root = resolve(TOOL_ROOT, "../..")
export const demoScope = { orgId: "org_demo", environmentId: "dev" } as const

export const read = (file: string) => parseArtifactJson(readFileSync(join(root, file), "utf8"))

const compactCanonicalJson = (value: unknown) => `${JSON.stringify(toJson(value))}\n`

const layouts: readonly ((value: unknown) => string)[] = [
  canonicalJson,
  compactCanonicalJson,
  value => `${JSON.stringify(value, null, 2)}\n`,
  value => `${JSON.stringify(value)}\n`,
  value => JSON.stringify(value),
]

export function layoutOf(file: string): (value: unknown) => string {
  const path = join(root, file)
  if (file.startsWith("crates/")) return compactCanonicalJson
  if (file.startsWith("registry/") || !existsSync(path)) return canonicalJson
  const text = readFileSync(path, "utf8")
  const value = parseArtifactJson(text)
  return layouts.find(layout => layout(value) === text) ?? canonicalJson
}

export function writeLike(file: string, value: unknown): void {
  writeFileSync(join(root, file), layoutOf(file)(value))
}

function scratchDir(name: string): string {
  const scratch = join(homedir(), ".cache/agent-scratch", name)
  mkdirSync(scratch, { recursive: true })
  return mkdtempSync(join(scratch, "mutant-"))
}

function withMutant<A>(name: string, sourcePath: string, cut: string, build: (mutant: string) => A): A {
  const source = readFileSync(join(root, sourcePath), "utf8").replace(/\r\n/g, "\n")
  assert.equal(source.split(cut).length, 2, `${sourcePath}: mutation anchor must occur once`)
  const dir = scratchDir(name)
  const mutant = join(dir, sourcePath.split("/").at(-1) ?? "mutant.ts")
  const rea = JSON.stringify(relative(dir, join(root, "registry/packs/rea/rea")).split(sep).join("/"))
  writeFileSync(mutant, source.replace(cut, "").replace('"../../registry/packs/rea/rea"', rea))
  const result = build(mutant)
  rmSync(dir, { recursive: true, force: true })
  return result
}

function definitions(file: string, sourcePath: string) {
  const result = compileDefinitions(file, { scope: demoScope, sourcePath })
  if (!result.ok) assert.fail(`${sourcePath}: ${JSON.stringify(result.diagnostics)}`)
  assert.deepEqual(result.warnings, [], `${sourcePath} compiled with warnings`)
  return result.artifacts
}

export function refreshStress(): void {
  const sourcePath = "fixtures/stress/purchase.ts"
  const derive = '  derive: [{ field: "rejected", inputRequired: false,\n    expression: Norn.expression(LineInput, x => x.delivered - x.accepted) }],\n'
  const artifacts = definitions(join(root, sourcePath), sourcePath)
  const mutant = withMutant("stress", sourcePath, derive, file => definitions(file, sourcePath))
  writeLike("fixtures/stress/purchase.json", artifacts)
  writeLike("fixtures/stress/purchase-mutant.json", mutant)
}

export function refreshInventory(): void {
  const source = join(TOOL_ROOT, "fixtures/jewelry/cp1-inventory.source.ts")
  const inventory = compilePack(source, { scope: demoScope, root: TOOL_ROOT, modules: [source] })
  if (!inventory.ok) assert.fail(JSON.stringify(inventory.failures))
  const text = JSON.stringify(inventory.artifacts)
  assert(!text.includes("core.Conversion") && !text.includes("actor.subjectId"), "stock closure must stay independent of jewelry conversion")
  writeLike("crates/norn-cell/tests/fixtures/rea-inventory.json", inventory.artifacts)
}

export function refreshJewelryDemo(): void {
  const sourcePath = "scripts/demo/jewelry.source.ts"
  const artifacts = definitions(join(root, sourcePath), sourcePath)
  assert(artifacts.length > 0, `${sourcePath} produced no artifacts`)
  writeLike("crates/norn-checker/tests/fixtures/jewelry_demo.json", artifacts)
}

export function refreshRetailPrograms(): void {
  const scope = new Map<string, Binding>([
    ["quantity", { zen: "input.quantity", schema: integer }],
    ["unitCost", { zen: "input.unitCost", schema: integer }],
    ["total", { zen: "input.total", schema: integer }],
    ["supplierTier", { zen: "input.supplierTier", schema: text() }],
    ["requestId", { zen: "input.requestId", schema: text() }],
  ])
  const cancel = "fixtures/ir/retail-cancel-reorder.action.json"
  const action = read(cancel) as { payload: { preconditions: unknown[] } }
  assert.equal(action.payload.preconditions.length, 1)
  action.payload.preconditions = [lowerCore(gt(call("len", ref("requestId")), lit(0)), scope)]
  writeFileSync(join(root, cancel), compactCanonicalJson(action))

  const path = "fixtures/ir/retail-reorder-routing.rule.json"
  type Row = { _id: string; c_total?: unknown; o_route: unknown; o_review?: unknown }
  type Content = { expressions: { id: string; value: unknown }[]; statements: { id: string; condition: unknown; isDefault?: boolean }[]; rules: Row[] }
  const rule = read(path) as { payload: { graph: { nodes: { id: string; content: Content }[] } } }
  const node = (id: string) => {
    const found = rule.payload.graph.nodes.find(n => n.id === id)
    assert(found, id)
    return found.content
  }
  const [total] = node("totals").expressions
  assert(total?.id === "e1")
  total.value = lowerCore(binary("*", ref("quantity"), ref("unitCost")), scope)
  const [preferred, other] = node("tier").statements
  assert(preferred?.id === "preferred" && other?.id === "other")
  preferred.condition = lowerCore(eq(ref("supplierTier"), lit("preferred")), scope)
  other.condition = coreConstBool(true)
  other.isDefault = true
  const [large, standard] = node("preferred_table").rules
  const [anyTier] = node("other_table").rules
  assert(large?._id === "large" && standard?._id === "standard" && anyTier?._id === "any")
  const comparison = lowerCore(gt(ref("total"), lit(10000)), scope)
  const [input, ...rest] = comparison.body.lets
  assert(input?.op.kind === "read" && input.op.path.property === "total")
  large.c_total = {
    params: [{ name: "$", ty: input.ty }],
    body: { ...comparison.body, lets: [{ ...input, op: { kind: "param", param: 0 } }, ...rest] },
  } satisfies CoreWireProgram
  large.o_route = coreConstText("approval")
  large.o_review = coreConstBool(true)
  delete standard.c_total
  standard.o_route = coreConstText("auto")
  standard.o_review = coreConstBool(false)
  delete anyTier.c_total
  anyTier.o_route = coreConstText("buyer_review")
  writeFileSync(join(root, path), compactCanonicalJson(rule))
}

export function refreshGradeGuards(): void {
  const path = "crates/norn-checker-wasm/tests/parity/cases.json"
  const corpus = read(path) as { cases: { name: string; artifactsText: string }[] }
  const probe = corpus.cases.find(c => c.name === "derived-checks-seeded-bugs")
  assert(probe)
  const raw = readFileSync(join(root, path), "utf8")
  const original = JSON.stringify(probe.artifactsText)
  assert.equal(raw.split(original).length, 2)
  const artifacts = JSON.parse(probe.artifactsText)
  const [close, archive] = artifacts[0].payload.objectType.lifecycles[0].transitions
  assert(close.id === "close" && archive.id === "archive")
  const scope = new Map<string, Binding>([
    ["urgent", { zen: "self.urgent", schema: boolean }],
    ["amount", { zen: "self.amount", schema: { type: "number", nornType: { kind: "decimal", scale: 2 } } }],
  ])
  close.guards = [lowerCore(eq(ref("urgent"), lit(false)), scope)]
  archive.guards = [lowerCore(and(gt(ref("amount"), lit(5)), lt(ref("amount"), lit(3))), scope)]
  writeFileSync(join(root, path), raw.replace(original, () => JSON.stringify(JSON.stringify(artifacts))))
}

export function refreshSalesOrderGuard(): void {
  const field = "so_number"
  const guard = lowerCore(gt(call("len", ref(field)), lit(0)), new Map([[field, { zen: "input.so_number", schema: text() }]]))
  const file = "fixtures/ir/commerce-sales-order-submit-invoice.action.json"
  const action = read(file) as { payload: { preconditions: unknown[] } }
  assert.equal(action.payload.preconditions.length, 1)
  action.payload.preconditions = [guard]
  writeLike(file, action)
}

export function refreshConstitution(): void {
  const sourcePath = "scripts/demo/constitution.source.ts"
  const line = readFileSync(join(root, sourcePath), "utf8").split(/\r?\n/).find(row => row.includes('field: "loss_fine_g"'))
  assert(line, "missing loss derivation")
  const withLoss = definitions(join(root, sourcePath), sourcePath)
  const withoutLoss = withMutant("constitution", sourcePath, line, file => definitions(file, sourcePath))
  const contracts = (artifacts: typeof withLoss) => canonicalJson(artifacts.filter(a => artifactId(a) !== "constitution.melt.convert.action"))
  assert.equal(contracts(withoutLoss), contracts(withLoss), "only the convert action may differ between the loss variants")
  assert.notEqual(canonicalJson(withLoss), canonicalJson(withoutLoss), "the loss writer must change the convert action")
  assert.equal(canonicalJson(definitions(join(root, sourcePath), sourcePath)), canonicalJson(withLoss), "constitution compile must be deterministic")
  writeLike("crates/norn-cell/tests/fixtures/constitution.json", { withLoss, withoutLoss })
}

export function refreshCore(): void {
  const core = compilePack(join(root, "registry/core/src"), { scope: {}, registry: "registry/core", root })
  if (!core.ok) assert.fail(JSON.stringify(core.failures))
  for (const artifact of core.artifacts) {
    const id = artifactId(artifact)
    assert.match(id, /^[\w.-]+$/)
    const file = `registry/core/artifacts/${id}.json`
    assert(existsSync(join(root, file)), `${file}: regeneration must not introduce artifact ids`)
    writeLike(file, artifact)
  }
}

const PACK_ROOTS = ["registry/packs", "fixtures/packs"] as const

export function refreshPacks(): void {
  for (const base of PACK_ROOTS) {
    const dirs = readdirSync(join(root, base), { withFileTypes: true }).filter(d => d.isDirectory()).map(d => `${base}/${d.name}`).sort()
    for (const dir of dirs) {
      const files = readdirSync(join(root, dir)).filter(f => f.endsWith(".ts")).sort().map(f => join(root, dir, f))
      if (files.length === 0) continue
      const artifacts = compileDefinitionFiles(files, path => ({ scope: {}, sourcePath: relative(root, path), registryPackagePath: dir })).flatMap(result => {
        if (!result.ok) assert.fail(`${dir}: ${JSON.stringify(result.diagnostics)}`)
        return [...result.artifacts]
      })
      const committed = readdirSync(join(root, dir, "artifacts")).filter(f => f.endsWith(".json") && !f.endsWith(".profile.json")).sort()
      assert.deepEqual(artifacts.map(a => `${artifactId(a)}.json`).sort(), committed, `${dir}: regeneration must keep the artifact id set`)
      for (const artifact of artifacts) writeLike(`${dir}/artifacts/${artifactId(artifact)}.json`, artifact)
    }
  }
}

const FLOW_TWINS: Readonly<Record<string, FlowDef>> = {
  "sequence": sequence,
  "route": route,
  "typed-failure": typedFailure,
  "retry-timer": retryTimer,
  "terminal-fact": terminalFact,
  "route-message": routeMessage,
}

function changes(base: unknown, next: unknown, path = ""): Record<string, unknown> {
  if (compactCanonicalJson(base) === compactCanonicalJson(next)) return {}
  if (base && next && typeof base === "object" && typeof next === "object"
      && Array.isArray(base) === Array.isArray(next)
      && JSON.stringify(Object.keys(base).sort()) === JSON.stringify(Object.keys(next).sort())) {
    const before = new Map(Object.entries(base))
    return Object.fromEntries(Object.entries(next).flatMap(([key, value]) =>
      Object.entries(changes(before.get(key), value, path + "/" + key.replaceAll("~", "~0").replaceAll("/", "~1")))))
  }
  return { [path]: next }
}

export function refreshHostedFlows(): void {
  for (const [name, flow] of Object.entries({ ask, melt, "question-guard": guard, "pinned-timer": pinnedTimer })) {
    const sourcePath = `tools/norn-ts/fixtures/flows/${name}.builder.ts`
    const built = lowerFlow(flow, { scope: demoScope, sourcePath, sourceRoot: root })
    if (!built.ok) assert.fail(JSON.stringify(built.diagnostics))
    const base = join(TOOL_ROOT, "fixtures", "flows", name)
    writeFileSync(base + ".ir.json", compactCanonicalJson(built.artifacts))
    if (name === "question-guard") {
      const variants = Object.fromEntries((["pin", "status", "unit"] as const).map(key => {
        const variant = lowerFlow(questionGuard(key), { scope: demoScope, sourcePath, sourceRoot: root })
        if (!variant.ok) assert.fail(JSON.stringify(variant.diagnostics))
        return [key, changes(toJson(built.artifacts), toJson(variant.artifacts))]
      }))
      writeFileSync(base + ".variants.json", compactCanonicalJson(variants))
    }
    if (name !== "pinned-timer") writeFileSync(base + ".sourcemap.json", canonicalJson(built.sourceMap))
  }
}

export function refreshFlowGoldens(): void {
  refreshHostedFlows()
  for (const [name, twin] of Object.entries(FLOW_TWINS)) {
    const vertical = name === "route-message"
    const folder = vertical ? "vertical" : "flows"
    const options = {
      scope: vertical ? { orgId: "tenant_acme", environmentId: "main" } : demoScope,
      sourcePath: `tools/norn-ts/fixtures/${folder}/${name}.${vertical ? "source" : "flow"}.ts`,
      sourceRoot: root,
    }
    const built = lowerFlow(twin, options)
    const builtRepeat = lowerFlow(twin, options)
    const compiled = compileFile(join(TOOL_ROOT, "fixtures", folder, name) + ".source.ts", options)
    if (!compiled.ok || !built.ok || !builtRepeat.ok) assert.fail(`${name}: ${JSON.stringify({ compiled, built, builtRepeat })}`)
    const canonical = canonicalJson(compiled.artifacts)
    assert.equal(canonical, canonicalJson(built.artifacts), `${name}: typed source and builder twin must lower identically`)
    assert.equal(canonical, canonicalJson(builtRepeat.artifacts), `${name}: builder lowering must be deterministic`)
    const base = join(TOOL_ROOT, "fixtures", folder, name)
    writeFileSync(base + ".ir.sha256", createHash("sha256").update(canonical).digest("hex") + "\n")
  }
}
