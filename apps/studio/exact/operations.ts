import { landing, workNavigation, type AuthorizedApp } from "./workspace-navigation.ts"
import { organizationProfile } from "./workspace-context.ts"
import { signInProfile, workspacePin as pinOf, workspaceScope } from "./dashboard.ts"
import { receivables } from "./receivables.ts"
import { planReceivables } from "./receivables-import.ts"
import { cashCount } from "./cash-count.ts"
import { openWork } from "./decide.ts"
import { partsOf } from "./counter-model.ts"
import { readSpaces, spaceTiles } from "./spaces.ts"
import { deskIcon, record, withGenerated, workSession, type Send } from "./work-session.ts"

export const adapters = [{ ...receivables, planImport: planReceivables }, cashCount]
export function sessionOwner(pin: string) {
  const owner: unknown = pin ? JSON.parse(pin) : null
  return Array.isArray(owner) && typeof owner[0] === "string" && typeof owner[1] === "string" ? JSON.stringify(owner.slice(0,2)) : ""
}

type SamplePerson = { id: string; name: string; note: string; mark: string }
const actor = /^[a-z][a-z0-9-]{0,47}$/
export const ordinary = { owner: "", operations: false, workspacePin:"", browserTools:false, appPin: "", workPin: "", environment: "", practice: false, sample: false, accountUrl: "", people: [] as SamplePerson[],
  designer:false,testing:"",workHome: "", workApps: [] as (Omit<AuthorizedApp,"icon"> & {group:string;initialFilter:string;view:string})[], ...workNavigation([],false) }
export const sampleOrigin = "http://127.0.0.1:8791"

function workPath(path: string) {
  return path === "/api/me" || path === "/api/work/model" || path.startsWith("/api/host/") || path === "/api/studio" || path.startsWith("/api/studio?")
}

export function studioPath(origin: string, path: string) {
  return origin.startsWith("https:") && origin !== sampleOrigin && workPath(path) ? "/work" + path : path
}

export function mountedWork(send: Send): Send {
  return (path,init) => {
    if (!workPath(path)) throw Error("Invalid Work request.")
    return send("/work" + path,init)
  }
}

export async function trySample(send: Send, id: unknown) {
  if (typeof id !== "string" || !actor.test(id)) throw Error("Unknown sample person")
  const response = await send("/api/demo/actors/" + id, {
    method: "POST", cache: "no-store", credentials: "same-origin", redirect: "error",
    headers: { "content-type": "application/json" }, body: "{}",
  })
  if (!response.ok) throw Error("Sample unavailable")
  const me = await send("/api/me", { cache: "no-store", credentials: "same-origin", redirect: "error" })
  const data: unknown = me.ok ? await me.json() : null
  if (!record(data) || data.operations !== true || !record(data.user) || data.user.id !== id || data.organization !== null)
    throw Error("Sample changed")
  return { confirmed: true }
}

async function samplePeople(send: Send): Promise<SamplePerson[]> {
  const response = await send("/api/demo/actors", { cache: "no-store", credentials: "same-origin", redirect: "error" })
  const data: unknown = response.ok ? await response.json() : null
  if (!record(data) || !Array.isArray(data.people)) throw Error("Sample unavailable")
  return data.people.map((person: unknown) => {
    if (!record(person) || typeof person.id !== "string" || !actor.test(person.id) || typeof person.name !== "string" || typeof person.note !== "string") throw Error("Unknown sample person")
    return { id: person.id, name: person.name, note: person.note, mark: Array.from(person.name)[0] ?? "" }
  })
}

async function readProfile(send: Send, sample = false) {
  let data: unknown
  const profile = await signInProfile(async (path,init) => {
    const response = await send(path,{...init,headers:{"x-norn-session-projection":"1"}})
    if (response.status === 403) {
      const account = await send(path,init)
      if (account.ok) {
        const body: unknown = await account.clone().json()
        if (record(body) && body.organization === null) {
          data = body
          return account
        }
      }
    }
    if (response.ok) data = await response.clone().json()
    return response
  })
  const { accessMode: _accessMode, ...base } = "accessMode" in profile ? profile : { accessMode: "", ...profile }
  return {profile: { ...base, ...organizationProfile(data, sample) }, data}
}

function scope(data: unknown) {
  if (!record(data) || !record(data.user) || !record(data.organization)) return ""
  const fields = [data.user.id, data.organization.id, data.organization.role, data.environmentId]
  return fields.every(s => typeof s === "string" && s.trim()) ? JSON.stringify(fields) : ""
}

type Profile = Awaited<ReturnType<typeof readProfile>>["profile"]

async function workEntry(send: Send, profile: Profile, data: Record<string,unknown>, sample: boolean, accountUrl: string, locale: string) {
  const entry = { ...profile, ...ordinary, owner:sessionOwner(profile.pin), sample, accountUrl, appPin:profile.pin }
  const designer = !!profile.org && data.studio === true
  const testing = designer && record(data.testing) && typeof data.testing.name === "string" ? data.testing.name : ""
  if (!profile.org || (Array.isArray(data.roles) && data.roles.length === 0)) return { ...entry, designer, testing, operations: true, ...workNavigation([],designer) }
  const active = await withGenerated(send,workSession(data,adapters),{locale}).catch(() => workSession(data,adapters))
  const plans = [...active.schedules.map(item => ({...item,view:"schedule"})),...active.budgets.map(item => ({...item,view:"budget"})),...active.decisions.map(item => ({...item,view:"plan"}))].map(({id,label,domain,view}) => ({id,title:label,accent:"indigo",initialFilter:"",view,
    space:active.generatedApps.find(app => active.pages.some(page => page.id === app.id && page.source.startsWith(domain + ".")))?.space ?? label,icon:view === "schedule" ? "calendar" : view === "budget" ? "chart" : "flows"}))
  const counters = active.counters.flatMap(counter => partsOf(counter).map(({id,part,label}) => ({id,title:label,accent:"emerald",initialFilter:"",view:part === "stock" ? "stock" : "counter",space:counter.labels.sale,source:"",
    icon:part === "sale" ? "purchasing" : part === "held" ? "timer" : part === "returns" ? "history" : part === "stock" ? "package" : "chart"})))
  const everything = [...counters,...plans.map(plan => ({...plan,source:""})),...active.pages.map(({id,title,accent,source}) => {
    const generated = active.generatedApps.find(app => app.id === id)
    if (generated) return {id,title,accent,source,view:"",initialFilter:generated.initialFilter,space:generated.space,icon:generated.icon}
    const design = active.designs.find(d => d.id === id)
    return {id,title,accent,source,view:"",initialFilter:design?.initialFilter ?? "attention",space:active.say(design?.space ?? "Finance"),icon:deskIcon(active.designs,id)}
  })]
  const work = active.spaces ? await openWork(send,adapters,active.pin,locale) : null
  const tiles = work ? spaceTiles(await readSpaces(work.get,active.org + "/" + active.env,active.spaces,active.roles),everything,locale) : []
  const placed = new Set(tiles.flatMap(tile => tile.workspace.pages.map(page => page.id)))
  const reach = (id: string) => active.installed.find(adapter => adapter.id === id)?.actions ?? []
  const covered = new Set([...active.counters.flatMap(counter => Object.values(counter.actions)),...[...placed].flatMap(reach),
    ...active.counters.flatMap(counter => partsOf(counter).some(({id,part}) => part === "stock" && placed.has(id)) ? active.pages.filter(page => page.source === counter.shelf).flatMap(page => reach(page.id)) : [])])
  const listed = everything.filter(app => placed.has(app.id) || (!tiles.length || !app.source || reach(app.id).some(action => !covered.has(action))) &&
    (app.source !== active.spaces || !app.source || reach(app.id).length > 0))
  const rest = workNavigation(listed.filter(app => !placed.has(app.id)),designer), only = tiles.length > 0 && !designer && placed.size === listed.length
  const navigation = {spaces:[...only ? [] : rest.spaces.slice(0,1),...tiles.map(tile => tile.space),...rest.spaces.slice(1)],
    workspaces:[...only ? [] : rest.workspaces.slice(0,1),...tiles.map(tile => tile.workspace),...rest.workspaces.slice(1)]}
  const workApps = listed.map(({icon: _,source: __,...app}) => ({...app,group:navigation.workspaces.find(g => g.id !== "inbox" &&
    g.pages.some(p => p.id === app.id))!.id}))
  return { ...entry, ...navigation, designer, testing, operations: true, workPin: active.pin, practice: active.practice,
    environment: active.env, workHome: landing(navigation.workspaces, workApps.length), workApps }
}

const releasePin = (data: unknown) => { try { return workSession(data,adapters).pin } catch { return "" } }

export async function studioIdentity(send: Send, origin = "", accountOrigin = origin, locale = "en") {
  const sample = origin === sampleOrigin
  const {profile, data} = await readProfile(send, sample)
  const accountUrl = !sample && accountOrigin.startsWith("https:") ? accountOrigin + "/" : ""
  const selected = !origin && scope(data) ? workspaceScope(data) : null
  const workspacePin = selected ? pinOf(data) : ""
  const browserTools = selected?.browserTools === true
  const owner = sessionOwner(profile.pin)
  const entry = { ...profile, ...ordinary, owner, sample, accountUrl, operations: !!origin, workspacePin, browserTools }
  if (profile.signedOut && sample) return { ...entry, people: await samplePeople(send) }
  if (!locale && !profile.signedOut && record(data) && data.operations === true) return {...entry,workPin:releasePin(data)}
  if (profile.signedOut || !locale) return entry
  if (record(data) && data.operations === true) return workEntry(send,profile,data,sample,accountUrl,locale)
  if (origin) throw Error("Missing Work session")
  const expected = scope(data)
  if (!accountUrl || !expected) return entry
  const managed = await readProfile(mountedWork(send)).catch(() => null)
  if (!managed || !record(managed.data) || managed.data.operations !== true || scope(managed.data) !== expected)
    return entry
  const apps = await workEntry(mountedWork(send),managed.profile,managed.data,false,accountUrl,locale)
  if (!apps.designer && !apps.workApps.length) return entry
  const current = await readProfile(send)
  if (current.profile.pin !== profile.pin || pinOf(current.data) !== workspacePin)
    throw Error("Workspace changed.")
  return { ...apps, ...profile, operations:false, workspacePin, browserTools }
}
