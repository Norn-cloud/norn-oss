import { choice, navigation, type Applet, type View } from "./navigation.ts"
import type { Section } from "./studio-view.ts"

export type AuthorizedApp = { id:string; title:string; accent:string; space:string; icon:string }

function group(id: string,label: string,icon: string,tone: string,pages: View[],caption = ""): Applet {
  const [first,...rest] = pages
  if (!first) throw Error("Every pinned app needs a page.")
  return {id,label,icon,tone,pages:[first,...rest],...(caption ? {preview:{caption,values:[]}} : {})}
}

export function workNavigation(apps: AuthorizedApp[],designer: boolean) {
  const inbox = choice("My work","list","indigo","My work","@inbox")
  const spaceNames = [...new Set(apps.map(app => app.space))]
  const groups = spaceNames.map(name => {
    const pages = apps.filter(a => a.space === name)
    const home = pages[0]!
    const short = Array.from(name.trim())[0]?.toUpperCase() ?? ""
    return {name,pages,home,space:choice(name,home.icon,home.accent,short,"group-" + home.id)}
  })
  const spaces = [choice("My work","list","indigo","My work","inbox"),...groups.map(g => g.space),
    ...(designer ? [choice("Studio","layers","violet","Studio","studio")] : [])]
  const applet = (app: AuthorizedApp) => group("work-" + app.id,app.title,app.icon,app.accent,
    [choice(app.title,app.icon,app.accent,app.title,app.id)])
  const workspaces = [
    {id:"inbox",title:"My work",home:"@inbox",...navigation(group("inbox","My work","list","indigo",[inbox]),...apps.map(applet))},
    ...groups.map(g => ({id:g.space.id,title:g.name,home:g.home.id,...navigation(...g.pages.map(applet))})),
  ]
  return {spaces,workspaces}
}

const groups = [
  ["applications","Apps","layers","indigo",["apps","page","blocks","views","surfaces","transfer"]],
  ["ontology","Model and rules","list","emerald",["model","rules","decisions","vocabulary","source"]],
  ["mapper","Data","adjust","violet",["data","feeds"]],
  ["flows","Workflow","activity","amber",["workflow","declarations","scenarios"]],
  ["access","People and duties","bookmark","sky",["people","grants","groups","roles"]],
  ["security","Security","lock","rose",["security","separation","markings","disclosure"]],
  ["releases","Test and publish","checkmark","emerald",["test","releases"]],
] as const
const icons: Record<string,string> = {
  apps:"layers",transfer:"layers",page:"list",surfaces:"link",blocks:"chart",views:"list",model:"layers",rules:"adjust",decisions:"list",vocabulary:"list",source:"list",data:"adjust",feeds:"link",
  workflow:"activity",declarations:"list",scenarios:"list",people:"person",grants:"checkmark",groups:"layers",roles:"bookmark",security:"people",separation:"review",markings:"lock",disclosure:"search",test:"person",releases:"checkmark",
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
