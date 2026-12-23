import { tileOf } from "./blueprint.ts"
import { workNavigation, type AuthorizedPage } from "./workspace-navigation.ts"
import type { AppMark } from "./navigation.ts"
import { firstSpace } from "./generated-model.ts"
import { pageWord } from "./work-words.ts"
import { organizationProfile } from "./workspace-context.ts"
import { signInProfile, workspacePin as pinOf, workspaceScope } from "./dashboard.ts"
import { receivables } from "./receivables.ts"
import { planReceivables } from "./receivables-import.ts"
import { cashCount } from "./cash-count.ts"
import { deskMark, deskIcon, ModelUnread, record, withGenerated, workSession, type Send } from "./work-session.ts"

export const adapters = [{ ...receivables, planImport: planReceivables }, cashCount]
export function sessionOwner(pin: string) {
  const owner: unknown = pin ? JSON.parse(pin) : null
  return Array.isArray(owner) && typeof owner[0] === "string" && typeof owner[1] === "string" ? JSON.stringify(owner.slice(0,2)) : ""
}

type SamplePerson = { id: string; name: string; note: string; noteArabic: string; mark: string; opens: boolean }
const actor = /^[a-z][a-z0-9-]{0,47}$/
export const ordinary = { owner: "", access: "", inactive: false, unread: false, asked: 0, beat: 0, refusals: 0, operations: false, workspacePin:"", browserTools:false, appPin: "", workPin: "", environment: "", practice: false, sample: false, accountUrl: "", signOutPath: "", people: [] as SamplePerson[],
  designer:false,testing:"",workHome: "", chatSpaces: [] as { space: string; source: string; canStart: boolean }[], workApps: [] as (Omit<AuthorizedPage,"icon"|"app"> & {space:string;initialFilter:string;view:string})[], ...workNavigation([],{apps:[],spaces:[]},false) }
export const sampleOrigin = "http://127.0.0.1:8791"

function workPath(path: string) {
  return path === "/api/me" || path === "/api/work/model" || path === "/api/work/artifacts" || path.startsWith("/api/host/") || path === "/api/studio" || path.startsWith("/api/studio?")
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

export async function trySample(send: Send, id: unknown, opening = false) {
  if (typeof id !== "string" || !actor.test(id)) throw Error("Unknown sample person")
  const response = await send("/api/demo/actors/" + id + (opening ? "?opening=1" : ""), {
    method: "POST", cache: "no-store", credentials: "same-origin", redirect: "error",
    headers: { "content-type": "application/json" }, body: "{}",
  })
  if (!response.ok) throw Error("Sample unavailable")
  const me = await send("/api/me", { cache: "no-store", credentials: "same-origin", redirect: "error" })
  const data: unknown = me.ok ? await me.json() : null
  if (!record(data) || data.operations !== true || !record(data.user) || (opening ? typeof data.user.id !== "string" || !data.user.id : data.user.id !== id) || data.organization !== null && (!record(data.organization) || typeof data.organization.id !== "string" || !data.organization.id))
    throw Error("Sample changed")
  return { confirmed: true }
}

const leavingPath = (path: unknown) => typeof path === "string" && /^\/[a-z][a-z0-9/-]*$/.test(path) ? path : ""

export async function signOutAt(send: Send, path: string) {
  if (!leavingPath(path)) throw Error("No sign-out address")
  const response = await send(path, { cache: "no-store", credentials: "same-origin", redirect: "manual" })
  if (response.type === "opaqueredirect") return { confirmed: true }
  const people = response.status === 200 ? await send("/api/demo/actors", { cache: "no-store", credentials: "same-origin", redirect: "manual" }) : null
  if (people?.status !== 401) throw Error("Sign out unconfirmed")
  return { confirmed: true }
}

async function samplePeople(send: Send): Promise<{ people: SamplePerson[]; signOutPath: string }> {
  const response = await send("/api/demo/actors", { cache: "no-store", credentials: "same-origin", redirect: "error" })
  const data: unknown = response.ok ? await response.json() : null
  if (!record(data) || !Array.isArray(data.people)) throw Error("Sample unavailable")
  const people = data.people.map((person: unknown) => {
    if (!record(person) || typeof person.id !== "string" || !actor.test(person.id) || typeof person.name !== "string" || typeof person.note !== "string") throw Error("Unknown sample person")
    return { id: person.id, name: person.name, note: person.note, noteArabic: typeof person.noteArabic === "string" ? person.noteArabic : "", mark: Array.from(person.name)[0] ?? "", opens: person.opens === true }
  })
  return { people, signOutPath: leavingPath(data.signOutPath) }
}

async function readProfile(send: Send, locale: string, sample = false) {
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
  }, locale)
  const { accessMode: _accessMode, ...base } = "accessMode" in profile ? profile : { accessMode: "", ...profile }
  return {profile: { ...base, ...organizationProfile(data, sample, locale) }, data}
}

function scope(data: unknown) {
  if (!record(data) || !record(data.user) || !record(data.organization)) return ""
  const fields = [data.user.id, data.organization.id, data.organization.role, data.environmentId]
  return fields.every(s => typeof s === "string" && s.trim()) ? JSON.stringify(fields) : ""
}

type Profile = Awaited<ReturnType<typeof readProfile>>["profile"]

const rolesOf = (data: unknown) => record(data) && Array.isArray(data.roles) ? JSON.stringify([data.roles.map(String).sort(), data.studio === true, data.standing === "inactive"]) : ""

export async function turnedAway(response: Response) {
  if (response.status !== 403) return false
  const body: unknown = await response.clone().json().catch(() => null)
  return record(body) && body.status === "inactive"
}

const releasePin = (data: unknown) => { try { return workSession(data,adapters).pin } catch { return "" } }

const stopped = rolesOf({ roles: [], standing: "inactive" })
let worked = ""

async function mountedAccount(send: Send, locale: string) {
  let refused = false
  try {
    const found = await readProfile(mountedWork(async (path, init) => {
      const response = await send(path, init)
      if (await turnedAway(response)) refused = true
      return response
    }), locale)
    if (!refused) return found
  } catch (error) {
    if (!refused) throw error
  }
  return "stopped"
}

async function mountedAccess(send: Send, expected: string) {
  try {
    const managed = await mountedAccount(send, "en")
    return managed === "stopped" ? { access: stopped } : { access: rolesOf(managed.data), workPin: releasePin(managed.data) }
  } catch (error) {
    if (worked === expected) throw error
    return { access: "" }
  }
}

async function workEntry(send: Send, profile: Profile, data: Record<string,unknown>, sample: boolean, accountUrl: string, locale: string, known: boolean) {
  const entry = { ...profile, ...ordinary, owner:sessionOwner(profile.pin), sample, accountUrl, signOutPath:sample ? leavingPath(data.signOutPath) : "", appPin:profile.pin, access:rolesOf(data) }
  const designer = !!profile.org && data.studio === true
  const testing = designer && record(data.testing) && typeof data.testing.name === "string" ? data.testing.name : ""
  const labels = {work:"My work",studio:"Studio",space:pageWord(locale,firstSpace.label)}
  const unassigned = Array.isArray(data.roles) && data.roles.length === 0
  if (!profile.org || unassigned || data.standing === "inactive") return { ...entry, inactive: data.standing === "inactive" || !!profile.org && unassigned && !designer, designer, testing, operations: true, ...workNavigation([],{apps:[],spaces:[]},designer,labels) }
  let unread = false
  const active = await withGenerated(send,workSession(data,adapters),{locale}).catch(error => {
    unread = error instanceof ModelUnread
    if (unread && known) throw error
    return workSession(data,adapters)
  })
  const accentOf = (domain: string) => active.generatedApps.find(app => active.pages.some(page => page.id === app.id && page.source.startsWith(domain + ".")))?.accent ?? "indigo"
  const plans = [...active.budgets.map(item => ({...item,view:"budget"})),...active.decisions.map(item => ({...item,view:"plan"}))].map(({id,label,domain,view}) =>
    ({id,title:label,accent:accentOf(domain),initialFilter:"",view,app:active.apps.find(app => app.id === domain)?.id ?? active.apps.find(app => app.domain === domain)?.id ?? domain,icon:view === "budget" ? "chart" : "flows"}))
  const desks = new Map<string,{label:string;icon:AppMark | "";space:string}>(), joined = new Set<string>()
  const listed = [...plans,...active.pages.map(({id,title,accent}) => {
    const generated = active.generatedApps.find(app => app.id === id)
    if (generated) return {id,title,accent,view:"",initialFilter:generated.initialFilter,app:generated.app,icon:generated.icon}
    const design = active.designs.find(d => d.id === id), name = design?.space ?? "Finance", {id:app,space} = tileOf({space:name,place:design?.place,app:design?.app},active)
    if (active.apps.some(own => own.id === app)) joined.add(id)
    else {
      const held = desks.get(app)?.icon ?? "app"
      desks.set(app,{label:active.say(name),icon:held === "app" ? deskMark(active.designs,id) : held,space})
    }
    return {id,title,accent,view:"",initialFilter:design?.initialFilter ?? "attention",app,icon:deskIcon(active.designs,id)}
  })]
  const navigation = workNavigation([...listed.filter(page => !joined.has(page.id)),...listed.filter(page => joined.has(page.id))],{spaces:(active.spaces.length ? active.spaces : [firstSpace]).map(space => space.id === firstSpace.id && space.label === firstSpace.label ? {...space,label:labels.space} : space),apps:[...active.apps,...[...desks].map(([id,desk]) => ({id,...desk}))]},designer)
  const workApps = listed.map(({icon: _,app: _app,...page}) => ({...page,space:navigation.workspaces.find(space => space.pages.some(p => p.id === page.id))!.id}))
  const chatSpaces = active.chats.map(({chat,space,canStart}) => ({space:active.spaces.some(item => item.id === space) ? space : (active.spaces[0] ?? firstSpace).id,source:chat,canStart}))
  return { ...entry, ...navigation, chatSpaces, unread, designer, testing, operations: true, workPin: active.pin, practice: active.practice,
    environment: active.env, workHome: workApps.length ? "@inbox" : "", workApps }
}

const passing = new Set([502, 503, 504])

function steady(once: Send): Send {
  let spare = true
  const again = async (path: string, init: RequestInit) => {
    spare = false
    await new Promise(done => setTimeout(done, 400))
    init.signal?.throwIfAborted()
    return once(path, init)
  }
  return async (path, init) => {
    if ((init.method ?? "GET") !== "GET") return once(path, init)
    let response: Response
    try { response = await once(path, init) }
    catch (error) {
      if (!spare || !(error instanceof TypeError)) throw error
      return again(path, init)
    }
    return spare && passing.has(response.status) ? again(path, init) : response
  }
}

export async function studioIdentity(once: Send, origin = "", accountOrigin = origin, locale = "en", entered = "") {
  const send = steady(once)
  const sample = origin === sampleOrigin
  const {profile, data} = await readProfile(send, locale, sample)
  const accountUrl = !sample && accountOrigin.startsWith("https:") ? accountOrigin + "/" : ""
  const selected = !origin && scope(data) ? workspaceScope(data) : null
  const workspacePin = selected ? pinOf(data) : ""
  const browserTools = selected?.browserTools === true
  const owner = sessionOwner(profile.pin), known = entered !== "" && entered === profile.pin + workspacePin
  const entry = { ...profile, ...ordinary, access: rolesOf(data), owner, sample, accountUrl, operations: !!origin, workspacePin, browserTools }
  if (profile.signedOut && sample) return { ...entry, ...await samplePeople(send) }
  const mounted = !origin && !!accountUrl && scope(data) !== "" && !(record(data) && data.operations === true)
  if (!locale && !profile.signedOut && record(data) && data.operations === true) return { ...entry, workPin: releasePin(data) }
  if (profile.signedOut || !locale && !mounted) return entry
  if (!locale) return { ...entry, ...await mountedAccess(send, scope(data)) }
  if (record(data) && data.operations === true) return workEntry(send,profile,data,sample,accountUrl,locale,known)
  if (origin) throw Error("Missing Work session")
  const expected = scope(data)
  if (!accountUrl || !expected) return entry
  const managed = await mountedAccount(send, locale).catch(() => null)
  worked = managed ? expected : ""
  if (managed === "stopped") return { ...entry, access: stopped, inactive: true }
  entry.access = rolesOf(managed?.data)
  if (!managed || !record(managed.data) || managed.data.operations !== true || scope(managed.data) !== expected)
    return entry
  if (managed.data.standing === "inactive") return { ...entry, inactive: true }
  const apps = await workEntry(mountedWork(send),managed.profile,managed.data,false,accountUrl,locale,known)
  if (!apps.unread && !apps.designer && !apps.workApps.length) return entry
  const current = await readProfile(send, locale)
  if (current.profile.pin !== profile.pin || pinOf(current.data) !== workspacePin)
    throw Error("Workspace changed.")
  return { ...apps, ...profile, access: entry.access, operations:false, workspacePin, browserTools }
}
