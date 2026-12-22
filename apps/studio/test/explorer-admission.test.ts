import { expect, test } from "bun:test"
import { mkdtempSync, rmSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { admitExplorer } from "../scripts/explorer-admission.ts"
import { explorerDefaults, exploreOntology } from "../exact/ontology.ts"
import { ontologyLooks } from "../exact/objects.ts"
import { uiLimits } from "../exact/cardinality.ts"
import type { OntologyType } from "../exact/objects.ts"

const dir = join(import.meta.dir,"../exact")

test("the native explorer object admits every rendered control and preserves its config", () => {
  const result = admitExplorer(dir)
  expect(result.projection).toEqual(explorerDefaults)
  expect(result.laws.total).toBe(30)
  expect(result.laws.byEnforcement.enforced).toBe(30)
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
  const view = exploreOntology(types,uiLimits(),config)
  expect(view.modes.items.map(x => x.id)).toEqual(["Types","Map"])
  expect(view.initial).toBe("asset.B")
  expect(view.tabs.items.find(x => x.id === "Lineage")?.label).toBe("Mappings")
  expect(view.tabs.items.map(x => x.id)).toEqual(["Relationships","Fields","Records","Lineage"])
  expect(view.groupings.items.map(x => x.id)).toEqual(["Links","Source"])
  const island = (layouts: typeof view.layouts, index: number) => layouts[index]?.windows[0]?.islands[0]
  expect(island(view.layouts,0)).toMatchObject({id:"Unlinked",tone:"neutral"})
  expect(island(view.layouts,1)?.tone).toBe(config.palette[0]!)
  const looks = ontologyLooks(types.map(type => type.id))
  for (const item of view.items) expect({icon:item.icon,tone:item.tone}).toEqual({icon:looks.get(item.id)!.icon,tone:looks.get(item.id)!.tone})
  expect(exploreOntology(types,uiLimits(),{...config,selection:"first"}).initial).toBe("asset.A")
  const custom = {...config,palette:[...config.palette].reverse()}
  expect(exploreOntology(types,uiLimits(),custom).items.map(x => x.tone)).toEqual(view.items.map(x => x.tone))
  expect(island(exploreOntology(types,uiLimits(),custom).layouts,1)?.tone).toBe(custom.palette[0]!)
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
