import { createHmac, randomBytes } from "node:crypto"
import { sessionBinding } from "../exact/session-profile.ts"

export type StudioSession = {
  user: { id: string; name: string; email: string }
  organization: { id: string; name: string; role: string } | null
  environmentId: string | null
  amr: "password" | "magic_link" | "oauth"
  pin: string
  accountRevision?: string
}

export class MembershipChanged extends Error {}

export type StudioService = {
  origin: string
  dispatch?: (request: Request) => Promise<Response>
}

const record = (value: unknown): value is Record<string, unknown> =>
  typeof value === "object" && value !== null && !Array.isArray(value)

function text(value: unknown) {
  if (typeof value !== "string" || !value.trim() || /[\x00-\x1f\x7f]/.test(value)) throw Error("Invalid Studio session")
  return value
}

function authentication(value:unknown) {
  if (value !== "password" && value !== "magic_link" && value !== "oauth") throw Error("Unsupported Studio session")
  return value
}

export function studioSession({ origin, dispatch = fetch }: StudioService) {
  const url = new URL(origin)
  if (url.protocol !== "https:" || url.origin !== origin) throw Error("Use the Studio HTTPS origin")
  const secret = randomBytes(32)
  const mac = (value: unknown) => createHmac("sha256", secret).update(JSON.stringify(value)).digest("base64url")
  const readPins = new Map<string, Pick<StudioSession,"amr" | "pin"> & { scope: string; until: number }>()
  const queued = new Map<string,Promise<unknown>>()
  function queuedProfile(key:string,lookup:()=>Promise<unknown>) {
    const pending = queued.get(key)
    if (pending) return pending
    if (queued.size >= 256) return lookup()
    const result = new Promise<unknown>(resolve => setImmediate(() => {
      queued.delete(key)
      resolve(lookup())
    }))
    queued.set(key,result)
    return result
  }
  return async (request: Request, readPin?: string | null): Promise<StudioSession | null> => {
    const cookie = request.headers.get("cookie")
    if (!cookie) return null
    const read = async (path: string): Promise<unknown> => {
      const response = await dispatch(new Request(origin + path, {
        headers: { cookie, accept: "application/json", ...(path === "/api/me" ? {"x-norn-session-projection":"1"} : {}) },
        redirect: "error", cache: "no-store",
        signal: AbortSignal.timeout(5000),
      }))
      if (response.status === 401) return null
      if (response.status === 403) throw new MembershipChanged("Workspace access changed")
      if (response.status !== 200 || response.redirected) throw Error("Studio unavailable")
      return response.json()
    }
    const key = mac(cookie)
    const me = await (request.method === "GET" && readPin
      ? queuedProfile(mac([key,readPin]),() => read("/api/me"))
      : read("/api/me"))
    if (me === null) {
      readPins.delete(key)
      return null
    }
    if (!record(me) || !record(me.user) || (me.organization !== null && !record(me.organization)))
      throw Error("Invalid Studio membership")
    const user = { id: text(me.user.id), name: text(me.user.name || me.user.email), email: text(me.user.email) }
    const organization = me.organization && {
      id: text(me.organization.id), name: text(me.organization.name), role: text(me.organization.role),
    }
    const environmentId = me.environmentId === null ? null : text(me.environmentId)
    if (!organization && environmentId) throw Error("Studio workspace changed")
    const scope = mac([user.id, organization?.id, organization?.role, environmentId])
    if (Object.hasOwn(me,"sessionBinding")) readPins.delete(key)
    const binding = sessionBinding(me)
    if (binding) {
      const amr = binding.authMethod
      return { user, organization, environmentId, amr, accountRevision:binding.revision, pin: mac(["membership",binding.revision,amr,scope]) }
    }
    const known = readPins.get(key)
    if (request.method === "GET" && known && known.until > Date.now() && known.scope === scope && readPin === known.pin)
      return { user, organization, environmentId, amr: known.amr, pin: known.pin }
    readPins.delete(key)
    const account = await read("/api/auth/get-session")
    if (account === null) return null
    if (!record(account) || !record(account.session) || !record(account.user)) throw Error("Invalid Studio account")
    const session = account.session
    const amr = authentication(session.authMethod)
    if (user.id !== session.userId || user.id !== account.user.id)
      throw Error("Studio session changed")
    if (organization && session.activeOrganizationId != null && organization.id !== session.activeOrganizationId)
      throw Error("Studio workspace changed")
    const pin = mac([text(session.id), text(session.updatedAt), amr, scope])
    if (readPins.size >= 256) readPins.delete(readPins.keys().next().value!)
    readPins.set(key, { scope, amr, pin, until: Date.now() + 30_000 })
    return { user, organization, environmentId, amr, pin }
  }
}
