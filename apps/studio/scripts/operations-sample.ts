import { createHash, randomBytes } from "node:crypto"
import { existsSync, readFileSync, renameSync, writeFileSync } from "node:fs"
import type { OperationsHostUser, OperationsWorkspace } from "./operations-host.ts"
import type { StudioSession } from "./studio-session.ts"

const cookieFor = (request: Request) => "norn_sample_" + (new URL(request.url).port || "default")
const token = () => randomBytes(32).toString("base64url")
const stored = (id: string) => createHash("sha256").update(id).digest("hex")
const lifetime = 8 * 60 * 60
const reply = (value: unknown, status = 200, id?: string, cookie = "", secure = false, root = "/") => Response.json(value, {
  status, headers: {
    "cache-control": "no-store", "cross-origin-resource-policy": "same-origin",
    ...(id === undefined ? {} : { "set-cookie": cookie + "=" + id + "; HttpOnly; SameSite=Strict; Path=" + root + "; Max-Age=" + (id ? lifetime : 0) + (secure ? "; Secure" : "") }),
  },
})

export function sampleSessions(users: Map<string, OperationsHostUser>, workspaces: Map<string, OperationsWorkspace>, root = "/", file = "") {
  const kept = () => {
    if (!file || !existsSync(file)) return []
    try {
      const entries = JSON.parse(readFileSync(file, "utf8")) as [string, StudioSession & { expires: number }][]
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
  const key = (request: Request) => {
    const cookie = cookieFor(request)
    return stored(request.headers.get("cookie")?.split(";").map(item => item.trim())
      .find(item => item.startsWith(cookie + "="))?.slice(cookie.length + 1) ?? "")
  }
  const read = (request: Request) => {
    const session = sessions.get(key(request))
    return session && session.expires > Date.now() ? session : null
  }
  function handle(request: Request, path: string, secure: boolean) {
    const post = request.method === "POST"
    if (request.method === "GET" && path === "/api/demo/actors")
      return reply({ people: [...users.values()].map(({ id, name, note = "" }) => ({ id, name, note })) })
    const enter = /^\/api\/demo\/actors\/([a-z0-9-]+)$/.exec(path)
    if (enter && post) {
      const person = users.get(enter[1]!)
      if (!person || request.headers.get("content-type") !== "application/json") return reply({}, 404)
      sessions.delete(key(request))
      for (const [id, session] of sessions) if (session.expires <= Date.now()) sessions.delete(id)
      if (sessions.size >= 128) return reply({}, 429)
      const id = token()
      sessions.set(stored(id), {
        user: { id: person.id, name: person.name, email: person.id + "@example.org" },
        organization: null, environmentId: null, pin: token(), amr: "password", expires: Date.now() + lifetime * 1000,
      })
      keep()
      return reply({ success: true }, 200, id, cookieFor(request), secure, root)
    }
    const session = read(request)
    if (!session) return null
    const person = users.get(session.user.id)!
    const assigned = (id: string) => Object.hasOwn(person.workspaceRoles, id) || workspaces.get(id)?.studio?.members.includes(person.id)
    if (request.method === "GET" && path === "/api/workspaces")
      return reply({ workspaces: [...workspaces.values()].filter(item => assigned(item.id)).map(item =>
        ({ id: item.id, name: item.name, practice: item.practice, managed:!!item.studio, active: item.id === session.organization?.id })) })
    const activate = /^\/api\/workspaces\/([^/]+)\/activate$/.exec(path)
    if (!post || (!activate && path !== "/api/auth/sign-out")) return null
    if (request.headers.get("x-norn-session") !== session.pin) return reply({ status: "stale" }, 409)
    if (!activate) {
      sessions.delete(key(request))
      keep()
      return reply({ success: true }, 200, "", cookieFor(request), secure, root)
    }
    const next = workspaces.get(activate[1]!)
    if (!next || !assigned(next.id)) return reply({}, 404)
    session.organization = { id: next.id, name: next.name, role: "member" }
    session.environmentId = next.environmentId
    session.pin = token()
    keep()
    return reply({ activeOrganizationId: next.id })
  }
  return { handle, read, clear: () => sessions.clear() }
}
