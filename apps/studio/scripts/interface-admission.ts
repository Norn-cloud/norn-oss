import { admitAgents, projectAgents } from "./agent-admission.ts"
import { readFileSync } from "node:fs"
import { join } from "node:path"
import type { Limits } from "../exact/cardinality.ts"
import { admitSegments } from "./control-admission.ts"
import { admitShell, renderRoutes, shellDefinition } from "./shell-admission.ts"
import { admitExplorer } from "./explorer-admission.ts"
import { admitBindings, coverageSurfaces } from "./binding-admission.ts"
import { checkCoverage, readConfig } from "./coverage-admission.ts"
import { admitPanels, renderPanels } from "./panel-admission.ts"
import { workspaceNavigation } from "../exact/navigation.ts"

let admittedCoverage: ReturnType<typeof checkCoverage> | undefined

function admitCoverage(projection:Parameters<typeof coverageSurfaces>[0]) {
  admittedCoverage ??= checkCoverage(readConfig(join(import.meta.dir,"../ui-coverage.json")),coverageSurfaces(projection))
  if (admittedCoverage.failures.length) throw Error("UI coverage refused: " + admittedCoverage.failures.map(d => d.rule + " " + d.subject).slice(0,5).join(", "))
  return admittedCoverage.summary
}

export function admitInterface(dir:string, limits?:Limits, preview = false) {
  const shell = admitShell(dir,shellDefinition(limits))
  const explorer = admitExplorer(dir)
  const bindings = admitBindings(dir)
  const panels = admitPanels(dir)
  const coverage = admitCoverage(bindings.projection)
  for (const space of shell.projection.spaces) {
    for (const preview of [true,false]) workspaceNavigation(shell.projection.spaces,space.id,preview,{})
    for (const app of space.apps) for (const page of app.pages) {
      if (!bindings.projection.some(op => op.name === page.source && op.effect === "read"))
        throw Error("Missing route source "+page.source)
    }
  }
  const template = readFileSync(join(dir,"app.contract"),"utf8")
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
  return {contract,faces,remote:{pages,tools:remote},evidence,shell:shell.projection,explorer:explorer.projection,bindings:bindings.projection,coverage}
}
