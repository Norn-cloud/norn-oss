import { expect, test } from "bun:test"
import { copyFileSync, cpSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { workspaceNavigation } from "../exact/navigation.ts"
import { admitShell, renderRoutes, shellDefinition } from "../scripts/shell-admission.ts"
import { admitInteraction, admitSegments } from "../scripts/control-admission.ts"
import { admitInterface } from "../scripts/interface-admission.ts"
import { admission, uiPack } from "../scripts/screen-admission.ts"

const dir = join(import.meta.dir,"../exact")
const template = readFileSync(join(dir,"app.contract"),"utf8")

test("the complete pack admits together and the renderer covers every mounted page and operation", () => {
  const ui = admitInterface(dir)
  const policy = admission(dir)
  const total = Object.values(ui.evidence).reduce((n,section) => n + section.laws.total,policy.laws.total)
  expect(policy.pack.laws.total).toBe(total)
  expect(policy.pack.laws.byEnforcement.enforced).toBe(total)
  expect(ui.contract).not.toMatch(/@(route|panel|space)\./)
  expect(ui.contract).toContain('press=openPreferences aria-label=t("Settings") testId="compact-settings"')
  expect(Object.keys(ui.shell.routes)).toHaveLength(14)
  const source = readFileSync(join(dir,"app.ts"),"utf8")
  const handlers = new Set([...source.matchAll(/(?:name === |case )"([^"]+)"/g)].map(m => m[1]!))
  expect(new Set(ui.bindings.map(op => op.name))).toEqual(handlers)
  for (const preview of [true,false]) {
    const pages = ui.shell.spaces.flatMap(s => workspaceNavigation(ui.shell.spaces,s.id,preview,{}).pages)
    expect(pages).toHaveLength(13)
    expect(pages.some(p => p.id === ui.shell.routes.saved)).toBe(!preview)
    expect(pages.some(p => p.id === ui.shell.routes.drafts)).toBe(preview)
  }
},15000)

test("the native pack rejects clipped and mismatched segments before a theme is applied", () => {
  const theme = readFileSync(join(dir,"app.forma"),"utf8")
  const changes = [["radius.segment","999"],["radius.segmentTrack","20"],["segment.desktop","31"],["segment.compact","43"]]
  for (const [name,value] of changes) {
    const line = theme.split("\n").find(s => s.trimStart().startsWith(name + ":"))!
    const invalid = theme.replace(line,line.replace(/\d+px$/,value + "px"))
    expect(() => admitSegments(dir,invalid)).toThrow("Native admission refused")
  }
},15000)

test("interaction evidence must match the request, content, subject and reachable targets", () => {
  const frame = {
    purpose:"panel" as const, role:"tab", requested:"Fields", selected:"Fields", displayed:"Fields",
    subject:"A", displayed_subject:"A", before:"Relationships", after:"2 fields",
    selected_count:1, targets:4, reachable:4, rows:1, viewport:622, min_height:44, outer:14, inner:11, inset:3,
  }
  expect(admitInteraction(dir,frame).facts.selected).toBe("Fields")
  for (const change of [{inner:999},{rows:2},{min_height:32},{reachable:3},{role:"radio"},{selected_count:2},
    {selected:"Records"},{displayed:"Records"},{displayed_subject:"B"},{after:frame.before}]) {
    expect(() => admitInteraction(dir,{...frame,...change})).toThrow("Native admission refused")
  }
},20000)

test("renaming a route moves both its sidebar item and its Exact destination", () => {
  const definition = shellDefinition()
  const graph = definition.spaces[1]!.apps[1]!.pages[1]!
  definition.spaces[1]!.label = "Data tools"
  graph.id = "Relations"
  graph.label = "Object connections"
  const {projection} = admitShell(dir,definition)
  const nav = workspaceNavigation(projection.spaces,"studio",false,{})
  expect(nav.pages.find(p => p.id === "Relations")?.label).toBe("Object connections")
  const rendered = renderRoutes(template,projection)
  expect(rendered).toContain('text "Data tools"')
  expect(rendered).toContain('e.params.page == "Relations"')
  expect(() => renderRoutes(template.replaceAll("@route.graph","@route.absent"),projection)).toThrow("Unknown renderer")
})

test("wrong audience, audience data, collection renderer, app summary and scope refuse before display", () => {
  const mutations: ((input:ReturnType<typeof shellDefinition>) => void)[] = [
    s => { s.spaces[0]!.apps[2]!.pages[0]!.audience = "both" },
    s => { s.spaces[0]!.apps[0]!.pages[1]!.source = "ontology" },
    s => { s.spaces[0]!.apps[0]!.pages[1]!.presentation = "dashboard" },
    s => { s.spaces[0]!.apps[0]!.summary = "fields" },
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
    for (const name of ["purchasing","cash-desk"]) {
      const file = name + ".norn.ts"
      copyFileSync(join(dir,file),join(bundle,file))
    }
    expect(admission(bundle).limits.graph).toBe(1)
    const file = join(uiPack(bundle),"exact/shell.norn.ts")
    const changed = readFileSync(file,"utf8").replace("1.0.0","1.0.1")
    writeFileSync(file,changed)
    expect(() => admission(bundle)).toThrow("Preview pack changed")
  } finally { rmSync(bundle,{recursive:true,force:true}) }
},15000)
