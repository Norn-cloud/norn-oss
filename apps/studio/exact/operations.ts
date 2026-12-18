import { signInProfile } from "./dashboard.ts"
import { receivables } from "./receivables.ts"
import { planReceivables } from "./receivables-import.ts"
import { cashCount } from "./cash-count.ts"
import { record, workSession, type Send } from "./work-session.ts"

export const adapters = [{ ...receivables, planImport: planReceivables }, cashCount]
export const ordinary = { operations: false, workPin: "", role: "", environment: "", practice: false,
  workHome: "", workApps: [] as { id: string; title: string; accent: string }[] }

export async function studioIdentity(send: Send, localLogin = false) {
  let data: unknown
  const profile = await signInProfile(async (path,init) => {
    const response = await send(path,init)
    if (response.ok) data = await response.clone().json()
    return response
  })
  if (!record(data) || data.operations !== true) return { ...profile, ...ordinary, operations: localLogin && profile.signedOut }
  if (!profile.org) return { ...profile, ...ordinary, operations: true }
  const active = workSession(data,adapters)
  const workApps = active.pages.map(({ id,title,accent }) => ({id,title,accent}))
  return { ...profile, operations: true, workPin: active.pin, practice: active.practice, role: active.roles.join(" · "),
    environment: active.env, workHome: workApps[0]?.id ?? "", workApps }
}
