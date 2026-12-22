import { restoreZones, zoneQuery } from "./studio-zones.ts"
import { localizeBehavior, localizeOutcome } from "./behavior-locale.ts"
import { studioNavigation } from "./workspace-navigation.ts"
import { accountProfile } from "./dashboard.ts"
import type { Outcome, StudioPanel } from "./studio-view.ts"
import { record, type Send } from "./work-session.ts"

type Route = [pin: string, app: string, section: string, item: string]
export type StudioViewArgs = [...Route, locale?:string]
export type StudioEditArgs = [...Route, stamp:string, input:unknown]

async function request(send: Send,[pin,app,section,item]: Route, change?: {stamp:string;input:unknown}) {
  const confirm = async () => {
    if (!pin || (await accountProfile(send)).pin !== pin) throw Error("Account changed. Reload to continue.")
  }
  await confirm()
  const session = JSON.parse(pin)[2]
  if (typeof session !== "string" || !session) throw Error("A Studio session is required.")
  const query = "app=" + encodeURIComponent(app) + "&section=" + encodeURIComponent(section) + "&item=" + encodeURIComponent(item)
  const response = await send("/api/studio?" + query + (change ? "" : zoneQuery(section,item)),{
    method:change ? "POST" : "GET",cache:"no-store",credentials:"same-origin",redirect:"error",
    headers:{"x-norn-session":session,"content-type":"application/json"},
    ...(change ? {body:JSON.stringify(change)} : {}),
  })
  if (response.status === 401 || response.status === 403 || response.status === 409)
    throw Error("Your session or workspace changed. Reload to continue.")
  const data: unknown = await response.json()
  await confirm()
  if (!record(data)) throw Error("Could not read the Studio response.")
  if (!response.ok) throw Error(typeof data.message === "string" ? data.message : "The change could not be completed.")
  return data
}

export async function studioView(send: Send,...args: StudioViewArgs) {
  const [pin,app,section,item,locale="en"] = args
  const panel = await request(send,[pin,app,section,item])
  if (typeof panel.stamp !== "string" || !Array.isArray(panel.fields) || !Array.isArray(panel.controls))
    throw Error("Open this workspace in Studio again.")
  const view = localizeBehavior(restoreZones(panel as StudioPanel),locale)
  return {...view,activeTool:view.section==="ontology"?"model":view.section,actionOverview:view.actionOverview ?? null,starters:view.starters ?? [],releaseGroups:view.releaseGroups ?? [],samples:view.samples ?? [],decisions:view.decisions ?? [],results:view.results ?? [],rail:studioNavigation(view.tools)}
}

export async function studioEdit(send: Send,...args: StudioEditArgs): Promise<Outcome> {
  const [pin,app,section,item,stamp,command] = args
  const {locale:language,...values} = record(command) ? command : {}
  const locale = typeof language==="string" ? language : "en"
  const input = record(command) ? values : command
  try {
    const data = await request(send,[pin,app,section,item],{stamp,input})
    if (data.ok !== true || !Array.isArray(data.lines)) throw Error("Refresh to confirm whether the command completed.")
    return localizeOutcome(data as Outcome,locale,section)
  } catch (error) {
    return localizeOutcome({ok:false,outcome:"",stopped:"",observed:"",checks:[],app,section,item,message:error instanceof Error ? error.message : "Check the connection and reload.",
      restart:false,lines:[],samples:[]},locale,section)
  }
}
