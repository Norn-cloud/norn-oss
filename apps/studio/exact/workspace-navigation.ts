import { choice, navigation, type Applet, type View } from "./navigation.ts"

export type AuthorizedApp = { id:string; title:string; accent:string; space:string; icon:string }
export type WorkLabels = { work:string; studio:string; activity:string }

export function group(id: string,label: string,icon: string,tone: string,pages: View[],caption = ""): Applet {
  const [first,...rest] = pages
  if (!first) throw Error("Every pinned app needs a page.")
  return {id,label,icon,tone,pages:[first,...rest],...(caption ? {preview:{caption,values:[]}} : {})}
}

const markers = ["spaces","layers","package","globe","bookmark","calendar","document","chart","book","flows","people"]

function distinct(taken: Set<string>) {
  const icon = markers.find(name => !taken.has(name)) ?? markers[0]!
  taken.add(icon)
  return icon
}

export function workNavigation(apps: AuthorizedApp[],designer: boolean,labels: WorkLabels = {work:"My work",studio:"Studio",activity:"Activity"},activity = false) {
  const inbox = choice(labels.work,"inbox","indigo",labels.work,"@inbox")
  const taken = new Set(["inbox",...(designer ? ["layers"] : []),...apps.map(app => app.icon)])
  const spaceNames = [...new Set(apps.map(app => app.space))]
  const groups = spaceNames.map(name => {
    const pages = apps.filter(a => a.space === name)
    const home = pages[0]!
    const short = Array.from(name.trim())[0]?.toUpperCase() ?? ""
    return {name,pages,home,space:choice(name,distinct(taken),home.accent,short,"group-" + home.id)}
  })
  const spaces = [choice(labels.work,"inbox","indigo",labels.work,"inbox"),...groups.map(g => g.space),
    ...(designer ? [choice(labels.studio,"layers","violet",labels.studio,"studio")] : [])]
  const applet = (app: AuthorizedApp) => group("work-" + app.id,app.title,app.icon,app.accent,
    [choice(app.title,app.icon,app.accent,app.title,app.id)])
  const workspaces = [
    {id:"inbox",title:labels.work,home:"@inbox",...navigation(group("inbox",labels.work,"inbox","indigo",[inbox]),...apps.map(applet),
      ...(activity ? [group("activity",labels.activity,"activity","sky",[choice(labels.activity,"activity","sky",labels.activity,"@activity")])] : []))},
    ...groups.map(g => ({id:g.space.id,title:g.name,home:g.home.id,...navigation(...g.pages.map(applet))})),
  ]
  return {spaces,workspaces}
}
