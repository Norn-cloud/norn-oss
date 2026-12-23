import { readDocument, member } from "../src/lib/exact.ts"
import { memberDuties, sessionBinding } from "./studio-schema.ts"
import { pickText } from "./generated-labels.ts"
import { timestamp } from "./work-items.ts"

type Transport = (path: string, init: RequestInit) => Promise<Response>
type Scope = { org: string; env: string; user: string; role: string; accessMode?: string; revision?: string; browserTools?:true; assistant?: "cards" | "drafts" }
type Tile = { id: string; label: string; x: number; y: number; kind: string; question: unknown }
type Reading = { value: string; status: string }
const record = (v: unknown): v is Record<string, unknown> => typeof v === "object" && v !== null && !Array.isArray(v)
function text(v: unknown): string {
  if (typeof v !== "string" || !v.trim() || /[\x00-\x1f\x7f]/.test(v)) throw Error("Invalid text")
  return v
}

export type ShellReads = { saved: boolean; flows: boolean }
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
  const evaluate = supports("/v1/questions:evaluate", "post", ["rows", "lineageRef", "freshness"])
  const run = ["id","flow","version","generation","state","createdCommitSeq","updatedCommitSeq","terminal","steps"]
  const launch = supports("/v1/runs","post",run) || supports("/v1/runs","post",run,"201")
  const inspect = supports("/v1/runs/{id}","get",run)
  return { saved: list && detail && evaluate, flows: list && detail && launch && inspect }
}

export function requireShellRead(reads: Readonly<ShellReads>, name: string) {
  if ((name === "saved" && !reads.saved) ||
      (["automationCatalog","startAutomationRun","readAutomationRun"].includes(name) && !reads.flows))
    throw Error("Shell read unavailable")
}

export async function signInProfile(send: Transport, locale = "") {
  let signedOut = false
  try {
    const profile = await accountProfile(async (path, init) => {
      const result = await send(path,init)
      signedOut = result.status === 401
      return result
    }, locale)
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

export function organizationName({ name, names }: Record<string, unknown>, locale: string) {
  const own = record(names) ? Object.fromEntries(Object.entries(names).flatMap(([tag, value]) => typeof value === "string" && value.trim() ? [[tag, value]] : [])) : undefined
  return text(pickText(own, locale) ?? name)
}

export async function accountProfile(send: Transport, locale = "") {
  const { user, organization, operations, sessionPin, environmentId, accessMode } = await sessionData(send, "/api/me")
  if (!record(user) || (organization !== null && !record(organization))) throw Error("Invalid session")
  const name = text(user.name || user.email)
  return {
    environment: typeof environmentId === "string" ? environmentId : "",
    accessMode: typeof accessMode === "string" ? accessMode : "",
    name, email: text(user.email), org: organization ? organizationName(organization, locale) : "",
    pin: JSON.stringify([text(user.id), organization ? text(organization.id) : null, ...(operations === true ? [text(sessionPin)] : [])]),
  }
}

export async function memberships(send: Transport, pin: string) {
  if (!pin) throw Error("Missing session")
  const { workspaces } = await sessionData(send, "/api/workspaces")
  return legacyMemberships(send, pin, workspaces)
}

export async function legacyMemberships(send: Transport, pin: string, workspaces: unknown, locale = "") {
  if (!Array.isArray(workspaces) || (await accountProfile(send)).pin !== pin) throw Error("Session changed")
  const seen = new Set<string>()
  const active = JSON.parse(pin)[1]
  return workspaces.map(item => {
    if (!record(item) || typeof item.active !== "boolean") throw Error("Invalid workspace")
    const id = text(item.id)
    if (item.active !== (id === active) || seen.has(id) || id === "." || id === ".." || /[\\/]/.test(id)) throw Error("Invalid workspace")
    seen.add(id)
    return { id, name: organizationName(item, locale), active: item.active, practice: item.practice === true, managed:item.managed === true }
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

function coordinate(v: unknown, min = 0): number {
  if (typeof v !== "number" || !Number.isInteger(v) || v < min || v > 1000) throw Error("Invalid layout")
  return v
}
function tile(v: unknown): Tile {
  if (!record(v) || !record(v.view) || !record(v.layout) || !record(v.question)) throw Error("Invalid tile")
  coordinate(v.layout.w, 1)
  coordinate(v.layout.h, 1)
  return { id: text(v.id), label: text(v.title), x: coordinate(v.layout.x), y: coordinate(v.layout.y),
    kind: text(v.view.kind), question: v.question }
}

function figure(raw: string) {
  const parts = /^(-?)(\d+)(\.\d+)?$/.exec(raw)
  if (!parts) return raw
  const [, sign, whole = "", fraction = ""] = parts
  return (sign ? "\u2212" : "") + whole.replace(/\B(?=(\d{3})+(?!\d))/g, ",") + fraction
}

const unavailable: Reading = { value: "", status: "Unavailable" }

function reading(raw: string): Reading {
  let answer: ReturnType<typeof readDocument<unknown>>
  try { answer = readDocument<unknown>(raw, "live") } catch { return unavailable }
  const { document: doc, numbers } = answer
  if (!record(doc) || !record(doc.rows) || typeof doc.lineageRef !== "string" ||
      !["exact", "fresh", "stale", "incomplete"].includes(String(doc.freshness))) return unavailable
  const read = numbers.get("/nowMs") ?? ""
  const asOf = /^[1-9]\d{11,13}$/.test(read) ? " · as of " + timestamp(new Date(Number(read)).toISOString()) : ""
  const freshness = doc.freshness === "stale" ? "Out of date" + asOf : doc.freshness === "incomplete" ? "Incomplete" : ""
  const qualified = (status: string) => freshness ? freshness + " · " + status : status
  const rows = Object.entries(doc.rows)
  if (rows.length === 0) return { value: "", status: freshness ? qualified("no rows returned") : "No data" }
  if (rows.length > 1) return { value: "", status: qualified(rows.length + " groups · Number tiles show a single total") }
  const [key, row] = rows[0]!
  if (!record(row)) return unavailable
  if (row.suppressed === true) return { value: "", status: "Withheld" }
  if (row.suppressed !== undefined && row.suppressed !== false) return unavailable
  const value = numbers.get("/rows/" + member(key) + "/value")
  if (typeof row.value !== "number" || !value) return { value: "", status: qualified("Not a number · Number tiles show a single total") }
  return { value: figure(value), status: freshness }
}

function viewKind(kind: string) {
  const words = kind.replace(/[_-]+/g," ").trim()
  return /^[\p{L}\p{N} ]{1,40}$/u.test(words) ? words.charAt(0).toLocaleUpperCase() + words.slice(1) : ""
}

export function workspaceScope(me: unknown): Scope {
  if (!record(me) || !record(me.organization) || !record(me.user)) throw new SessionFailure("Missing workspace", "unavailable")
  const binding = sessionBinding(me)
  const features = record(me.studioFeatures) ? me.studioFeatures : {}
  const assistant = features.recordAssistant === true ? features.dashboardDrafts === true ? "drafts" : "cards" : undefined
  return { org: text(me.organization.id), env: text(me.environmentId), user: text(me.user.id), role: text(me.organization.role),
    ...(me.workspaceContext && typeof me.accessMode === "string" ? {accessMode:me.accessMode} : {}),
    ...(binding ? {revision:binding.revision} : {}), ...(features.browserTools === true ? {browserTools:true} : {}),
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

export async function dashboardIndex(request: (path:string) => Promise<string>, query:string) {
  const list: unknown = JSON.parse(await request("/api/host/v1/definitions:list?kind=dashboard&limit=50&" + query))
  if (!record(list) || !Array.isArray(list.items) || list.items.length > 50) throw Error("Invalid catalog")
  const choices = list.items.flatMap(item => record(item) && item.kind === "dashboard" && item.lifecycle === "active"
    ? [{ id: text(item.id), label: text(item.title) }] : [])
  if (new Set(choices.map(c => c.id)).size !== choices.length) throw Error("Duplicate dashboard")
  return {choices,more:!!list.cursor}
}

export async function savedDashboard(send: Transport, id: string, expected: string) {
  if (id && !expected) throw Error("Workspace changed")
  const { request, active, pin, query, confirm } = await workspace(send, expected)
  const host = "/api/host/v1/"
  const page = { id: id || "index", pin, title: "Saved dashboards", version: "", more: false,
    choices: [] as { id: string; label: string }[], tiles: [] as ({ id: string; label: string } & Reading)[] }
  if (!id) {
    Object.assign(page,await dashboardIndex(request,query))
  } else {
    if (id === "." || id === ".." || /[\\/]/.test(id)) throw Error("Invalid dashboard")
    const doc: unknown = JSON.parse(await request(host + "definitions/" + encodeURIComponent(id) + "?" + query))
    if (!record(doc) || doc.id !== id || doc.kind !== "dashboard" || doc.lifecycle !== "active" ||
        typeof doc.version !== "number" || !Number.isSafeInteger(doc.version) || doc.version < 1 ||
        !record(doc.payload) || !Array.isArray(doc.payload.tiles) || doc.payload.tiles.length > 64) throw Error("Invalid dashboard")
    page.title = text(doc.payload.title)
    page.version = String(doc.version)
    const tiles = doc.payload.tiles.map(tile).sort((a, b) => a.y - b.y || a.x - b.x)
    if (new Set(tiles.map(t => t.id)).size !== tiles.length) throw Error("Duplicate tile")
    page.tiles = await Promise.all(tiles.map(async t => {
      if (t.kind !== "number") return { id: t.id, label: t.label, value: "",
        status: viewKind(t.kind) ? viewKind(t.kind) + " view · Not supported here yet" : "Unsupported view" }
      const response = await send(host + "questions:evaluate?" + query, {
        method: "POST", credentials: "same-origin", redirect: "error", cache: "no-store",
        headers: { "content-type": "application/json", "x-norn-expected-org": active.org, "x-norn-expected-env": active.env },
        body: JSON.stringify({ question: t.question }),
      })
      if (response.status === 401 || response.status === 409) throw Error("Session changed")
      const result = response.status === 200 ? reading(await response.text())
        : { value: "", status: response.status === 403 ? "Withheld" : "Unavailable" }
      return { id: t.id, label: t.label, ...result }
    }))
  }
  await confirm()
  return [page]
}
