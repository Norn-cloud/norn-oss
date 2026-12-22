import { choice, navigation, type Applet } from "./navigation.ts"
import type { Section } from "./studio-view.ts"
import { group } from "./workspace-navigation.ts"

const groups = [
  ["applications","Apps","layers","indigo",["apps","page","blocks","views","surfaces","transfer"]],
  ["ontology","Model and rules","ontology","emerald",["model","rules","decisions","vocabulary","source"]],
  ["mapper","Data","lake","violet",["data","feeds","answers"]],
  ["flows","Workflow","flows","amber",["workflow","declarations","scenarios"]],
  ["access","People and duties","people","sky",["people","grants","groups","roles"]],
  ["releases","Test and publish","review","emerald",["test","releases"]],
] as const
const icons: Record<string,string> = {
  apps:"layers",transfer:"mapper",page:"document",surfaces:"dashboards",blocks:"chart",views:"list",model:"ontology",rules:"adjust",decisions:"review",vocabulary:"book",source:"document",data:"lake",feeds:"connections",answers:"filter",
  workflow:"activity",declarations:"list",scenarios:"history",people:"person",grants:"lock",groups:"people",roles:"bookmark",test:"timer",releases:"send",
}

export function studioNavigation(tools: Section[]) {
  const pins: Applet[] = []
  for (const [id,label,icon,tone,keys] of groups) {
    const pages = keys.flatMap(key => {
      const current = tools.find(t => t.id === key)
      return current ? [choice(current.label,icons[key]!,tone,current.label,key)] : []
    })
    if (pages.length) pins.push(group(id,label,icon,tone,pages))
  }
  const result = navigation(...pins)
  if (result.pages.length !== tools.length) throw Error("Unbound Studio tool.")
  return result
}
