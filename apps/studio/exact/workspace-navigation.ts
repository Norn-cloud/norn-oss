import { roomKinds, queuePage, queues, roomPage, type RoomIndex } from "./studio-rooms-model.ts"
import { choice, navigation, type Applet, type View } from "./navigation.ts"
import type { Section } from "./studio-view.ts"

export type AuthorizedApp = { id:string; title:string; accent:string; space:string; icon:string }

function group(id: string,label: string,icon: string,tone: string,pages: View[],caption = ""): Applet {
  const [first,...rest] = pages
  if (!first) throw Error("Every pinned app needs a page.")
  return {id,label,icon,tone,pages:[first,...rest],...(caption ? {preview:{caption,values:[]}} : {})}
}

export function workNavigation(apps: AuthorizedApp[],designer: boolean, directory?:RoomIndex) {
  const title = directory ? "Action Inbox" : "My work"
  const inbox = choice(title,"inbox","indigo",title,"@inbox")
  const spaceNames = [...new Set(apps.map(app => app.space))]
  const groups = spaceNames.map(name => {
    const pages = apps.filter(a => a.space === name)
    const home = pages[0]!
    const short = Array.from(name.trim())[0]?.toUpperCase() ?? ""
    return {name,pages,home,space:choice(name,home.icon,home.accent,short,"group-" + home.id)}
  })
  const rooms = directory?.rooms.map(r=>{
    const {icon,tone,short} = roomKinds[r.mode]
    return group(roomPage(r.id),r.title,icon,tone,[choice(r.title,icon,tone,short,roomPage(r.id))])
  }) ?? []
  const channels = directory?.spaces.flatMap(space=>{
    const pins = rooms.filter(pin=>directory.rooms.some(r=>r.space===space.id && roomPage(r.id)===pin.id))
    return pins.length ? [{id:"channels-"+space.id,title:space.title,home:pins[0]!.id,pins}] : []
  }) ?? []
  const lanes = directory ? queues.map((q,i)=>{
    const label=q[0]!.toUpperCase()+q.slice(1)
    const icon=["list","activity","timer","checkmark"][i]!
    return group(queuePage(q),label,icon,"indigo",[choice(label,icon,"indigo",label,queuePage(q))])
  }) : []
  const shortcuts = groups.filter(g=>!channels.some(s=>s.title===g.name))
  const spaces = [choice(title,"list","indigo",title,"inbox"),...channels.map(s=>choice(s.title,"layers","sky",s.title,s.id)),...shortcuts.map(g => g.space),
    ...(designer ? [choice("Studio","layers","violet","Studio","studio")] : [])]
  const applet = (app: AuthorizedApp) => group("work-" + app.id,app.title,app.icon,app.accent,
    [choice(app.title,app.icon,app.accent,app.title,app.id)])
  const combined = (channels:Applet[],pages:AuthorizedApp[]) => [
    ...channels.slice(0,1),...pages.map(applet),...channels.slice(1),
  ]
  const workspaces = [
    {id:"inbox",title,home:"@inbox",...navigation(group("inbox",title,"inbox","indigo",[inbox]),...lanes,...combined(rooms,apps))},
    ...channels.map(s=>({id:s.id,title:s.title,home:s.home,...navigation(group("inbox",title,"inbox","indigo",[inbox]),...lanes,
      ...combined(s.pins,apps.filter(app=>app.space===s.title)))})),
    ...shortcuts.map(g => ({id:g.space.id,title:g.name,home:g.home.id,...navigation(...g.pages.map(applet))})),
  ]
  return {spaces,workspaces}
}

const groups = [
  ["applications","Apps","layers","indigo",["apps","page","blocks","views","surfaces","transfer"]],
  ["ontology","Model and rules","list","emerald",["model","rules","decisions","vocabulary","source"]],
  ["mapper","Data","adjust","violet",["data","feeds"]],
  ["flows","Workflow","activity","amber",["workflow","declarations","scenarios"]],
  ["access","People and duties","bookmark","sky",["people","grants","groups","roles"]],
  ["releases","Test and publish","checkmark","emerald",["test","releases"]],
] as const
export const studioTools: readonly string[] = groups.flatMap(([,,,,keys]) => keys)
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
