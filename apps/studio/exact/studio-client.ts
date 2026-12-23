import { studioNavigation } from "./studio-navigation.ts"
import { accountProfile, SessionFailure } from "./dashboard.ts"
import { reviewStory } from "./release-review.ts"
import { readyWords } from "./behavior-locale.ts"
import type { RuleField } from "./rule-table.ts"
import { emptyPast } from "./rule-table.ts"
import { localInstant } from "./record-model.ts"
import type { Entry, Outcome, StudioPanel } from "./studio-view.ts"
import { record, type Send } from "./work-session.ts"

type Route = [pin: string, app: string, section: string, item: string, locale?: string]

class Refused extends Error {
  constructor(message: string, readonly field: string, readonly outcome: string, readonly checks: Entry[]) { super(message) }
}

class Unheard extends Error {}

const unheard = (error: unknown) => error instanceof Unheard || error instanceof TypeError ||
  (error instanceof SessionFailure ? error.reason === "unavailable" : error instanceof Error && error.name === "FetchError")

const publishingPause = 1000
const publishingPauses = 60

async function settledAccount(send: Send, left = publishingPauses): Promise<Awaited<ReturnType<typeof accountProfile>>> {
  let status = 0
  try {
    return await accountProfile(async (path,init) => {
      const response = await send(path,init)
      status = response.status
      return response
    })
  } catch (error) {
    if (status !== 409 || left === 0) throw error
  }
  await new Promise<void>(resolve => { setTimeout(resolve,publishingPause) })
  return settledAccount(send,left - 1)
}

async function request(send: Send,[pin,app,section,item,locale=""]: Route, change?: {stamp:string;input:unknown}) {
  const confirm = async () => {
    if (!pin || (await settledAccount(send)).pin !== pin) throw Error("Account changed. Reload to continue.")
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
  if (response.status >= 500 || (response.status === 409 && change && record(change.input) && change.input.command === "publish")) throw new Unheard("Studio did not answer.")
  if (response.status === 401 || response.status === 403 || response.status === 409)
    throw Error("Your session or workspace changed. Reload to continue.")
  const data: unknown = await response.json().catch(cause => { throw new Unheard("Studio did not answer.",{cause}) })
  await confirm()
  if (!record(data)) throw Error("Could not read the Studio response.")
  if (!response.ok) throw new Refused(typeof data.message === "string" ? data.message : "The change could not be completed.",typeof data.field === "string" ? data.field : "",typeof data.outcome === "string" ? data.outcome : "",Array.isArray(data.checks) ? data.checks as Entry[] : [])
  return data
}

const listed = (field: RuleField) => ({...field,values:field.values ?? []})
const dated = ({at,...entry}: Entry,locale?: string): Entry => at ? {...entry,detail:localInstant(at,locale) + " · " + entry.detail} : entry

export async function studioView(send: Send,...args: Route) {
  const locale = args[4]
  const panel = await request(send,args)
  if (typeof panel.stamp !== "string" || !Array.isArray(panel.fields) || !Array.isArray(panel.controls))
    throw Error("Open this workspace in Studio again.")
  const {story,...view} = panel as StudioPanel
  const language = locale?.startsWith("ar") ? "ar" : "en"
  if (story) await readyWords(language)
  return {...view,home:view.home ?? [],leftOut:view.leftOut ?? [],update:view.update ?? "",rows:view.rows.map(entry => dated(entry,locale)),access:view.access ?? [],actionOverview:view.actionOverview ?? null,path:view.path ?? null,sheet:view.sheet ? {...view.sheet,fields:view.sheet.fields.map(listed),measures:view.sheet.measures.map(listed)} : null,cases:view.cases ?? [],starters:view.starters ?? [],members:view.members ?? [],releaseGroups:(view.releaseGroups ?? []).map(group => ({...group,rows:group.rows.map(row => ({...row,label:localInstant(row.label,locale)}))})),stories:story ? [reviewStory(language,story)] : [],samples:view.samples ?? [],decisions:view.decisions ?? [],rail:studioNavigation(view.tools,view.section === "apps" && view.item !== view.app ? "" : view.apps.find(app => app.id === view.app)?.label ?? "")}
}

export async function studioEdit(send: Send,...args: [pin: string, app: string, section: string, item: string, stamp: string, input: unknown]): Promise<Outcome> {
  const [pin,app,section,item,stamp,command] = args
  const {locale,...input} = record(command) ? command : {}
  try {
    const data = await request(send,[pin,app,section,item,typeof locale === "string" ? locale : ""],{stamp,input})
    if (data.ok !== true || !Array.isArray(data.lines)) throw Error("Refresh to confirm whether the command completed.")
    return {...data as Outcome,field:"",trace:(data as Outcome).trace ?? [],past:(data as Outcome).past ?? emptyPast()}
  } catch (error) {
    if (unheard(error)) throw error
    return {ok:false,outcome:error instanceof Refused ? error.outcome : "",stopped:"",observed:"",checks:error instanceof Refused ? error.checks : [],app,section,item,field:error instanceof Refused ? error.field : "",message:error instanceof Error ? error.message : "Check the connection and reload.",
      restart:false,lines:[],samples:[],trace:[],past:emptyPast()}
  }
}
