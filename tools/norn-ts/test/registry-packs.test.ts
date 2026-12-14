import { environment } from "../src/environment.ts"
import { beforeAll, describe, test } from "bun:test"
import assert from "node:assert/strict"
import { existsSync, mkdirSync, readFileSync, readdirSync, rmSync, writeFileSync } from "../src/file-system.ts"
import { join, relative } from "node:path"
import { parseArtifactJson, type Json } from "../src/canonical.ts"
import { compileDefinitionFiles } from "../src/native-compiler.ts"
import { compilePack } from "../src/pack.ts"
import { runExamples, type CompiledExample } from "../src/examples.ts"
import { TOOL_ROOT } from "../src/profile.ts"
import { checker } from "./checker.ts"
import { Effect, checkContract, checkOracle } from "./property.ts"
const REPO = join(TOOL_ROOT, "../..")
const PACK_ROOTS = [join(REPO, "registry/packs"), join(REPO, "fixtures/packs")]
const { CI, NORN_PACKS_UPDATE } = environment("CI", "NORN_PACKS_UPDATE")
if (CI && !checker) assert.fail("Registry admission requires the built WASM checker")
type Artifact = Json & { artifactId: string; kind: string }
function compiledPack(dir: string): { readonly artifacts: Artifact[]; readonly examples: CompiledExample[] } {
  const files = readdirSync(dir).filter(f => f.endsWith(".ts")).sort().map(f => join(dir, f))
  const registryPackagePath = relative(REPO, dir).split("\\").join("/")
  const artifacts: Artifact[] = []
  const examples: CompiledExample[] = []
  for (const result of compileDefinitionFiles(files, path => ({ scope: {}, sourcePath: relative(REPO, path), registryPackagePath }))) {
    if (!result.ok) assert.fail(JSON.stringify(result.diagnostics))
    artifacts.push(...(result.artifacts as Artifact[]))
    examples.push(...result.examples)
  }
  return { artifacts, examples }
}
const allPackDirs = PACK_ROOTS.flatMap(root => readdirSync(root, { withFileTypes: true }).filter(d => d.isDirectory()).map(d => join(root, d.name)).sort())
const packs = allPackDirs.filter(dir => readdirSync(dir).some(f => f.endsWith(".ts")))
const projectPacks = allPackDirs.filter(dir => existsSync(join(dir, "norn.json")) && !packs.includes(dir))
describe("compile registry and fixture packs", () => {
  let compiledPacks: { dir: string; artifacts: Artifact[]; examples: CompiledExample[] }[]
  beforeAll(() => {
    compiledPacks = packs.map(dir => ({ dir, ...compiledPack(dir) }))
  }, 80_000)

  test("checked-in core and REA artifacts are exactly the compiler's output", () => {
    const core = compilePack(join(REPO, "registry/core/src"), { scope: {}, registry: "registry/core", root: REPO })
    if (!core.ok) assert.fail(JSON.stringify(core.failures))
    return Effect.runPromise(checkOracle(
      "each checked-in core artifact is exactly the compiler's output",
      core.artifacts as ReadonlyArray<Artifact>,
      {
        oracle: artifact => Effect.succeed(`${JSON.stringify(artifact, null, 2)}\n`),
        subject: artifact => Effect.sync(() => readFileSync(join(REPO, "registry/core/artifacts", `${artifact.artifactId}.json`), "utf8")),
      },
    ))
  })

  test("registry packs are generated from their typed sources", () => Effect.runPromise(checkOracle(
    "each committed artifact directory is exactly its pack's compiled output",
    compiledPacks.map(pack => ({ ...pack, out: join(pack.dir, "artifacts") })),
    {
      oracle: ({ artifacts }) => Effect.succeed(Object.fromEntries(artifacts.map(artifact => [`${artifact.artifactId}.json`, artifact]))),
      subject: ({ out, artifacts }) => Effect.sync(() => {
        if (NORN_PACKS_UPDATE === "1") {
          mkdirSync(out, { recursive: true })
          for (const file of readdirSync(out)) if (!file.endsWith(".profile.json")) rmSync(join(out, file), { force: true })
          for (const artifact of artifacts) writeFileSync(join(out, `${artifact.artifactId}.json`), `${JSON.stringify(artifact, null, 2)}\n`)
        }
        return Object.fromEntries(readdirSync(out).filter(file => !file.endsWith(".profile.json")).sort()
          .map(file => [file, parseArtifactJson(readFileSync(join(out, file), "utf8"))]))
      }),
    },
  )))

  test("project packs ship a non-empty compiled artifact set", () => Effect.runPromise(checkContract(
    "every norn.json pack carries compiled artifacts",
    projectPacks,
    dir => Effect.sync(() => JSON.parse(readFileSync(join(dir, "compiled/artifacts.json"), "utf8")) as unknown[]),
    (dir, artifacts) => Effect.sync(() => assert(artifacts.length > 0, dir)),
  )))

  test.skipIf(!checker)("the Rust checker admits every registry pack and link", () => Effect.runPromise(checkContract(
    "the registry and fixture packs admit together over the core base with law-clean diagnostics and passing examples",
    [compiledPacks],
    packs => Effect.sync(() => {
    const artifacts = packs.flatMap(pack => pack.artifacts)
    const examples = packs.flatMap(pack => pack.examples)
    const core = join(REPO, "registry/core/artifacts")
    const base = [
      "core.Change.interface.json", "core.Evidence.interface.json", "core.Observation.interface.json", "core.Occurrence.interface.json",
      "core.TaxonomyTerm.entity.json", "core.TimeInterval.interface.json", "identity.BusinessUnit.entity.json", "identity.Directory.interface.json",
      "party.Brand.entity.json", "party.Organization.entity.json", "norn.SourceEvidence.interface.json", "norn.SourceDocument.interface.json",
      "norn.ObservedLinkClaim.entity.json", "core.value_types.entity.json", "std.value_types.entity.json", "core.units.json",
      "core.time.json",
    ].map(name => JSON.parse(readFileSync(join(core, name), "utf8")))
    return { artifacts, examples, checked: checker!.checkArtifactSet(artifacts, { base }) }
    }),
    (_packs, { artifacts, examples, checked }) => Effect.sync(() => {
    if (!checked.admitted) assert.fail(JSON.stringify(checked.diagnostics))
    const laws = new Set(artifacts.filter(a => a.kind === "law").map(a => a.artifactId as string))
    assert(laws.size > 0)
    assert.deepEqual(checked.diagnostics.diagnostics.filter(d => laws.has(d.artifactId ?? "")), [])
    assert.deepEqual(runExamples(checker!, artifacts, examples), [])
    for (const [id, field, labels] of [
      ["org.OrgUnit.kind_is_organization.law", "kind", ["person", "system"]],
      ["time.Calendar.tzdb_version_pinned.law", "tzdb_version", ["2024a"]],
    ] as const) {
      const law = artifacts.find(a => a.artifactId === id)
      assert(law && "payload" in law && checker?.evaluateLaw)
      for (const label of labels) {
        const result: import("../src/checker-abi.ts").LawVerdict = checker.evaluateLaw(law.payload, { [field]: label })
        assert(!result.ok && result.code === "law.example.unsupported" && result.error.includes("outside the law's Core type"))
      }
    }
    }),
  )), 30_000)
})
