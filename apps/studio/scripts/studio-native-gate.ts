import { existsSync, readFileSync, readdirSync } from "node:fs"
import { join } from "node:path"
import { nativeSurfaceIds, nativeSurfaces, type NativeSurface, type NativeSurfaceId } from "../exact/studio-native-surfaces.ts"
import { planStrings } from "./studio-ui-plan.ts"

export const surfaceWaiver = "--allow-omitted-studio-surfaces"
export type SurfaceFinding = { surface: NativeSurfaceId, file: string, message: string }
export type StudioSources = { contracts: ReadonlyMap<string, string>, modules: ReadonlySet<string>, views: readonly string[], tools: readonly string[], editor: readonly string[] }
type Component = { file: string, name: string, body: string, calls: string[] }

const unquoted = (line: string) => line.replace(/"(?:[^"\\]|\\.)*"/g, "\"\"")
const inert = /^(?:else )?if (?:false|!true)$/

function components(contracts: ReadonlyMap<string, string>) {
  const found = new Map<string, Component>()
  for (const [file, text] of contracts) {
    const imports = new Map<string, string>(), local = new Set<string>(), bodies: Component[] = []
    let current: Component | undefined, dead = -1
    for (const line of text.split("\n")) {
      const use = /^use (.+) from "\.\/([^"]+)"/.exec(line)
      if (use) for (const name of use[1]!.split(",")) imports.set(name.trim(), use[2]!)
      if (/^\S/.test(line)) {
        const name = /^component (\w+)/.exec(line)?.[1]
        current = name ? { file, name, body: "", calls: [] } : undefined
        dead = -1
        if (current) { bodies.push(current); local.add(current.name) }
        continue
      }
      const indent = line.search(/\S/)
      if (!current || indent < 0 || (dead >= 0 && indent > dead)) continue
      dead = inert.test(line.trim()) ? indent : -1
      current.body += line + "\n"
      for (const [, name] of unquoted(line).matchAll(/(?<![\w.])([A-Z]\w*)\(/g)) current.calls.push(name!)
    }
    for (const component of bodies) {
      component.calls = component.calls.flatMap(name => local.has(name) ? file + "#" + name : imports.has(name) ? imports.get(name)! + "#" + name : [])
      found.set(file + "#" + component.name, component)
    }
  }
  return found
}

function reachable(graph: ReadonlyMap<string, Component>, start: string) {
  const seen = new Set<string>(), queue = [start]
  for (let key = queue.pop(); key; key = queue.pop()) {
    if (seen.has(key) || !graph.has(key)) continue
    seen.add(key)
    queue.push(...graph.get(key)!.calls)
  }
  return seen
}

export function checkNativeSources(sources: StudioSources, root = "app.contract#App"): SurfaceFinding[] {
  const graph = components(sources.contracts)
  const live = reachable(graph, root)
  const mounted = [...live].map(key => graph.get(key)!.body).join("\n")
  return nativeSurfaceIds.flatMap(surface => {
    const need: NativeSurface = nativeSurfaces[surface]
    const refuse = (file: string, message: string): SurfaceFinding => ({ surface, file, message })
    const owned = need.components.map(key => graph.get(key)?.body ?? "").join("\n")
    return [
      ...need.components.flatMap(key => {
        const [file, name] = key.split("#") as [string, string]
        if (!graph.has(key)) return [refuse(file, `${name} is missing`)]
        return live.has(key) ? [] : [refuse(file, `${name} is not mounted from ${root}`)]
      }),
      ...need.evidence.filter(id => !owned.includes(JSON.stringify(id))).map(id => refuse(need.components[0]!.split("#")[0]!, `the ${id} control is missing from its native component`)),
      ...need.modules.filter(name => !sources.modules.has(name)).map(name => refuse(name, "the module is missing")),
      ...need.routes.filter(view => !sources.views.includes(view)).map(view => refuse("shell-admission.ts", `the ${view} page is missing from the Studio navigation`)),
      ...need.routes.filter(view => !mounted.includes(`"@route.${view}"`)).map(view => refuse("app.contract", `the ${view} page has no mounted renderer`)),
      ...need.tools.filter(tool => !sources.tools.includes(tool)).map(tool => refuse("workspace-navigation.ts", `the ${tool} tool is missing from the designer navigation`)),
      ...need.tools.filter(tool => !sources.editor.includes(tool)).map(tool => refuse("studio-editor.ts", `the ${tool} tool is missing from the designer`)),
    ]
  })
}

export function checkNativePlan(web: string): SurfaceFinding[] {
  const file = "app.plan"
  const plan = new Set(existsSync(join(web, file)) ? planStrings(readFileSync(join(web, file))) : [])
  return nativeSurfaceIds.flatMap(surface => nativeSurfaces[surface].evidence
    .filter(id => !plan.has(id))
    .map(id => ({ surface, file, message: `the ${id} control is missing from the compiled workspace` })))
}

export async function readStudioSources(root: string): Promise<StudioSources> {
  const exact = join(root, "exact")
  const [{ shellDefinition }, { studioTools }] = await Promise.all([import("./shell-admission.ts"), import("../exact/workspace-navigation.ts")])
  const names = readdirSync(exact)
  return {
    contracts: new Map(names.filter(name => name.endsWith(".contract")).map(name => [name, readFileSync(join(exact, name), "utf8")])),
    modules: new Set(names.filter(name => name.endsWith(".ts"))),
    views: shellDefinition().spaces.flatMap(space => space.apps.flatMap(app => app.pages.map(page => page.view))),
    tools: studioTools,
    editor: Array.from(readFileSync(join(root, "scripts/studio-editor.ts"), "utf8").matchAll(/\btool\("([a-z]+)"/g), match => match[1]!),
  }
}

export function omittedSurfaces(value: string): NativeSurfaceId[] {
  return value.split(",").map(id => {
    if (!nativeSurfaceIds.some(known => known === id)) throw Error(`Unknown Studio surface ${id}. Use ${nativeSurfaceIds.join(", ")}`)
    return id as NativeSurfaceId
  })
}

export function admitSurfaces(findings: SurfaceFinding[], allowOmittedStudioSurfaces: readonly NativeSurfaceId[] = [], warn: (text: string) => void = console.error) {
  const line = ({ surface, file, message }: SurfaceFinding) => `${surface} (${nativeSurfaces[surface].title}): ${file}: ${message}`
  const allowed = new Set(allowOmittedStudioSurfaces)
  const blocked = findings.filter(finding => !allowed.has(finding.surface))
  const waived = findings.filter(finding => allowed.has(finding.surface))
  if (waived.length) warn(`WARNING: ${surfaceWaiver} accepted an incomplete Studio.\n${waived.map(line).join("\n")}`)
  if (blocked.length)
    throw Error(`Native Studio surfaces are missing. Restore each surface and its entry point.\n${blocked.map(line).join("\n")}\nTo ship an audited exception, pass ${surfaceWaiver}=${[...new Set(blocked.map(finding => finding.surface))].join(",")}.`)
}
