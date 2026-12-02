import { describe, expect, test } from "bun:test"
import { readFileSync } from "node:fs"
import { join } from "node:path"
import { CP } from "../src/builder/index.ts"
import { type Json, canonicalJson } from "../src/canonical.ts"
import { compileDefinitions, compileModule } from "../src/native-compiler.ts"
import { TOOL_ROOT } from "../src/profile.ts"
import { checker } from "./checker.ts"

const dir = join(TOOL_ROOT, "fixtures/definitions")
const scope = { orgId: "org_demo", environmentId: "dev" }
const packPath = "tools/norn-ts/fixtures/definitions/pack.source.ts"

function compileFixture(stem: string): ReadonlyArray<Json> {
  const result = compileDefinitions(join(dir, `${stem}.source.ts`), { scope, sourcePath: `tools/norn-ts/fixtures/definitions/${stem}.source.ts` })
  if (!result.ok) throw new Error(JSON.stringify(result.diagnostics, null, 2))
  return result.artifacts
}

function crmPins(crm: ReadonlyArray<Json>): CP.PackPin[] {
  return ["crm.Account.entity", "crm.Contact.entity", "crm.contact.upsert.action", "crm.contact.access.policy"].map(id => {
    const artifact = crm.find(item => (item as { artifactId: string }).artifactId === id)
    if (!artifact) throw new Error(`crm fixture has no ${id}`)
    return CP.pinOf(artifact)
  })
}

function lowered(spec: CP.PackSpec): Json {
  const result = CP.lowerPack(CP.pack(spec), { scope, sourcePath: packPath })
  if (!result.ok) throw new Error(JSON.stringify(result.diagnostics))
  return result.artifact
}

const lawPin: CP.PackPin = { artifactId: "crm.contact.active_only.law", version: "0.1.0", kind: "law" }

test("Norn.pack lowers handles and pins to the golden composition pack", () => {
  const artifacts = compileFixture("pack")
  expect(canonicalJson(artifacts)).toBe(readFileSync(join(dir, "pack.ir.json"), "utf8"))
}, 30_000)

test("the builder writes the same composition pack as the compiler", () => {
  const [compiled] = compileFixture("pack")
  const twin = lowered({
    id: "crm.pack.core", title: "CRM core pack", version: "0.1.0", provides: ["crm.contacts"],
    artifacts: [...crmPins(compileFixture("crm")), lawPin],
  })
  expect(twin).toEqual(compiled!)
}, 30_000)

describe("refused members carry the same code in the compiler and the builder", () => {
  const law = '{ artifactId: "demo.Thing.rule.law", version: "1.0.0", kind: "law" }'
  const source = (id: string, version: string, artifacts: string, prelude = "") =>
    `import { Norn } from "@norn/authoring"\n${prelude}\nexport const P = Norn.pack({ id: "${id}", title: "Pack", version: "${version}", artifacts: [${artifacts}] })\n`
  const pin = { artifactId: "demo.Thing.rule.law", version: "1.0.0", kind: "law" } as const
  const cases: ReadonlyArray<readonly [string, string, CP.PackSpec, string]> = [
    ["duplicate", source("demo.pack.dup", "1.0.0", `${law}, ${law}`), { id: "demo.pack.dup", title: "Pack", version: "1.0.0", artifacts: [pin, pin] }, "NORN-PACK-DUPLICATE"],
    ["range pin", source("demo.pack.range", "1.0.0", '{ artifactId: "demo.Thing.rule.law", version: "~1.0.0", kind: "law" }'),
      { id: "demo.pack.range", title: "Pack", version: "1.0.0", artifacts: [{ ...pin, version: "~1.0.0" }] }, "NORN-PACK-VERSION"],
    ["tagged pack", source("demo.pack.tag", "latest", law), { id: "demo.pack.tag", title: "Pack", version: "latest", artifacts: [pin] }, "NORN-PACK-VERSION"],
    ["self", source("demo.pack.self", "1.0.0", '{ artifactId: "demo.pack.self", version: "1.0.0", kind: "business_pack" }'),
      { id: "demo.pack.self", title: "Pack", version: "1.0.0", artifacts: [{ artifactId: "demo.pack.self", version: "1.0.0", kind: "business_pack" }] }, "NORN-PACK-CYCLE"],
    ["empty", source("demo.pack.empty", "1.0.0", ""), { id: "demo.pack.empty", title: "Pack", version: "1.0.0", artifacts: [] }, "NORN-PACK-MEMBER"],
    ["unknown member", source("demo.pack.unknown", "1.0.0", "Pin", 'const Pin = { artifactId: "demo.Thing.rule.law", version: "1.0.0", kind: "law", note: "x" } as const\n'),
      { id: "demo.pack.unknown", title: "Pack", version: "1.0.0", artifacts: [{ ...pin, note: "x" } as CP.PackPin] }, "NORN-PACK-MEMBER"],
  ]
  for (const [name, text, spec, code] of cases) {
    test(name, () => {
      const compiled = compileModule(text, scope)
      expect(compiled.ok).toBe(false)
      if (!compiled.ok) expect(compiled.diagnostics.map(d => d.code)).toContain(code)
      const built = CP.lowerPack(CP.pack(spec), { scope, sourcePath: packPath })
      expect(built.ok).toBe(false)
      if (!built.ok) expect(built.diagnostics.map(d => d.code)).toEqual([code])
    }, 30_000)
  }
})

test.skipIf(!checker)("the Rust resolver admits exact pins and refuses a wrong version, a missing member and a self-inclusion", () => {
  const crm = compileFixture("crm")
  const pins = crmPins(crm)
  const spec = { id: "crm.pack.core", title: "CRM core pack", version: "0.1.0", artifacts: pins }
  const admitted = checker!.checkArtifactSet([...crm, lowered(spec)])
  expect(admitted.diagnostics.diagnostics).toEqual([])
  expect(admitted.admitted).toBe(true)

  const codes = (pack: Json) => {
    const result = checker!.checkArtifactSet([...crm, pack])
    expect(result.admitted).toBe(false)
    return result.diagnostics.diagnostics.map((d: { code: string }) => d.code)
  }
  const [account, ...rest] = pins
  expect(codes(lowered({ ...spec, artifacts: [{ ...account!, version: "0.2.0" }, ...rest] })))
    .toContain("artifact_set.resolution.version_mismatch")
  expect(codes(lowered({ ...spec, artifacts: [...pins, lawPin] })))
    .toContain("artifact_set.resolution.missing_dependency")
  const selfIncluding = structuredClone(lowered(spec)) as unknown as { payload: { artifacts: CP.PackPin[] } }
  selfIncluding.payload.artifacts.push({ artifactId: "crm.pack.core", version: "0.1.0", kind: "business_pack" })
  expect(codes(selfIncluding as unknown as Json)).toContain("artifact_set.resolution.dependency_cycle")
}, 30_000)
