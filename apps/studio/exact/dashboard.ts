import { memberDuties, sessionBinding } from "./studio-schema.ts"

type Transport = (path: string, init: RequestInit) => Promise<Response>
type Scope = { org: string; env: string; user: string; role: string; accessMode?: string; revision?: string; browserTools?:true; viewLookup?:true; assistant?: "cards" | "drafts" }
const record = (v: unknown): v is Record<string, unknown> => typeof v === "object" && v !== null && !Array.isArray(v)
function text(v: unknown): string {
  if (typeof v !== "string" || !v.trim() || /[\x00-\x1f\x7f]/.test(v)) throw Error("Invalid text")
  return v
}

export type ShellReads = { flows: boolean }
export type SessionFailureReason = "signed-out" | "denied" | "limited" | "unavailable"

export class SessionFailure extends Error {
  readonly reason: SessionFailureReason
  constructor(message: string, reason: SessionFailureReason) {
    super(message)
    this.reason = reason
  }
}

function refused(message: string, status: number) {
  return new SessionFailure(message, status === 401 ? "signed-out" : status === 403 ? "denied" : status === 429 ? "limited" : "unavailable")
}

export function responseSupport(api: unknown) {
  if (!record(api) || !record(api.paths)) throw Error("Missing runtime paths")
  const paths = api.paths
  const schemas = record(api.components) && record(api.components.schemas) ? api.components.schemas : {}
  function properties(input:unknown) {
    if (!record(input)) return null
    const ref = input.$ref
    const prefix = "#/components/schemas/"
    const schema = typeof ref === "string"
      ? (ref.startsWith(prefix) && Object.hasOwn(schemas, ref.slice(prefix.length)) ? schemas[ref.slice(prefix.length)] : null)
      : input
    return record(schema) && record(schema.properties) ? schema.properties : null
  }
  return (route: string, method: "get" | "post", fields: readonly string[], status = "200",
    arrays: Record<string,readonly string[]> = {}) => {
    const path = Object.hasOwn(paths, route) ? paths[route] : null
    const op = record(path) && Object.hasOwn(path, method) ? path[method] : null
    const responses = record(op) ? op.responses : null
    const response = record(responses) && Object.hasOwn(responses, status) ? responses[status] : null
    const content = record(response) && record(response.content) && Object.hasOwn(response.content, "application/json")
      ? response.content["application/json"] : null
    const body = record(content) ? properties(content.schema) : null
    return !!body && fields.every(field => Object.hasOwn(body, field)) && Object.entries(arrays).every(([name,required])=>{
      const list = Object.hasOwn(body,name) ? body[name] : null
      const entry = record(list) && list.type === "array" ? properties(list.items) : null
      return !!entry && required.every(field => Object.hasOwn(entry,field))
    })
  }
}

export function shellReads(api: unknown): ShellReads {
  const supports = responseSupport(api)
  const list = supports("/v1/definitions:list", "get", ["items", "cursor"])
  const detail = supports("/v1/definitions/{id}", "get", ["id", "kind", "lifecycle", "version", "payload"])
  const run = ["id","flow","version","generation","state","createdCommitSeq","updatedCommitSeq","terminal","steps"]
  const launch = supports("/v1/runs","post",run) || supports("/v1/runs","post",run,"201")
  const inspect = supports("/v1/runs/{id}","get",run)
  return { flows: list && detail && launch && inspect }
}

export function requireShellRead(reads: Readonly<ShellReads>, name: string) {
  if (["automationCatalog","startAutomationRun","readAutomationRun"].includes(name) && !reads.flows)
    throw Error("Shell read unavailable")
}

export async function signInProfile(send: Transport) {
  let signedOut = false
  try {
    const profile = await accountProfile(async (path, init) => {
      const result = await send(path,init)
      signedOut = result.status === 401
      return result
    })
    return { ...profile, signedOut: false }
  } catch (error) {
    if (signedOut) return { name: "", email: "", org: "", pin: "", signedOut: true }
    throw new SessionFailure("Session unavailable", error instanceof SessionFailure ? error.reason : "unavailable")
  }
}

async function sessionData(send: Transport, path: string, write = false, token = "") {
  const response = await send(path, {
    credentials: "same-origin", cache: "no-store", redirect: "error",
    ...(write ? { method: "POST", headers: { "content-type": "application/json", ...(token ? { "x-norn-session": token } : {}) }, body: "{}" } : {}),
  })
  if (!response.ok) throw refused("Session unavailable", response.status)
  const data: unknown = await response.json()
  if (!record(data)) throw Error("Invalid session")
  return data
}

export async function accountProfile(send: Transport) {
  const { user, organization, operations, sessionPin, environmentId, accessMode } = await sessionData(send, "/api/me")
  if (!record(user) || (organization !== null && !record(organization))) throw Error("Invalid session")
  const name = text(user.name || user.email)
  return {
    environment: typeof environmentId === "string" ? environmentId : "",
    accessMode: typeof accessMode === "string" ? accessMode : "",
    name, email: text(user.email), org: organization ? text(organization.name) : "",
    pin: JSON.stringify([text(user.id), organization ? text(organization.id) : null, ...(operations === true ? [text(sessionPin)] : [])]),
  }
}

export async function memberships(send: Transport, pin: string) {
  if (!pin) throw Error("Missing session")
  const { workspaces } = await sessionData(send, "/api/workspaces")
  return legacyMemberships(send, pin, workspaces)
}

export async function legacyMemberships(send: Transport, pin: string, workspaces: unknown) {
  if (!Array.isArray(workspaces) || (await accountProfile(send)).pin !== pin) throw Error("Session changed")
  const seen = new Set<string>()
  const active = JSON.parse(pin)[1]
  return workspaces.map(item => {
    if (!record(item) || typeof item.active !== "boolean") throw Error("Invalid workspace")
    const id = text(item.id)
    if (item.active !== (id === active) || seen.has(id) || id === "." || id === ".." || /[\\/]/.test(id)) throw Error("Invalid workspace")
    seen.add(id)
    return { id, name: text(item.name), active: item.active, practice: item.practice === true, managed:item.managed === true }
  })
}

export async function signOut(send: Transport, token = "") {
  const result = await sessionData(send, "/api/auth/sign-out", true, token)
  if (result.success !== true) throw Error("Sign out unconfirmed")
}

export async function changeSession(send: Transport, pin: string, destination: string) {
  if (!pin) throw Error("Missing session")
  const [actor,,token] = JSON.parse(pin)
  if (destination === "") {
    if ((await accountProfile(send)).pin !== pin) throw Error("Session changed")
    await signOut(send, token)
  } else {
    const choices = await memberships(send, pin)
    if (!choices.some(w => w.id === destination && !w.active)) throw Error("Unavailable workspace")
    const result = await sessionData(send, "/api/workspaces/" + encodeURIComponent(destination) + "/activate", true, token)
    if (result.activeOrganizationId !== destination) throw Error("Workspace unconfirmed")
    const fresh = await accountProfile(send)
    const [user,workspace,next] = JSON.parse(fresh.pin)
    if (user !== actor || workspace !== destination || (token && (!next || token === next))) throw Error("Session changed")
  }
  return { confirmed: true }
}

export function workspaceScope(me: unknown): Scope {
  if (!record(me) || !record(me.organization) || !record(me.user)) throw new SessionFailure("Missing workspace", "unavailable")
  const binding = sessionBinding(me)
  const features = record(me.studioFeatures) ? me.studioFeatures : {}
  const assistant = features.recordAssistant === true ? features.dashboardDrafts === true ? "drafts" : "cards" : undefined
  return { org: text(me.organization.id), env: text(me.environmentId), user: text(me.user.id), role: text(me.organization.role),
    ...(me.workspaceContext && typeof me.accessMode === "string" ? {accessMode:me.accessMode} : {}),
    ...(binding ? {revision:binding.revision} : {}), ...(features.browserTools === true ? {browserTools:true} : {}),
    ...(features.viewLookup === true ? {viewLookup:true} : {}),
    ...(assistant ? {assistant} : {}) }
}

export function workspacePin(me: unknown) {
  return JSON.stringify(workspaceScope(me))
}

export async function workspace(send: Transport, expected: string, requested: readonly string[] = [],
  cached?: () => unknown) {
  async function request(path: string, init: RequestInit = {}) {
    const response = await send(path, { ...init, credentials: "same-origin", redirect: "error", cache: "no-store" })
    if (response.status !== 200) throw refused("Dashboard unavailable", response.status)
    return response.text()
  }
  async function server(): Promise<unknown> {
    const headers: Record<string,string> = {"x-norn-session-projection":"1"}
    if (requested.length) headers["x-norn-session-duties"] = requested.join(",")
    return JSON.parse(await request("/api/me",{headers}))
  }
  function scope(me: unknown) {
    const active = workspaceScope(me)
    return {active,pin:workspacePin(me),duties:active.revision ? memberDuties(me,requested) : []}
  }
  const {active,pin,duties} = scope(cached ? await cached() : await server())
  if (expected && expected !== pin) throw Error("Workspace changed")
  const query = "orgId=" + encodeURIComponent(active.org) + "&environmentId=" + encodeURIComponent(active.env)
  async function confirm() {
    const current = scope(await server())
    if (current.pin !== pin || JSON.stringify(current.duties) !== JSON.stringify(duties))
      throw Error("Workspace changed")
  }
  return { request, active, pin, query, confirm, duties }
}
