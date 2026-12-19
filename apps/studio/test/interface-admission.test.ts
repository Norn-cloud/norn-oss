import { expect, test } from "bun:test"
import { copyFileSync, cpSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { choice, studioModule, workspaceNavigation, type Applet } from "../exact/navigation.ts"
import { admitShell, renderRoutes, shellDefinition } from "../scripts/shell-admission.ts"
import { admitInterface } from "../scripts/interface-admission.ts"
import { admission, load, uiPack } from "../scripts/screen-admission.ts"

const dir = join(import.meta.dir,"../exact")
const template = readFileSync(join(dir,"app.contract"),"utf8")

test("the complete pack admits together and the renderer covers every mounted page and operation", () => {
  const ui = admitInterface(dir)
  const policy = admission(dir)
  const total = Object.values(ui.evidence).reduce((n,section) => n + section.laws.total,policy.laws.total + load(dir,"work-page",{actionId:"studio.admit_work_page",objectType:"studio.WorkPage"}).laws.total)
  expect(policy.pack.laws.total).toBe(total)
  expect(policy.pack.laws.byEnforcement.enforced).toBe(total)
  expect(ui.contract).not.toMatch(/@(route|panel|space)\./)
  expect(ui.contract).toContain('press=openPreferences aria-label=t("Settings") testId="compact-settings"')
  expect(ui.contract).toMatch(/derive watchingOrders = .*\(c.work.local or nav.tab == "operations"\)/)
  expect(ui.contract).toMatch(/derive studioActive = .*nav.tab == "studio"/)
  expect(ui.contract).toContain('derive inspectingData = studioActive and')
  expect(ui.contract).toContain('else if inspectingData and (e.name == "studio" or e.params.page == data)')
  expect(ui.contract).toContain('orderBook(identity.pin) when watchingOrders as shape Book')
  expect(ui.contract).toContain('task reconnectOrders when watchingOrders and failed(b)')
  expect(ui.contract.split('workspaceLabel=(c.work.local ? "" : identity.org)').length - 1).toBe(ui.shell.spaces.length)
  expect(Object.keys(ui.shell.routes)).toHaveLength(14)
  const source = readFileSync(join(dir,"app.ts"),"utf8")
  const handlers = new Set([...source.matchAll(/(?:name === |case )"([^"]+)"/g)].map(m => m[1]!))
  expect(new Set(ui.bindings.map(op => op.name))).toEqual(handlers)
  for (const preview of [true,false]) {
    const pages = ui.shell.spaces.flatMap(s => workspaceNavigation(ui.shell.spaces,s.id,preview,{}).pages)
    expect(pages).toHaveLength(preview ? 12 : 13)
    expect(pages.filter(p => p.owner === "dashboards").map(p => p.id)).toEqual(preview
      ? [ui.shell.routes.drafts] : [ui.shell.routes.views, ui.shell.routes.saved])
    expect(pages.some(p => p.id === ui.shell.routes.views)).toBe(!preview)
    expect(pages.filter(p => p.owner === "ontology").map(p => p.id)).toEqual(["Ontology"])
    expect(pages.some(p => p.id === ui.shell.routes.saved)).toBe(!preview)
    expect(pages.some(p => p.id === ui.shell.routes.drafts)).toBe(preview)
  }
},15000)

test("Studio shows exactly the declared destinations admitted for the current scope", () => {
  const routes = ["Types","Sources","Records","History","Rules","Runs"]
  const entries = routes.map(id => choice(id,"layers","violet"))
  const app = (id: string, pages: Applet["pages"]): Applet =>
    ({id,label:id,icon:"list",tone:"violet",pages,badge:"6",preview:{caption:"Totals",values:[6]}})
  const apps = [app("model",[entries[0]!,entries[1]!,entries[2]!]),app("work",[entries[3]!,entries[4]!,entries[5]!])]
  for (let mask = 0; mask < 2 ** routes.length; mask++) {
    const pages = routes.filter((_,i) => mask & (1 << i))
    const result = studioModule("current",{pin:"current",pages:[...pages,"unknown"]},...apps)
    expect(result.pages.map(p => p.id)).toEqual(pages)
    expect(result.space?.id ?? "").toBe(pages.length ? "studio" : "")
    expect(result.home).toBe(pages[0] ?? "")
    expect(result.pins.flatMap(pin => pin.pageIds)).toEqual(pages)
    for (const pin of result.pins) {
      expect(pin.home).toBe(pin.pages[0]!.id)
      if (pin.pages.length < 3) expect([pin.badge,pin.caption,...pin.marks]).toEqual(["",""])
    }
  }
  for (const pin of [""," ","new-user","new-workspace","new-session"]) {
    const result = studioModule(pin,{pin:"current",pages:routes},...apps)
    expect([result.space,result.home,result.pages.length,result.pins.length]).toEqual([null,"",0,0])
  }
  expect(studioModule("",{pin:"",pages:routes},...apps).space).toBeNull()
  expect(studioModule("current",null,...apps).space).toBeNull()
  expect(studioModule("current",{pin:"current",pages:["Types",""]},...apps).space).toBeNull()
})

test("renaming a route moves both its sidebar item and its Exact destination", () => {
  const definition = shellDefinition()
  const ontology = definition.spaces[1]!.apps[1]!.pages[0]!
  definition.spaces[1]!.label = "Data tools"
  ontology.id = "Relations"
  ontology.label = "Object connections"
  const {projection} = admitShell(dir,definition)
  const nav = workspaceNavigation(projection.spaces,"studio",false,{})
  expect(nav.pages.find(p => p.id === "Relations")?.label).toBe("Object connections")
  const rendered = renderRoutes(template,projection)
  expect(rendered).toContain('text "Data tools"')
  expect(rendered).toContain('data == "Relations"')
  expect(() => renderRoutes(template.replaceAll("@route.ontology","@route.absent"),projection)).toThrow("Unknown renderer")
})

test("wrong audience, audience data, collection renderer, app summary and scope refuse before display", () => {
  const installed = (s:ReturnType<typeof shellDefinition>) => s.spaces.flatMap(space => space.apps)
    .flatMap(app => app.pages).find(page => page.view === "views")!
  const mutations: ((input:ReturnType<typeof shellDefinition>) => void)[] = [
    s => { s.spaces[0]!.apps[2]!.pages[0]!.audience = "both" },
    s => { installed(s).audience = "preview" },
    s => { installed(s).source = "saved" },
    s => { installed(s).presentation = "dashboard" },
    s => { s.spaces[0]!.apps[0]!.pages[1]!.source = "ontology" },
    s => { s.spaces[0]!.apps[0]!.pages[1]!.presentation = "dashboard" },
    s => { s.spaces[0]!.apps[0]!.summary = "fields" },
    s => { const app = s.spaces[1]!.apps[1]!; app.pages.push({...app.pages[0]!,id:"Other"}) },
    s => { s.spaces[1]!.apps.push(s.spaces[0]!.apps.pop()!) },
  ]
  for (const change of mutations) {
    const facts = shellDefinition()
    change(facts)
    expect(() => admitShell(dir,facts)).toThrow("Native admission refused")
  }
  const duplicate = shellDefinition()
  duplicate.spaces[0]!.apps[0]!.pages[1]!.id = "Overview"
  expect(() => admitShell(dir,duplicate)).toThrow("duplicate page route")
},15000)

test("a packed preview keeps its generated limits and refuses a different policy", () => {
  const bundle = mkdtempSync(join(tmpdir(),"studio-generation-"))
  try {
    const build = Bun.spawnSync(["bun",join(dir,"../scripts/open-screen.ts"),"--emit-overview",bundle],
      {env:{...process.env,NORN_UI_GRAPH_NODES:"1"}})
    expect(build.exitCode).toBe(0)
    cpSync(uiPack(dir),uiPack(bundle),{recursive:true})
    for (const name of ["purchasing","drawer"]) {
      const file = name + ".norn.ts"
      copyFileSync(join(dir,file),join(bundle,file))
    }
    expect(admission(bundle).limits.graph).toBe(1)
    const file = join(uiPack(bundle),"exact/preset.norn.ts")
    const changed = readFileSync(file,"utf8").replace("2.0.0","2.0.1")
    writeFileSync(file,changed)
    expect(() => admission(bundle)).toThrow("Preview pack changed")
  } finally { rmSync(bundle,{recursive:true,force:true}) }
},15000)
