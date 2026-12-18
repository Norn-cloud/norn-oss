import { appIcon } from "./blueprint.ts"
import { workNavigation, type AuthorizedApp } from "./workspace-navigation.ts"
import { signInProfile } from "./dashboard.ts"
import { receivables } from "./receivables.ts"
import { planReceivables } from "./receivables-import.ts"
import { cashCount } from "./cash-count.ts"
import { record, workSession, type Send } from "./work-session.ts"

export const adapters = [{ ...receivables, planImport: planReceivables }, cashCount]
export const ordinary = { operations: false, workPin: "", environment: "", practice: false, sample: false, accountUrl: "",
  designer:false,testing:"",workHome: "", workApps: [] as (Omit<AuthorizedApp,"icon"> & {group:string;initialFilter:string})[], ...workNavigation([],false) }
export const sampleOrigin = "http://127.0.0.1:8791"

export function studioPath(origin: string, path: string) {
  return origin.startsWith("https:") && (path === "/api/me" || path.startsWith("/api/host/") || path === "/api/studio" || path.startsWith("/api/studio?")) ? "/work" + path : path
}

export async function trySample(send: Send, actor: unknown) {
  if (actor !== "sam" && actor !== "kim" && actor !== "alex") throw Error("Unknown sample person")
  const response = await send("/api/demo/actors/" + actor, {
    method: "POST", cache: "no-store", credentials: "same-origin", redirect: "error",
    headers: { "content-type": "application/json" }, body: "{}",
  })
  if (!response.ok) throw Error("Sample unavailable")
  const me = await send("/api/me", { cache: "no-store", credentials: "same-origin", redirect: "error" })
  const data: unknown = me.ok ? await me.json() : null
  if (!record(data) || data.operations !== true || !record(data.user) || data.user.id !== actor || data.organization !== null)
    throw Error("Sample changed")
  return { confirmed: true }
}

export async function studioIdentity(send: Send, origin = "", accountOrigin = origin) {
  let data: unknown
  const profile = await signInProfile(async (path,init) => {
    const response = await send(path,init)
    if (response.ok) data = await response.clone().json()
    return response
  })
  const sample = origin === sampleOrigin
  const accountUrl = accountOrigin.startsWith("https:") ? accountOrigin + "/" : ""
  const entry = { ...profile, ...ordinary, sample, accountUrl, operations: !!origin }
  if (profile.signedOut) return entry
  if (!record(data) || data.operations !== true) {
    if (origin) throw Error("Missing Work session")
    return entry
  }
  const designer = data.studio === true
  const testing = designer && record(data.testing) && typeof data.testing.name === "string" ? data.testing.name : ""
  if (!profile.org || (Array.isArray(data.roles) && data.roles.length === 0)) return { ...entry, designer, testing, operations: true, ...workNavigation([],designer) }
  const active = workSession(data,adapters)
  const listed = active.pages.map(({id,title,accent}) => {
    const design = active.designs.find(d => d.id === id)
    return {id,title,accent,initialFilter:design?.initialFilter ?? "attention",space:design?.space ?? "Finance",icon:appIcon(design ?? {kind:id === "receivables" || id === "cash-count" ? id : "records"})}
  })
  const navigation = workNavigation(listed,designer)
  const workApps = listed.map(({icon: _,...app}) => ({...app,group:navigation.workspaces.find(g => g.id !== "inbox" &&
    g.pages.some(p => p.id === app.id))!.id}))
  return { ...entry, ...navigation, designer, testing, operations: true, workPin: active.pin, practice: active.practice,
    environment: active.env, workHome: active.designs.length && workApps.length > 1 ? "@inbox" : workApps[0]?.id ?? "", workApps }
}
