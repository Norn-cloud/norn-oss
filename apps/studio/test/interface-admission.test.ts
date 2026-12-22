import { expect, test } from "bun:test"
import { copyFileSync, cpSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { choice, studioModule, workspaceNavigation, type Applet } from "../exact/navigation.ts"
import { automationCatalog } from "../exact/automation.ts"
import { connectors } from "../exact/connectors.ts"
import { installedObjects } from "../exact/objects.ts"
import { installedStudio } from "../exact/studio-access.ts"
import { workspaceScope } from "../exact/dashboard.ts"
import { admitInteraction, admitSegments } from "../scripts/control-admission.ts"
import { admitShell, renderRoutes, shellDefinition } from "../scripts/shell-admission.ts"
import { admitInterface, appContracts, readAppTemplate, splitAppTemplate } from "../scripts/interface-admission.ts"
import { admission, load, uiPack } from "../scripts/screen-admission.ts"

const dir = join(import.meta.dir,"../exact")
const template = readAppTemplate(dir)

test("the native pack rejects clipped and mismatched segments before a theme is applied", () => {
  const theme = readFileSync(join(dir,"app.forma"),"utf8")
  expect(() => admitSegments(dir,theme + "\n  radius.segment: length = 22px")).toThrow("Duplicate length token")
  expect(() => admitSegments(dir,theme.replace("segment.inset: length = 3px",""))).toThrow("integer px token")
  const changes = [["radius.segment","999"],["radius.segmentTrack","20"],["segment.desktop","31"],["segment.compact","43"]]
  for (const [name,value] of changes) {
    const line = theme.split("\n").find(s => s.trimStart().startsWith(name + ":"))!
    const invalid = theme.replace(line,line.replace(/\d+px$/,value + "px"))
    expect(() => admitSegments(dir,invalid)).toThrow("Native admission refused")
  }
  const squared = theme.replace("radius.segment: length = 996px","radius.segment: length = 11px").replace("radius.segmentTrack: length = 999px","radius.segmentTrack: length = 14px")
  expect(squared).not.toBe(theme)
  expect(() => admitSegments(dir,squared)).toThrow("Native admission refused")
},15000)

test("interaction evidence must match the request, content, subject and reachable targets", () => {
  const frame = {
    purpose:"panel" as const, role:"tab", requested:"Fields", selected:"Fields", displayed:"Fields",
    subject:"A", displayed_subject:"A", before:"Relationships", after:"2 fields",
    selected_count:1, targets:4, reachable:4, rows:1, viewport:622, min_height:44, outer:25, inner:22, inset:3,
  }
  expect(admitInteraction(dir,frame).facts.selected).toBe("Fields")
  expect(admitInteraction(dir,{...frame,purpose:"choice",role:"radio",viewport:640,min_height:32}).facts.selected).toBe("Fields")
  for (const change of [{inner:999},{outer:14,inner:11},{rows:2},{min_height:32},{reachable:3},{role:"radio"},{selected_count:2},
    {selected:"Records"},{displayed:"Records"},{displayed_subject:"B"},{after:frame.before}]) {
    expect(() => admitInteraction(dir,{...frame,...change})).toThrow("Native admission refused")
  }
},20000)

test("the complete pack admits together and the renderer covers every mounted page and operation", () => {
  const ui = admitInterface(dir)
  const policy = admission(dir)
  const total = Object.values(ui.evidence).reduce((n,section) => n + section.laws.total,policy.laws.total +
    load(dir,"controls",{actionId:"studio.observe_control",objectType:"studio.ControlObservation"}).laws.total +
    load(dir,"view-page",{actionId:"studio.admit_view_page",objectType:"studio.ViewPage"}).laws.total +
    load(dir,"work-page",{actionId:"studio.admit_work_page",objectType:"studio.WorkPage"}).laws.total)
  expect(policy.pack.laws.total).toBe(total)
  expect(policy.pack.laws.byEnforcement.enforced).toBe(total)
  expect(ui.contract).not.toMatch(/@(route|panel|space)\./)
  expect(ui.contract).toContain('settings=openPreferences, toggleRail=toggleRail, toggleTheme=toggleTheme, railParts=["find"], brand="", panels="")')
  expect(ui.contract).toContain('derive identityReady = current(identity) and !pending(identity) and !failed(identity)')
  expect(ui.contract).toContain('(nav.tab == "operations" or identity.browserTools) and identity.workspacePin != ""')
  expect(ui.contract).toContain('mountedPin == identity.workspacePin')
  expect(ui.contract).toContain('derive chatting = chat != "" and chat == activeId and page.reads.assistant')
  expect(ui.contract).toContain('derive agentReady = identityReady and')
  expect(ui.contract).toContain('derive bookReady = watchingOrders and current(b) and !pending(b) and !failed(b)')
  expect(ui.contract).toContain('b.pin == identity.workspacePin and b.details == orderDetails')
  expect(ui.contract).toContain('agentReady and bookReady and b.connected')
  expect(ui.contract).toContain('derive identityShown = current(identity) and !failed(identity) and mountedPin == identity.workspacePin')
  expect(ui.contract).toContain('derive bookShown = watchingOrders and current(b) and !failed(b) and (b.local or (b.pin == identity.workspacePin and b.details == orderDetails))')
  expect(ui.contract).toContain('derive accessKnown = !c.work.local and !failed(access) and access.pin != "" and access.pin == identity.workspacePin')
  expect(ui.contract).toContain('if !compact and e.name == "work" and bookShown and b.connected')
  expect(ui.contract).toContain('if name == "studio" and accessReady and (!scoped or pending(access))')
  expect(ui.contract).toMatch(/derive studioActive = .*nav.tab == "studio"/)
  expect(ui.contract).toContain('derive inspectingData = studioActive and')
  expect(ui.contract).toContain('else if inspectingData and (e.name == "studio" or e.params.page == data)')
  expect(ui.contract).toContain('orderBook(c.work.local ? identity.pin : identity.workspacePin, orderDetails, locale.lang) when watchingOrders as shape Book')
  expect(ui.contract).toContain("access.pin == identity.workspacePin and access.requested == requestedPage")
  expect(ui.contract).toContain('c.work.local or (identity.browserTools and identity.workspacePin != "")')
  expect(ui.contract).toContain('if expected == "" and section == "Forks"')
  expect(ui.contract).not.toContain('identity.designer and previousStudio.params.page == "Apps"')
  expect(ui.contract).toContain('task reconnectOrders when watchingOrders and failed(b)')
  expect(ui.contract.split('workspaceLabel=(c.work.local ? "" : identity.org)').length - 1).toBe(1)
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

test("installed Studio only advertises successful workspace reads and keeps the selected projection scoped", async () => {
  const {spaces} = shellDefinition()
  const actor = {organization:{id:"org",role:"viewer"},user:{id:"member"},environmentId:"one",
    sessionBinding:{revision:"a".repeat(64),authMethod:"oauth"}}
  const pin = JSON.stringify(workspaceScope(actor))
  const catalog = {version:1,admitted:true,receiptSha256:"b".repeat(64),artifacts:[]}
  const read = async (result:unknown, status:number, connectors:boolean, page:string, after:unknown = actor) => {
    let calls = 0, checks = 0
    const menu = await installedStudio(async (path,init) => {
      expect(init.credentials).toBe("same-origin")
      expect(init.redirect).toBe("error")
      expect(init.cache).toBe("no-store")
      const headers = new Headers(init.headers)
      if (path === "/api/me") {
        expect(headers.get("x-norn-session-projection")).toBe("1")
        return Response.json(checks++ === 0 ? actor : after)
      }
      expect(headers.get("x-norn-expected-org")).toBe("org")
      expect(headers.get("x-norn-expected-env")).toBe("one")
      expect(init.method).toBe("GET")
      if (path === "/api/connectors/status")
        return connectors ? Response.json({gateway:"https://tools.example.test"}) : new Response(null,{status:403})
      expect(path).toBe("/api/host/v1/definitions?orgId=org&environmentId=one")
      calls++
      return Response.json(result,{status})
    },pin,page,spaces)
    expect(calls).toBe(1)
    expect(checks).toBe(2)
    return menu
  }
  const hidden = await read(catalog,403,false,"Ontology")
  expect(hidden.spaces).toEqual([])
  expect(hidden.pins).toEqual([])
  expect(hidden.home).toBe("")
  const source = await read(catalog,404,true,"Ontology")
  expect(source.pages.map(p=>p.id)).toEqual(["Connectors"])
  expect(source.home).toBe("Connectors")
  expect(source.types).toEqual([])
  const app = await read(catalog,200,false,"")
  expect(app.home).toBe("Ontology")
  expect(app.pages.map(p=>p.id)).toEqual(["Data lake","Ontology","Mappings","Lineage"])
  expect(app.spaces.map(s=>s.id)).toEqual(["studio"])
  const directory = await read(catalog,200,true,"@workspace")
  expect(directory.pages).toHaveLength(5)
  expect(directory.types).toEqual([])
  expect(directory.datasets).toEqual([])
  for (const invalid of [{...catalog,admitted:false},{...catalog,version:0},{...catalog,receiptSha256:""},
    {...catalog,artifacts:[{artifact:{scope:{orgId:"other"}}}]},{...catalog,scope:{environmentId:"two"}}])
    await expect(read(invalid,200,false,"Ontology")).rejects.toThrow("Invalid Studio")
  for (const change of [{...actor,user:{id:"other"}},{...actor,environmentId:"two"},
      {...actor,organization:{...actor.organization,id:"other"}},{...actor,organization:{...actor.organization,role:"member"}},
      {...actor,sessionBinding:{...actor.sessionBinding,revision:"d".repeat(64)}}])
    await expect(read(catalog,200,true,"Ontology",change)).rejects.toThrow("Workspace changed")
  await expect(read(catalog,401,true,"Ontology")).rejects.toThrow("Studio unavailable")
  let hosts = 0
  await expect(installedStudio(async path => {
    if (path !== "/api/me") hosts++
    return Response.json(actor)
  },"stale","Ontology",spaces)).rejects.toThrow("Workspace changed")
  const changed = async (path:string) => {
    if (path !== "/api/me") hosts++
    return Response.json({...actor,sessionBinding:{...actor.sessionBinding,revision:"e".repeat(64)}})
  }
  await expect(connectors(changed,pin)).rejects.toThrow("Workspace changed")
  await expect(automationCatalog(changed,pin,"")).rejects.toThrow("Workspace changed")
  await expect(installedObjects(changed,"ops.Order",pin)).rejects.toThrow("Workspace changed")
  expect(hosts).toBe(0)
})

test("renaming a route moves both its sidebar item and its Exact destination", () => {
  const definition = shellDefinition()
  const ontology = definition.spaces[1]!.apps[1]!.pages[0]!
  definition.spaces[1]!.label = "Data tools"
  definition.spaces[1]!.icon = "chart"
  ontology.id = "Relations"
  ontology.label = "Object connections"
  const {projection} = admitShell(dir,definition)
  const nav = workspaceNavigation(projection.spaces,"studio",false,{})
  expect(nav.pages.find(p => p.id === "Relations")?.label).toBe("Object connections")
  const rendered = renderRoutes(template,projection)
  expect(rendered).toContain('id == "studio" ? t("Data tools")')
  expect(rendered).not.toMatch(/(?<!t\()"Data tools"/)
  expect(nav.spaces.find(space => space.id === "studio")?.icon).toBe("symbol:chart")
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

test("the split app contracts render as one template and return file by file", () => {
  const files = appContracts(dir)
  expect(files[0]).toBe("app.contract")
  expect(files.length).toBeGreaterThan(1)
  const {contracts} = admitInterface(dir)
  expect(Object.keys(contracts)).toEqual(files)
  for (const file of files) {
    expect(contracts[file]).not.toMatch(/@(route|space|panel)\./)
    expect(contracts[file]).not.toContain("\0")
  }
  expect(() => splitAppTemplate(dir,template.replace("\n\0\n","\n"))).toThrow("App contract set changed")
},15000)
