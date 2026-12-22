import { studioNavigation } from "./studio-navigation.ts"
import { accountProfile } from "./dashboard.ts"
import { emptyPast } from "./rule-table.ts"
import { localInstant } from "./record-model.ts"
import type { Entry, Outcome, StudioPanel } from "./studio-view.ts"
import { record, type Send } from "./work-session.ts"

type Route = [pin: string, app: string, section: string, item: string, locale?: string]

class Refused extends Error {
  constructor(message: string, readonly field: string) { super(message) }
}

async function request(send: Send,[pin,app,section,item,locale=""]: Route, change?: {stamp:string;input:unknown}) {
  const confirm = async () => {
    if (!pin || (await accountProfile(send)).pin !== pin) throw Error("Account changed. Reload to continue.")
  }
  await confirm()
  const session = JSON.parse(pin)[2]
  if (typeof session !== "string" || !session) throw Error("A Studio session is required.")
  const query = "app=" + encodeURIComponent(app) + "&section=" + encodeURIComponent(section) + "&item=" + encodeURIComponent(item) + (locale ? "&locale=" + encodeURIComponent(locale) : "")
  const response = await send("/api/studio?" + query,{
    method:change ? "POST" : "GET",cache:"no-store",credentials:"same-origin",redirect:"error",
    headers:{"x-norn-session":session,"content-type":"application/json"},
    ...(change ? {body:JSON.stringify(change)} : {}),
  })
  if (response.status === 401 || response.status === 403 || response.status === 409)
    throw Error("Your session or workspace changed. Reload to continue.")
  const data: unknown = await response.json()
  await confirm()
  if (!record(data)) throw Error("Could not read the Studio response.")
  if (!response.ok) throw new Refused(typeof data.message === "string" ? data.message : "The change could not be completed.",typeof data.field === "string" ? data.field : "")
  return data
}

const dated = ({at,...entry}: Entry,locale?: string): Entry => at ? {...entry,detail:localInstant(at,locale) + " · " + entry.detail} : entry

export async function studioView(send: Send,...args: Route) {
  const panel = await request(send,args)
  if (typeof panel.stamp !== "string" || !Array.isArray(panel.fields) || !Array.isArray(panel.controls))
    throw Error("Open this workspace in Studio again.")
  const view = panel as StudioPanel
  return {...view,rows:view.rows.map(entry => dated(entry,args[4])),access:view.access ?? [],actionOverview:view.actionOverview ?? null,path:view.path ?? null,sheet:view.sheet ?? null,cases:view.cases ?? [],starters:view.starters ?? [],releaseGroups:(view.releaseGroups ?? []).map(group => ({...group,rows:group.rows.map(row => ({...row,label:localInstant(row.label,args[4])}))})),samples:view.samples ?? [],decisions:view.decisions ?? [],rail:studioNavigation(view.tools)}
}

export async function studioEdit(send: Send,...args: [pin: string, app: string, section: string, item: string, stamp: string, input: unknown]): Promise<Outcome> {
  const [pin,app,section,item,stamp,command] = args
  const {locale,...input} = record(command) ? command : {}
  try {
    const data = await request(send,[pin,app,section,item,typeof locale === "string" ? locale : ""],{stamp,input})
    if (data.ok !== true || !Array.isArray(data.lines)) throw Error("Refresh to confirm whether the command completed.")
    return {...data as Outcome,field:"",trace:(data as Outcome).trace ?? [],past:(data as Outcome).past ?? emptyPast()}
  } catch (error) {
    return {ok:false,outcome:"",stopped:"",observed:"",checks:[],app,section,item,field:error instanceof Refused ? error.field : "",message:error instanceof Error ? error.message : "Check the connection and reload.",
      restart:false,lines:[],samples:[],trace:[],past:emptyPast()}
  }
}
