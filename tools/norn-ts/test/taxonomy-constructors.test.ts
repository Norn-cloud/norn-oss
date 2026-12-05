import { expect, test } from "bun:test"
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join, resolve } from "node:path"
import { E } from "../src/builder/index.ts"
import { canonicalJson } from "../src/canonical.ts"
import { compileDefinitions } from "../src/native-compiler.ts"
import { TOOL_ROOT } from "../src/profile.ts"
import { checker } from "./checker.ts"

const REPO = resolve(TOOL_ROOT, "../..")
const scope = { orgId: "org_demo", environmentId: "dev" }

test("core.TaxonomyTerm artifact declares governed keys, defaults, and acyclic parent link", () => {
  const art = JSON.parse(readFileSync(join(REPO, "registry/core/artifacts/core.TaxonomyTerm.entity.json"), "utf8"))
  expect(art.artifactId).toBe("core.TaxonomyTerm.entity")
  expect(art.payload.objectType.identity).toEqual([
    { name: "primary", properties: ["id"] },
    { name: "scheme_code", properties: ["scheme", "code"] },
  ])
  expect(art.payload.objectType.properties.find((p: any) => p.id === "active")?.default).toBe(true)
  expect(art.payload.objectType.properties.find((p: any) => p.id === "sort_order")?.constraints).toEqual({ nullable: true })
  expect(art.payload.objectType.links).toEqual([{
    acyclic: true, cardinality: { from: "many", to: "one" },
    description: "Optional enclosing parent term within the taxonomy hierarchy (strictly acyclic).",
    id: "parent", target: "core.TaxonomyTerm",
  }])
})

test("L1/L2 object and vocabulary constructors produce byte-identical IR between TS builder and Rust compiler", () => {
  const dir = mkdtempSync(join(tmpdir(), "norn-l1l2-"))
  try {
    const file = join(dir, "defs.ts")
    const sourcePath = "defs.ts"
    writeFileSync(file, `import { Schema } from "effect"\nimport { Norn } from "@norn/authoring"
const P = Schema.Struct({ id: Schema.String })
export const Tax = Norn.vocabulary({ name: "shop.tax_category", title: "Tax category", version: "0.1.0", values: ["standard", "exempt"], description: "Tax codes." })
export const HoldIface = Norn.interfaceType({ name: "shop.HoldContract", title: "Hold contract", version: "0.1.0", consumption: "linear", properties: P })
export const Obs = Norn.observation({ name: "shop.Reading", title: "Reading", version: "0.1.0", properties: P, identity: ["id"], implements: ["core.Observation", "core.TimeInterval"] })
export const Evt = Norn.economicEvent({ name: "shop.Shipment", title: "Shipment", version: "0.1.0", consumption: "unrestricted", properties: P, identity: ["id"] })
export const Com = Norn.commitment({ name: "shop.OrderLine", title: "Order line", version: "0.1.0", consumption: "linear", properties: P, identity: ["id"] })
export const Res = Norn.resource({ name: "shop.Item", title: "Item", version: "0.1.0", properties: Schema.Struct({ id: Schema.String, tax: Norn.ref("shop.tax_category") }), identity: ["id"] })
export const Agt = Norn.agent({ name: "shop.Party", title: "Party", version: "0.1.0", properties: P, identity: ["id"] })
export const Apr = Norn.approval({ name: "shop.SignOff", title: "Sign off", version: "0.1.0", consumption: "affine", properties: P, identity: ["id"] })
export const Pack = Norn.pack({ id: "shop.pack", title: "Shop", version: "0.1.0", artifacts: [Tax, HoldIface, Obs, Evt, Com, Res, Agt, Apr] })
`)
    const opts = { scope, sourcePath }
    const idProp = [E.property("id", E.text())]
    const idKey = [{ name: "primary", properties: ["id"] }]
    const tsLowered = [
      E.lowerVocabulary(E.vocabulary({ name: "shop.tax_category", title: "Tax category", version: "0.1.0", values: ["standard", "exempt"], description: "Tax codes." }), opts),
      E.lowerEntity(E.interfaceType({ name: "shop.HoldContract", title: "Hold contract", version: "0.1.0", consumption: "linear", properties: idProp }), opts),
      E.lowerEntity(E.observation({ name: "shop.Reading", title: "Reading", version: "0.1.0", properties: idProp, identity: idKey, implements: ["core.Observation", "core.TimeInterval"] }), opts),
      E.lowerEntity(E.economicEvent({ name: "shop.Shipment", title: "Shipment", version: "0.1.0", consumption: "unrestricted", properties: idProp, identity: idKey }), opts),
      E.lowerEntity(E.commitment({ name: "shop.OrderLine", title: "Order line", version: "0.1.0", consumption: "linear", properties: idProp, identity: idKey }), opts),
      E.lowerEntity(E.resource({ name: "shop.Item", title: "Item", version: "0.1.0", properties: [...idProp, E.property("tax", E.ref("shop.tax_category"))], identity: idKey }), opts),
      E.lowerEntity(E.agent({ name: "shop.Party", title: "Party", version: "0.1.0", properties: idProp, identity: idKey }), opts),
      E.lowerEntity(E.approval({ name: "shop.SignOff", title: "Sign off", version: "0.1.0", consumption: "affine", properties: idProp, identity: idKey }), opts),
    ].map((r) => { if (!r.ok) throw new Error(JSON.stringify(r.diagnostics)); return r.artifact })
    const compiled = compileDefinitions(file, opts)
    if (!compiled.ok) throw new Error(JSON.stringify(compiled.diagnostics))
    expect(canonicalJson(compiled.artifacts.slice(0, 8))).toBe(canonicalJson(tsLowered))
    expect((tsLowered[1] as any).payload.interface.consumption).toBe("linear")
    expect((tsLowered[3] as any).payload.objectType.consumption).toBeUndefined()
    expect((tsLowered[4] as any).payload.objectType.consumption).toBe("linear")
    expect((tsLowered[7] as any).payload.objectType.consumption).toBe("affine")
    expect((tsLowered[0] as any).payload.propertyTypes[0].type).toEqual({ kind: "enum", values: [{ value: "standard" }, { value: "exempt" }] })
    expect((tsLowered[0] as any).payload.objectType).toBeUndefined()
    expect(E.lowerVocabulary(E.vocabulary({ name: "bad", title: "Bad", version: "0.1.0", values: [] }), opts).ok).toBe(false)
    for (const blank of ["", "   ", "\uFEFF", "\u0085"]) {
      expect(E.lowerVocabulary(E.vocabulary({ name: "shop.blank", title: "Blank", version: "0.1.0", values: [blank] }), opts).ok).toBe(false)
    }
    const kept = E.lowerVocabulary(E.vocabulary({ name: "shop.keep", title: "Keep", version: "0.1.0", values: [" keep "] }), opts)
    expect(kept.ok && (kept.artifact as any).payload.propertyTypes[0].type.values).toEqual([{ value: " keep " }])
    if (checker) {
      const checked = checker.checkArtifactSet([tsLowered[0], E.lowerEntity(E.objectType({ name: "shop.Sku", title: "Sku", version: "0.1.0", properties: [...idProp, E.property("tax", E.ref("shop.tax_category"))], identity: idKey }), opts).ok ? (E.lowerEntity(E.objectType({ name: "shop.Sku", title: "Sku", version: "0.1.0", properties: [...idProp, E.property("tax", E.ref("shop.tax_category"))], identity: idKey }), opts) as { ok: true; artifact: any }).artifact : null])
      expect(checked.admitted).toBe(true)
    }
  } finally { rmSync(dir, { recursive: true, force: true }) }
})
