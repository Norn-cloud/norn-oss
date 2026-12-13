import { currentProcess } from "../../tools/norn-ts/src/runtime-process.ts"
// Run from the repository root with NORN_BIN pointing to the matching native CLI.
import assert from "node:assert/strict"
import { Data, Effect, environment } from "../../tools/norn-ts/src/script-runtime.ts"
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "../../tools/norn-ts/src/file-system.ts"
import { homedir } from "node:os"
import { join, relative, resolve, sep } from "node:path"
import { compileDefinitions } from "../../tools/norn-ts/src/native-compiler.ts"
import { parseArtifactJson } from "../../tools/norn-ts/src/canonical.ts"
import { compilePack } from "../../tools/norn-ts/src/pack.ts"
import { TOOL_ROOT } from "../../tools/norn-ts/src/profile.ts"

const root = resolve(TOOL_ROOT, "../..")
type Entry = { artifactId: string; version: string; provenance: { sourcePath: string }; payload: unknown; dependencies?: { required?: boolean; artifactId: string }[] }
const read = (file: string) => parseArtifactJson(readFileSync(join(root, file), "utf8"))
const write = (file: string, value: unknown, indent?: number) =>
  writeFileSync(join(root, file), JSON.stringify(value, null, indent) + "\n")

// These two captures include unrelated, deliberately different registry revisions.
// Refresh only their snapshot contracts, retaining the original dependency graph.
function refresh(file: string, sources: Record<string, string>) {
  const bundle = read(file) as Entry[]
  const ids = new Set(bundle.map((artifact: { artifactId: string }) => artifact.artifactId))
  for (const [id, pack] of Object.entries(sources)) {
    const path = `registry/${pack}/artifacts/${id}.json`
    const matches = bundle.filter((entry: { artifactId: string }) => entry.artifactId === id)
    assert.equal(matches.length, 1, id)
    const target = matches[0]
    assert(target)
    const origin = id === "core.profile" ? "registry/core/src/constitution.rs" : path
    assert.equal(target.provenance.sourcePath, origin)
    const source = read(path) as Entry
    assert.equal(source.artifactId, id)
    assert.equal(source.version, target.version)
    for (const dep of source.dependencies ?? []) {
      if (dep.required) assert(ids.has(dep.artifactId), dep.artifactId)
    }
    target.payload = source.payload
  }
  writeFileSync(join(root, file), JSON.stringify(bundle))
}

const shared = {
  "core.analytics.RestatementEvidence.interface": "core",
  "core.analytics.Restatement.entity": "core",
  "canon.StockValuation.interface": "packs/canon",
}
export function refreshBundles() {
  refresh("crates/norn-cell/tests/fixtures/mapping-bundle-main-definitions.json", shared)
  refresh("fixtures/demo/explorer/three-systems.definitions.json", {
    ...shared,
    "core.profile": "core",
    "core.TimeInterval.interface": "core",
    ...Object.fromEntries(["Claim", "Commitment", "EconomicEvent", "Hold", "LedgerEffect", "Resource"]
      .map(name => [`core.${name}.interface`, "packs/rea"])),
  })
}

class RefreshError extends Data.TaggedError("RefreshError")<{ message: string }> {}

const refreshStress = Effect.scoped(Effect.gen(function* () {
  const sourcePath = "fixtures/stress/purchase.ts"
  const result = compileDefinitions(join(root, sourcePath), { scope: { orgId: "org_demo", environmentId: "dev" }, sourcePath })
  if (!result.ok) return yield* new RefreshError({ message: JSON.stringify(result.diagnostics) })
  assert.deepEqual(result.warnings, [])
  const dir = yield* Effect.acquireRelease(Effect.sync(() => {
    const scratch = join(homedir(), ".cache/agent-scratch/stress")
    mkdirSync(scratch, { recursive: true })
    return mkdtempSync(join(scratch, "mutant-"))
  }), path => Effect.sync(() => rmSync(path, { recursive: true, force: true })))
  const source = readFileSync(join(root, sourcePath), "utf8").replace(/\r\n/g, "\n")
  const derive = '  derive: [{ field: "rejected", inputRequired: false,\n    expression: Norn.expression(LineInput, x => x.delivered - x.accepted) }],\n'
  assert.equal(source.split(derive).length, 2)
  const mutant = join(dir, "purchase.ts")
  writeFileSync(mutant, source.replace(derive, "").replace('"../../registry/packs/rea/rea"', JSON.stringify(relative(dir, join(root, "registry/packs/rea/rea")).split(sep).join("/"))))
  const compiled = compileDefinitions(mutant, { scope: { orgId: "org_demo", environmentId: "dev" }, sourcePath })
  if (!compiled.ok) return yield* new RefreshError({ message: JSON.stringify(compiled.diagnostics) })
  write("fixtures/stress/purchase.json", result.artifacts)
  write("fixtures/stress/purchase-mutant.json", compiled.artifacts)
}))

if (import.meta.main) await Effect.runPromise(Effect.gen(function* () {
  assert(environment("NORN_BIN").NORN_BIN, "set NORN_BIN to the matching compiler")
  const core = compilePack(join(root, "registry/core/src"), { scope: {}, registry: "registry/core", root })
  if (!core.ok) return yield* new RefreshError({ message: JSON.stringify(core.failures) })
  for (const artifact of core.artifacts) {
    const id = (artifact as { artifactId: string }).artifactId
    assert.match(id, /^[a-zA-Z0-9_.-]+$/)
    write(`registry/core/artifacts/${id}.json`, artifact, 2)
  }
  const source = join(TOOL_ROOT, "fixtures/jewelry/cp1-inventory.source.ts")
  const inventory = compilePack(source, { scope: { orgId: "org_demo", environmentId: "dev" }, root: TOOL_ROOT, modules: [source] })
  if (!inventory.ok) return yield* new RefreshError({ message: JSON.stringify(inventory.failures) })
  write("crates/norn-cell/tests/fixtures/rea-inventory.json", inventory.artifacts, 2)
  const run = yield* Effect.promise(() => Bun.$`NORN_PACKS_UPDATE=1 ${currentProcess().execPath} test tools/norn-ts/test/registry-packs.test.ts`.cwd(root).nothrow())
  if (run.exitCode !== 0) return yield* new RefreshError({ message: "registry-packs failed" })
  yield* refreshStress
  refreshBundles()
}))
