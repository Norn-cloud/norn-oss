import { createHmac, randomBytes } from "node:crypto"

export type StudioSession = {
  user: { id: string; name: string; email: string }
  organization: { id: string; name: string; role: string } | null
  environmentId: string | null
  amr: "password" | "magic_link" | "oauth"
  pin: string
}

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

export function studioSession({ origin, dispatch = fetch }: StudioService) {
  const url = new URL(origin)
  if (url.protocol !== "https:" || url.origin !== origin) throw Error("Use the Studio HTTPS origin")
  const secret = randomBytes(32)
  const mac = (value: unknown) => createHmac("sha256", secret).update(JSON.stringify(value)).digest("base64url")
  const readPins = new Map<string, Pick<StudioSession,"amr" | "pin"> & { scope: string; until: number }>()
  return async (request: Request, readPin?: string | null): Promise<StudioSession | null> => {
    const cookie = request.headers.get("cookie")
    if (!cookie) return null
    const read = async (path: string): Promise<unknown> => {
      const response = await dispatch(new Request(origin + path, {
        headers: { cookie, accept: "application/json" }, redirect: "error", cache: "no-store",
        signal: AbortSignal.timeout(5000),
      }))
      if (response.status === 401) return null
      if (response.status !== 200 || response.redirected) throw Error("Studio unavailable")
      return response.json()
    }
    const key = mac(cookie)
    const me = await read("/api/me")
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
    const known = readPins.get(key)
    if (request.method === "GET" && known && known.until > Date.now() && known.scope === scope && readPin === known.pin)
      return { user, organization, environmentId, amr: known.amr, pin: known.pin }
    readPins.delete(key)
    const account = await read("/api/auth/get-session")
    if (account === null) return null
    if (!record(account) || !record(account.session) || !record(account.user)) throw Error("Invalid Studio account")
    const session = account.session
    const amr = session.authMethod
    if (user.id !== session.userId || user.id !== account.user.id ||
        (amr !== "password" && amr !== "magic_link" && amr !== "oauth"))
      throw Error("Studio session changed")
    if (organization && session.activeOrganizationId != null && organization.id !== session.activeOrganizationId)
      throw Error("Studio workspace changed")
    const pin = mac([text(session.id), text(session.updatedAt), amr, scope])
    if (readPins.size >= 256) readPins.delete(readPins.keys().next().value!)
    readPins.set(key, { scope, amr, pin, until: Date.now() + 30_000 })
    return { user, organization, environmentId, amr, pin }
  }
}
