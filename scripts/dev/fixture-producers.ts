import assert from "node:assert/strict"
import { createHash } from "node:crypto"
import { homedir } from "node:os"
import { join, relative, resolve, sep } from "node:path"
import { canonicalJson, parseArtifactJson, toJson } from "../../tools/norn-ts/src/canonical.ts"
import { existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from "../../tools/norn-ts/src/file-system.ts"
import { lowerFlow, type FlowDef } from "../../tools/norn-ts/src/builder/index.ts"
import { compileDefinitionFiles, compileDefinitions, compileFile } from "../../tools/norn-ts/src/native-compiler.ts"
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

export function refreshConstitution(): void {
  const sourcePath = "scripts/demo/constitution.source.ts"
  const line = '    { field: "loss_fine_g", inputRequired: false, expression: Norn.expression(Measurements, x => x.input_fine_g - x.output_fine_g) },\n'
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

const RETAINED_FLOW_IR = new Set(["retry-timer"])

const utf8 = new TextEncoder()
const sha256 = (text: string) => createHash("sha256").update(utf8.encode(text)).digest("hex")

function flowIrDigest(artifacts: readonly unknown[], canonical: string) {
  return {
    artifacts: artifacts.map((entry, index) => {
      assert(typeof entry === "object" && entry !== null && !Array.isArray(entry), `artifact[${index}] must be an object`)
      const record = entry as Record<string, unknown>
      const id = record["artifactId"]
      const kind = record["kind"]
      const version = record["version"]
      if (typeof id !== "string" || typeof kind !== "string" || typeof version !== "string") {
        assert.fail(`artifact[${index}] missing identity fields`)
      }
      return {
        artifactId: id,
        kind,
        sha256: sha256(canonicalJson(entry)),
        version,
      }
    }),
    bytes: utf8.encode(canonical).byteLength,
    sha256: sha256(canonical),
  }
}

export function refreshFlowGoldens(): void {
  const digests: Record<"flows" | "vertical", Record<string, ReturnType<typeof flowIrDigest>>> = {
    flows: {},
    vertical: {},
  }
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
    digests[folder][name] = flowIrDigest(compiled.artifacts, canonical)
    if (RETAINED_FLOW_IR.has(name)) {
      writeFileSync(join(TOOL_ROOT, "fixtures", folder, name) + ".ir.json", compactCanonicalJson(compiled.artifacts))
    }
  }
  writeFileSync(join(TOOL_ROOT, "fixtures/flows/ir-digests.json"), canonicalJson(digests.flows))
  writeFileSync(join(TOOL_ROOT, "fixtures/vertical/ir-digests.json"), canonicalJson(digests.vertical))
}
