import { admitAgents, projectAgents } from "./agent-admission.ts"
import { readdirSync, readFileSync } from "node:fs"
import { join } from "node:path"
import type { Limits } from "../exact/cardinality.ts"
import { admitSegments } from "./control-admission.ts"
import { admitShell, renderRoutes, shellDefinition } from "./shell-admission.ts"
import { admitExplorer } from "./explorer-admission.ts"
import { admitBindings } from "./binding-admission.ts"
import { admitPanels, renderPanels } from "./panel-admission.ts"
import { workspaceNavigation } from "../exact/navigation.ts"

const seam = "\n\0\n"

export function appContracts(dir:string) {
  const parts = readdirSync(dir).filter(file => /^app-[a-z-]+\.contract$/.test(file)).sort()
  return ["app.contract",...parts]
}

export function readAppTemplate(dir:string) {
  return appContracts(dir).map(file => readFileSync(join(dir,file),"utf8")).join(seam)
}

export function splitAppTemplate(dir:string, template:string) {
  const files = appContracts(dir)
  const parts = template.split(seam)
  if (parts.length !== files.length) throw Error("App contract set changed")
  return Object.fromEntries(files.map((file,i) => [file,parts[i]!]))
}

export function admitInterface(dir:string, limits?:Limits, preview = false) {
  const shell = admitShell(dir,shellDefinition(limits))
  const explorer = admitExplorer(dir)
  const bindings = admitBindings(dir)
  const panels = admitPanels(dir)
  for (const space of shell.projection.spaces) {
    for (const preview of [true,false]) workspaceNavigation(shell.projection.spaces,space.id,preview,{})
    for (const app of space.apps) for (const page of app.pages) {
      if (!bindings.projection.some(op => op.name === page.source && op.effect === "read"))
        throw Error("Missing route source "+page.source)
    }
  }
  const template = readAppTemplate(dir)
  const agents = admitAgents(dir,bindings.projection)
  const rendered = renderRoutes(renderPanels(template,panels.projection),shell.projection)
  const {contract,faces,remote} = projectAgents(rendered,agents.projection,preview)
  const controls = admitSegments(dir)
  const decisions = {shell,explorer,bindings,panels,agents,controls}
  const evidence = Object.fromEntries(Object.entries(decisions).map(([name,{policy,receipt,laws}]) =>
    [name,{policy,receipt,laws}]))
  const pages = shell.projection.spaces.flatMap(space => space.apps.flatMap(app => app.pages
    .filter(page => page.audience !== "preview")
    .map(({id,source}) => ({id,owner:app.id,source}))))
  const contracts = splitAppTemplate(dir,contract)
  return {contract:Object.values(contracts).join("\n"),contracts,faces,remote:{pages,tools:remote},evidence,shell:shell.projection,explorer:explorer.projection,bindings:bindings.projection}
}
