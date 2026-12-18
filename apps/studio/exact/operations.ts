import { signInProfile } from "./dashboard.ts"
import { receivables } from "./receivables.ts"
import { planReceivables } from "./receivables-import.ts"
import { cashCount } from "./cash-count.ts"
import { record, workSession, type Send } from "./work-session.ts"

export const adapters = [{ ...receivables, planImport: planReceivables }, cashCount]
export const ordinary = { operations: false, workPin: "", environment: "", practice: false, sample: false, accountUrl: "",
  workHome: "", workApps: [] as { id: string; title: string; accent: string }[] }
export const sampleOrigin = "http://127.0.0.1:8791"

export function studioPath(origin: string, path: string) {
  return origin.startsWith("https:") && (path === "/api/me" || path.startsWith("/api/host/")) ? "/work" + path : path
}

export async function trySample(send: Send, actor: unknown) {
  if (actor !== "sam" && actor !== "kim") throw Error("Unknown sample person")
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
  if (!profile.org || (Array.isArray(data.roles) && data.roles.length === 0)) return { ...entry, operations: true }
  const active = workSession(data,adapters)
  const workApps = active.pages.map(({ id,title,accent }) => ({id,title,accent}))
  return { ...entry, operations: true, workPin: active.pin, practice: active.practice,
    environment: active.env, workHome: workApps[0]?.id ?? "", workApps }
}
