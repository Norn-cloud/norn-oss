import { beforeAll, describe, expect, test } from "bun:test"
import { existsSync, mkdirSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs"
import { join, relative } from "node:path"
import { parseArtifactJson } from "../src/canonical.ts"
import { compileDefinitionFiles } from "../src/native-compiler.ts"
import { runExamples, type CompiledExample } from "../src/examples.ts"
import { TOOL_ROOT } from "../src/profile.ts"
import { checker } from "./checker.ts"

// Flat packs compile `<pack>/*.ts` -> `artifacts/<id>.json` (NORN_PACKS_UPDATE=1 updates); norn.json packs ship `compiled/artifacts.json`.
const REPO = join(TOOL_ROOT, "../..")
const PACK_ROOTS = [join(REPO, "registry/packs"), join(REPO, "fixtures/packs")]
const update = process.env.NORN_PACKS_UPDATE === "1"

function compiledPack(dir: string): { readonly artifacts: any[]; readonly examples: CompiledExample[] } {
  const files = readdirSync(dir).filter(f => f.endsWith(".ts")).sort().map(f => join(dir, f))
  const registryPackagePath = relative(REPO, dir).split("\\").join("/")
  const artifacts: any[] = []
  const examples: CompiledExample[] = []
  for (const result of compileDefinitionFiles(files, path => ({ scope: {}, sourcePath: relative(REPO, path), registryPackagePath }))) {
    if (!result.ok) throw new Error(JSON.stringify(result.diagnostics))
    artifacts.push(...(result.artifacts as any[]))
    examples.push(...result.examples)
  }
  return { artifacts, examples }
}

const allPackDirs = PACK_ROOTS.flatMap(root => readdirSync(root, { withFileTypes: true }).filter(d => d.isDirectory()).map(d => join(root, d.name)).sort())
const packs = allPackDirs.filter(dir => readdirSync(dir).some(f => f.endsWith(".ts")))
const projectPacks = allPackDirs.filter(dir => existsSync(join(dir, "norn.json")) && !packs.includes(dir))

describe("compile registry and fixture packs", () => {
  let compiledPacks: { dir: string; artifacts: any[]; examples: CompiledExample[] }[]
  // On a 4-vCPU CI VM, shared compilation took 11.7s at p95 over 20 runs.
  // The generation test took 26.7s in CI run 45290410924, so allow 3× that slower run.
  beforeAll(() => {
    compiledPacks = packs.map(dir => ({ dir, ...compiledPack(dir) }))
  }, 80_000)

  test("registry packs are generated from their typed sources", () => {
    for (const { dir, artifacts } of compiledPacks) {
      const out = join(dir, "artifacts")
      if (update) {
        mkdirSync(out, { recursive: true })
        for (const file of readdirSync(out)) {
          if (!file.endsWith(".profile.json")) rmSync(join(out, file), { force: true })
        }
        for (const artifact of artifacts) writeFileSync(join(out, `${artifact.artifactId}.json`), `${JSON.stringify(artifact, null, 2)}\n`)
      }
      const committed = readdirSync(out).filter(f => !f.endsWith(".profile.json")).sort()
      expect(committed).toEqual(artifacts.map(a => `${a.artifactId}.json`).sort())
      for (const artifact of artifacts) expect(parseArtifactJson(readFileSync(join(out, `${artifact.artifactId}.json`), "utf8"))).toEqual(artifact)
    }
    for (const dir of projectPacks) expect(JSON.parse(readFileSync(join(dir, "compiled/artifacts.json"), "utf8")).length).toBeGreaterThan(0)
  })

  // The checker call took 0.87s at p95 in the same 20 CI runs; allow headroom for pack law examples.
  test.skipIf(!checker)("the Rust checker admits every registry pack and link", () => {
    const artifacts = compiledPacks.flatMap(pack => pack.artifacts)
    const examples = compiledPacks.flatMap(pack => pack.examples)
    const core = join(REPO, "registry/core/artifacts")
    // Domain-neutral L1 core only; REA and Place are now compiled as L2 packs in `compiledPacks`.
    const base = [
      "core.Change.interface.json",
      "core.Evidence.interface.json",
      "core.Observation.interface.json",
      "core.Occurrence.interface.json",
      "core.TaxonomyTerm.entity.json",
      "core.TimeInterval.interface.json",
      "identity.BusinessUnit.entity.json",
      "identity.Directory.interface.json",
      "party.Brand.entity.json",
      "party.Organization.entity.json",
      "norn.SourceEvidence.interface.json",
      "norn.SourceDocument.interface.json",
      "norn.ObservedLinkClaim.entity.json",
      "core.value_types.entity.json",
      "std.value_types.entity.json",
      "core.units.json",
      "core.time.json",
    ].map(name => JSON.parse(readFileSync(join(core, name), "utf8")))
    const checked = checker!.checkArtifactSet(artifacts, { base })
    if (!checked.admitted) throw new Error(JSON.stringify(checked.diagnostics))
    const laws = new Set(artifacts.filter(a => a.kind === "law").map(a => a.artifactId as string))
    expect(laws.size).toBeGreaterThan(0)
    expect(checked.diagnostics.diagnostics.filter(d => laws.has(d.artifactId ?? ""))).toEqual([])
    if (examples.length > 0) expect(runExamples(checker!, artifacts, examples)).toEqual([])
  }, 30_000)
})
