import { expect, test } from "bun:test"
import { mkdtempSync, rmSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { admitExplorer } from "../scripts/explorer-admission.ts"
import { explorerColors, explorerDefaults, exploreOntology, objectTone } from "../exact/ontology.ts"
import { uiLimits } from "../exact/cardinality.ts"
import type { OntologyType } from "../exact/objects.ts"

const dir = join(import.meta.dir,"../exact")

test("the native explorer object admits every rendered control and preserves its config", () => {
  const result = admitExplorer(dir)
  expect(result.projection).toEqual(explorerDefaults)
  expect(result.laws.total).toBe(30)
  expect(result.laws.byEnforcement.enforced).toBe(30)
  expect(explorerDefaults.families.find(x => x.id === "timeentry")?.tone).toBe("emerald")
  expect(explorerDefaults.families.find(x => x.id === "expense")?.tone).toBe("amber")
})

test("Exact consumes admitted explorer tabs, grouping, palette, and selection policy", () => {
  const config = admitExplorer(dir).projection
  const types = [
    {id:"asset.A",label:"A",namespace:"asset",owner:"",manager:"",description:"",sourceDomain:"",
      fields:[],fieldCount:0,interfaces:[],incoming:[],outgoing:[],mappings:[]},
    {id:"asset.B",label:"B",namespace:"asset",owner:"",manager:"asset.A",description:"",sourceDomain:"",
      fields:[],fieldCount:0,interfaces:[],incoming:[],outgoing:[],mappings:[]},
    {id:"asset.C",label:"C",namespace:"asset",owner:"",manager:"",description:"",sourceDomain:"",
      fields:[],fieldCount:0,interfaces:[],incoming:[],outgoing:[],mappings:[]},
  ] satisfies OntologyType[]
  const view = exploreOntology(types,uiLimits(),{},config)
  expect(view.modes.items.map(x => x.id)).toEqual(["Types","Map"])
  expect(view.initial).toBe("asset.B")
  expect(view.tabs.items.find(x => x.id === "Lineage")?.label).toBe("Mappings")
  expect(view.tabs.items.map(x => x.id)).toEqual(["Relationships","Fields","Records","Lineage"])
  expect(view.groupings.items.map(x => x.id)).toEqual(["Links","Source"])
  const links = view.layouts.find(layout => layout.id === "Links")
  expect(links?.windows[0]?.islands[0]).toMatchObject({id:"Unlinked",tone:"neutral"})
  const sources = config.palette.map((_,i)=>({...types[0]!,id:"asset.Group"+i,sourceDomain:"group"+i}))
  const grouped = exploreOntology(sources,uiLimits(),{},config).layouts.find(layout => layout.id === "Source")
  expect(grouped?.windows[0]?.islands.map(island=>island.tone)).toEqual(config.palette)
  expect(view.items.find(x => x.id === "asset.A")?.tone).toBe("gold")
  expect(exploreOntology(types,uiLimits(),{},{...config,selection:"first"}).initial).toBe("asset.A")
  const custom = {...config,palette:[...config.palette].reverse()}
  expect(exploreOntology(types,uiLimits(),{},custom).items.find(x => x.id === "asset.A")?.tone).toBe(custom.palette[6]!)
  expect(objectTone("asset.A",explorerColors(custom))).toBe(custom.palette[6]!)
})

test("mapping definitions cannot be labeled as record lineage", () => {
  const facts = structuredClone(explorerDefaults)
  facts.tabs[3]!.label = "Lineage"
  expect(() => admitExplorer(dir,facts)).toThrow("Native admission refused")
})

test("a second map cannot replace the type directory", () => {
  const facts = structuredClone(explorerDefaults)
  facts.modes.fill("Map")
  expect(() => admitExplorer(dir,facts)).toThrow("Native admission refused")
})

test("duplicate fixed tabs are refused by the native object invariants", () => {
  const facts = structuredClone(explorerDefaults)
  facts.tabs[3] = {...facts.tabs[3]!, id:"Relationships"}
  expect(() => admitExplorer(dir,facts)).toThrow()
})

test("a missing palette member is refused by the native object invariants", () => {
  const facts = structuredClone(explorerDefaults)
  facts.palette.pop()
  expect(() => admitExplorer(dir,facts)).toThrow()
})
