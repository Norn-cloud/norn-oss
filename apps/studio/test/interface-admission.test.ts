import { expect, test } from "bun:test"
import { readFileSync } from "node:fs"
import { join } from "node:path"
import { workspaceNavigation } from "../exact/navigation.ts"
import { admitShell, renderRoutes, shellDefinition } from "../scripts/shell-admission.ts"
import { admitInterface } from "../scripts/interface-admission.ts"
import { admission } from "../scripts/screen-admission.ts"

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
