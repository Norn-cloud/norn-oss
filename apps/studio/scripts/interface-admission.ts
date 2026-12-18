import { readFileSync } from "node:fs"
import { join } from "node:path"
import type { Limits } from "../exact/cardinality.ts"
import { admitShell, renderRoutes, shellDefinition } from "./shell-admission.ts"
import { admitSegments } from "./control-admission.ts"
import { admitExplorer } from "./explorer-admission.ts"
import { admitBindings } from "./binding-admission.ts"
import { admitPanels, renderPanels } from "./panel-admission.ts"
import { workspaceNavigation } from "../exact/navigation.ts"

export function admitInterface(dir:string, limits?:Limits) {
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
  const template = readFileSync(join(dir,"app.contract"),"utf8")
  const contract = renderRoutes(renderPanels(template,panels.projection),shell.projection)
  const controls = admitSegments(dir)
  const decisions = {shell,explorer,bindings,panels,controls}
  const evidence = Object.fromEntries(Object.entries(decisions).map(([name,{policy,receipt,laws}]) =>
    [name,{policy,receipt,laws}]))
  return {contract,evidence,shell:shell.projection,explorer:explorer.projection,bindings:bindings.projection}
}
