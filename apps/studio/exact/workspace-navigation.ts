import { choice, markIcon, navigation, type Applet, type AppMark, type View } from "./navigation.ts"

export type AuthorizedPage = { id:string; title:string; accent:string; app:string; icon:string }
export type WorkPlaces = { apps: readonly { id:string; label:string; icon:AppMark | ""; space:string }[]; spaces: readonly { id:string; label:string; icon:string }[] }
export type WorkLabels = { work:string; studio:string; space:string }

export function group(id: string,label: string,icon: string,tone: string,pages: View[],caption = ""): Applet {
  const [first,...rest] = pages
  if (!first) throw Error("Every pinned app needs a page.")
  return {id,label,icon,tone,pages:[first,...rest],...(caption ? {preview:{caption,values:[]}} : {})}
}

export function workNavigation(pages: readonly AuthorizedPage[],places: WorkPlaces,designer: boolean,labels: WorkLabels = {work:"My work",studio:"Studio",space:"Work"}) {
  const mine = group("inbox",labels.work,markIcon("work"),"indigo",[choice(labels.work,"inbox","indigo",labels.work,"@inbox")])
  const apps = places.apps.flatMap(app => {
    const own = pages.filter(page => page.app === app.id), first = own[0]
    return first ? [{space:app.space,applet:group("work-" + app.id,app.label,markIcon(app.icon || undefined),first.accent,
      own.map(page => choice(page.title,page.icon,page.accent,page.title,page.id)))}] : []
  })
  const placed = new Set(apps.map(app => app.space))
  const known = places.spaces.filter(space => placed.has(space.id))
  const open = known.length ? known : [{id:"work",label:labels.space,icon:"spaces"}]
  const workspaces = open.map((space,at) => {
    const menu = navigation(...(at ? [] : [mine]),...apps.filter(app => app.space === space.id).map(app => app.applet))
    return {id:space.id,title:space.label,home:menu.pages[0]!.id,...menu}
  })
  const spaces = [...open.map(space => choice(space.label,space.icon || "spaces","indigo",space.label,space.id)),
    ...(designer ? [choice(labels.studio,"layers","violet",labels.studio,"studio")] : [])]
  return {spaces,workspaces}
}
