import { createHash, randomBytes } from "node:crypto"
import { existsSync, readFileSync, renameSync, writeFileSync } from "node:fs"
import type { OperationsHostUser, OperationsWorkspace } from "./operations-host.ts"
import type { StudioSession } from "./studio-session.ts"

const cookieFor = (request: Request) => "norn_sample_" + (new URL(request.url).port || "default")
const token = () => randomBytes(32).toString("base64url")
const stored = (id: string) => createHash("sha256").update(id).digest("hex")
const lifetime = 8 * 60 * 60
const openHeader = "x-norn-open-person"
const cookieText = (cookie: string, id: string, secure: boolean, root: string) =>
  cookie + "=" + id + "; HttpOnly; SameSite=Strict; Path=" + root + "; Max-Age=" + (id ? lifetime : 0) + (secure ? "; Secure" : "")
const settling = 60_000
const nobody = "none"
type Kept = StudioSession & { expires: number; unused?: boolean }
const reply = (value: unknown, status = 200, id?: string, cookie = "", secure = false, root = "/") => Response.json(value, {
  status, headers: {
    "cache-control": "no-store", "cross-origin-resource-policy": "same-origin", "x-content-type-options": "nosniff",
    ...(id === undefined ? {} : { "set-cookie": cookieText(cookie, id, secure, root) }),
  },
})

export function sampleSessions(users: Map<string, OperationsHostUser>, workspaces: Map<string, OperationsWorkspace>, root = "/", file = "") {
  const kept = () => {
    if (!file || !existsSync(file)) return []
    try {
      const entries = JSON.parse(readFileSync(file, "utf8")) as [string, Kept][]
      return entries.filter(([id, session]) => /^[0-9a-f]{64}$/.test(id) && session.expires > Date.now() && typeof session.pin === "string" && users.has(session.user.id) &&
        (!session.organization || workspaces.has(session.organization.id)))
    } catch {
      console.error("The saved sample sign-ins cannot be read. Everyone signs in again.")
      return []
    }
  }
  const sessions = new Map(kept())
  const keep = () => {
    if (!file) return
    writeFileSync(file + ".next", JSON.stringify([...sessions]), { mode: 0o600 })
    renameSync(file + ".next", file)
  }
  const carried = (request: Request) => {
    const cookie = cookieFor(request)
    return request.headers.get("cookie")?.split(";").map(item => item.trim())
      .find(item => item.startsWith(cookie + "="))?.slice(cookie.length + 1) ?? ""
  }
  const key = (request: Request) => stored(carried(request))
  const read = (request: Request) => {
    const session = sessions.get(key(request))
    if (!session || session.expires <= Date.now()) return null
    if (session.unused) {
      delete session.unused
      keep()
    }
    return session
  }
  const assignedTo = (person: OperationsHostUser) => [...workspaces.values()].filter(item => Object.hasOwn(person.workspaceRoles, item.id) || item.studio?.members.includes(person.id))
  const inside = (item: OperationsWorkspace | undefined) => item
    ? { organization: { id: item.id, name: item.name, role: "member" }, environmentId: item.environmentId }
    : { organization: null, environmentId: null }
  const replaced = new Map<string, number>()
  const replace = (old: string) => {
    for (const [id, until] of replaced) if (until <= Date.now()) replaced.delete(id)
    if (sessions.delete(old)) replaced.set(old, Date.now() + settling)
  }
  const chosen = (request: Request) => !!read(request) || (replaced.get(key(request)) ?? 0) > Date.now()
  const start = (person: OperationsHostUser, unused = false) => {
    for (const [id, session] of sessions) if (session.expires <= Date.now()) sessions.delete(id)
    if (sessions.size >= 128) {
      const oldest = [...sessions].find(([, session]) => session.unused)
      if (!oldest) return ""
      sessions.delete(oldest[0])
    }
    const id = token(), own = assignedTo(person)
    sessions.set(stored(id), {
      user: { id: person.id, name: person.name, email: person.id + "@example.org" },
      ...inside(own.length === 1 ? own[0] : undefined), pin: token(), amr: "password", expires: Date.now() + lifetime * 1000,
      ...unused ? { unused } : {},
    })
    keep()
    return id
  }
  function opened(request: Request, secure: boolean) {
    if (request.method !== "GET" || request.headers.get(openHeader) !== "1" || carried(request) || request.headers.get("sec-fetch-site") === "cross-site") return ""
    const openers = [...users.values()].filter(user => user.opens)
    const id = openers.length === 1 ? start(openers[0]!, true) : ""
    return id && cookieText(cookieFor(request), id, secure, root)
  }
  function handle(request: Request, path: string, secure: boolean, signOutPath = "") {
    const post = request.method === "POST"
    if (request.method === "GET" && path === "/api/demo/actors")
      return reply({ people: [...users.values()].map(({ id, name, note = "", noteArabic, opens }) => ({ id, name, note, ...noteArabic ? { noteArabic } : {}, ...opens ? { opens } : {} })), ...signOutPath ? { signOutPath } : {} })
    const enter = /^\/api\/demo\/actors\/([a-z0-9-]+)$/.exec(path)
    if (enter && post) {
      const person = users.get(enter[1]!)
      if (!person || request.headers.get("content-type") !== "application/json") return reply({}, 404)
      if (new URL(request.url).searchParams.has("opening") && chosen(request)) return reply({ success: true })
      replace(key(request))
      const id = start(person)
      return id ? reply({ success: true }, 200, id, cookieFor(request), secure, root) : reply({}, 429)
    }
    const session = read(request)
    if (!session) return null
    const own = assignedTo(users.get(session.user.id)!)
    if (request.method === "GET" && path === "/api/workspaces")
      return reply({ workspaces: own.map(item =>
        ({ id: item.id, name: item.name, ...item.names ? { names: item.names } : {}, practice: item.practice, managed:!!item.studio, active: item.id === session.organization?.id })) })
    const activate = /^\/api\/workspaces\/([^/]+)\/activate$/.exec(path)
    if (!post || (!activate && path !== "/api/auth/sign-out")) return null
    const pin = request.headers.get("x-norn-session")
    if (pin !== session.pin && (activate || pin !== null)) return reply({ status: "stale" }, 409)
    if (!activate) {
      sessions.delete(key(request))
      keep()
      return reply({ success: true }, 200, pin === null ? "" : nobody, cookieFor(request), secure, root)
    }
    const next = own.find(item => item.id === activate[1])
    if (!next) return reply({}, 404)
    Object.assign(session, inside(next), { pin: token() })
    keep()
    return reply({ activeOrganizationId: next.id })
  }
  return { handle, opened, read, clear: () => sessions.clear() }
}
