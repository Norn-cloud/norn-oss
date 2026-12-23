import { choice, markIcon, navigation, type Applet } from "./navigation.ts"
import type { Section } from "./studio-view.ts"
import { group } from "./workspace-navigation.ts"

const groups = [
  ["applications","Apps","app","indigo",["apps","transfer","page","blocks","views","surfaces"]],
  ["ontology","Model and rules","ontology","emerald",["model","rules","vocabulary","source"]],
  ["mapper","Data","lake","violet",["data","feeds"]],
  ["flows","Workflow","flows","amber",["workflow","declarations","scenarios"]],
  ["access","Access","access","sky",["access","roles","groups"]],
  ["releases","Test and publish","releases","emerald",["test","releases"]],
] as const
const icons: Record<string,string> = {
  apps:"layers",transfer:"mapper",page:"document",surfaces:"dashboards",blocks:"chart",views:"list",model:"ontology",rules:"adjust",vocabulary:"book",source:"document",data:"lake",feeds:"connections",
  workflow:"activity",declarations:"list",scenarios:"history",access:"lock",groups:"people",roles:"bookmark",test:"timer",releases:"send",
}

const ofPage: readonly string[] = ["page","blocks","views","surfaces"]

export function studioNavigation(all: Section[], open?: string) {
  const tools = open === "" ? all.filter(tool => !ofPage.includes(tool.id)) : all
  const pins: Applet[] = []
  for (const [id,label,icon,tone,keys] of groups) {
    const pages = keys.flatMap(key => {
      const current = tools.find(t => t.id === key)
      return current ? [choice(current.label,icons[key]!,tone,current.label,key)] : []
    })
    if (pages.length) pins.push({...group(id,label,markIcon(icon),tone,pages),...(open && id === "applications" ? {about:{label:open,ids:ofPage}} : {})})
  }
  const result = navigation(...pins)
  if (result.pages.length !== tools.length) throw Error("Unbound Studio tool.")
  return result
}
