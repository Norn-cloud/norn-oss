import { choice, navigation, type Applet } from "./navigation.ts"
import type { Section } from "./studio-view.ts"
import { group } from "./workspace-navigation.ts"

const groups = [
  ["applications","Apps","layers","indigo",["apps","page","blocks","views","surfaces","transfer"]],
  ["ontology","Model and rules","list","emerald",["model","rules","decisions","vocabulary","source"]],
  ["mapper","Data","adjust","violet",["data","feeds"]],
  ["flows","Workflow","activity","amber",["workflow","declarations","scenarios"]],
  ["access","People and duties","bookmark","sky",["people","grants","groups","roles"]],
  ["releases","Test and publish","checkmark","emerald",["test","releases"]],
] as const
const icons: Record<string,string> = {
  apps:"layers",transfer:"layers",page:"list",surfaces:"link",blocks:"chart",views:"list",model:"layers",rules:"adjust",decisions:"list",vocabulary:"list",source:"list",data:"adjust",feeds:"link",
  workflow:"activity",declarations:"list",scenarios:"list",people:"person",grants:"checkmark",groups:"layers",roles:"bookmark",test:"person",releases:"checkmark",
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
