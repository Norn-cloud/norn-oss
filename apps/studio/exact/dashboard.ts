import { readDocument, member } from "../src/lib/exact.ts"

type Transport = (path: string, init: RequestInit) => Promise<Response>
type Scope = { org: string; env: string; user: string; role: string }
type Tile = { id: string; label: string; x: number; y: number; kind: string; question: unknown }
type Reading = { value: string; status: string }
const record = (v: unknown): v is Record<string, unknown> => typeof v === "object" && v !== null && !Array.isArray(v)
function text(v: unknown): string {
  if (typeof v !== "string" || !v.trim() || /[\x00-\x1f\x7f]/.test(v)) throw Error("Invalid text")
  return v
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
  } catch {
    if (signedOut) return { name: "", email: "", org: "", pin: "", signedOut: true }
    throw Error("Session unavailable")
  }
}

export async function signIn(send: Transport, email: unknown, otp: unknown) {
  if (typeof email !== "string" || typeof otp !== "string") return { status: "invalid" }
  email = email.trim().toLowerCase()
  if (!/^[^\s@]+@[^\s@]+\.[^\s@]+$/.test(String(email)) || (otp && !/^\d{6}$/.test(otp))) return { status: "invalid" }
  const response = await send(otp ? "/api/auth/sign-in/email-otp" : "/api/auth/email-otp/send-verification-otp", {
    method: "POST", cache: "no-store", credentials: "same-origin", redirect: "error",
    headers: { "content-type": "application/json" }, body: JSON.stringify(otp ? { email, otp } : { email, type: "sign-in" }),
  })
  if (!response.ok) return { status: response.status === 429 ? "limited" : "refused" }
  if (!otp) return { status: "sent" }
  const session = await send("/api/me", { cache: "no-store", credentials: "same-origin", redirect: "error" })
  const me: unknown = session.ok ? await session.json() : null
  return { status: record(me) && record(me.user) && typeof me.user.id === "string" && me.user.id &&
    typeof me.user.email === "string" && me.user.email.toLowerCase() === email ? "confirmed" : "unknown" }
}

async function sessionData(send: Transport, path: string, write = false, token = "") {
  const response = await send(path, {
    credentials: "same-origin", cache: "no-store", redirect: "error",
    ...(write ? { method: "POST", headers: { "content-type": "application/json", ...(token ? { "x-norn-session": token } : {}) }, body: "{}" } : {}),
  })
  if (!response.ok) throw Error("Session unavailable")
  const data: unknown = await response.json()
  if (!record(data)) throw Error("Invalid session")
  return data
}

export async function accountProfile(send: Transport) {
  const { user, organization, operations, sessionPin } = await sessionData(send, "/api/me")
  if (!record(user) || (organization !== null && !record(organization))) throw Error("Invalid session")
  const name = text(user.name || user.email)
  return {
    name, email: text(user.email), org: organization ? text(organization.name) : "",
    pin: JSON.stringify([text(user.id), organization ? text(organization.id) : null, ...(operations === true ? [text(sessionPin)] : [])]),
  }
}

export async function memberships(send: Transport, pin: string) {
  if (!pin) throw Error("Missing session")
  const { workspaces } = await sessionData(send, "/api/workspaces")
  if (!Array.isArray(workspaces) || (await accountProfile(send)).pin !== pin) throw Error("Session changed")
  const seen = new Set<string>()
  const active = JSON.parse(pin)[1]
  return workspaces.map(item => {
    if (!record(item) || typeof item.active !== "boolean") throw Error("Invalid workspace")
    const id = text(item.id)
    if (item.active !== (id === active) || seen.has(id) || id === "." || id === ".." || /[\\/]/.test(id)) throw Error("Invalid workspace")
    seen.add(id)
    return { id, name: text(item.name), active: item.active, practice: item.practice === true }
  })
}

export async function changeSession(send: Transport, pin: string, destination: string) {
  if (!pin) throw Error("Missing session")
  const [actor,,token] = JSON.parse(pin)
  if (destination === "") {
    if ((await accountProfile(send)).pin !== pin) throw Error("Session changed")
    const result = await sessionData(send, "/api/auth/sign-out", true, token)
    if (result.success !== true) throw Error("Sign out unconfirmed")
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

function reading(raw: string): Reading {
  const { document: doc, numbers } = readDocument<unknown>(raw, "live")
  if (!record(doc) || !record(doc.rows) || typeof doc.lineageRef !== "string" ||
      !["exact", "fresh", "stale", "incomplete"].includes(String(doc.freshness))) throw Error("Invalid answer")
  const rows = Object.entries(doc.rows)
  if (rows.length === 0) return { value: "", status: "No data" }
  const first = rows[0]
  if (!first || rows.length !== 1 || !record(first[1])) throw Error("Expected one bucket")
  const [key, row] = first
  if (row.suppressed === true) return { value: "", status: "Withheld" }
  const value = numbers.get("/rows/" + member(key) + "/value")
  if (typeof row.value !== "number" || !value || (row.suppressed !== undefined && row.suppressed !== false)) throw Error("Missing value")
  return { value, status: doc.freshness === "stale" ? "Out of date" : doc.freshness === "incomplete" ? "Incomplete" : "Current" }
}

export async function workspace(send: Transport, expected: string) {
  async function request(path: string, init: RequestInit = {}) {
    const response = await send(path, { ...init, credentials: "same-origin", redirect: "error", cache: "no-store" })
    if (response.status !== 200) throw Error("Dashboard unavailable")
    return response.text()
  }
  async function scope(): Promise<Scope> {
    const me: unknown = JSON.parse(await request("/api/me"))
    if (!record(me) || !record(me.organization) || !record(me.user)) throw Error("Missing workspace")
    return { org: text(me.organization.id), env: text(me.environmentId), user: text(me.user.id), role: text(me.organization.role) }
  }
  const active = await scope()
  const pin = JSON.stringify(active)
  if (expected && expected !== pin) throw Error("Workspace changed")
  const query = "orgId=" + encodeURIComponent(active.org) + "&environmentId=" + encodeURIComponent(active.env)
  async function confirm() {
    if (JSON.stringify(await scope()) !== pin) throw Error("Workspace changed")
  }
  return { request, active, pin, query, confirm }
}

export async function savedDashboard(send: Transport, id: string, expected: string) {
  if (id && !expected) throw Error("Workspace changed")
  const { request, active, pin, query, confirm } = await workspace(send, expected)
  const host = "/api/host/v1/"
  const page = { id: id || "index", pin, title: "Saved dashboards", version: "", more: false,
    choices: [] as { id: string; label: string }[], tiles: [] as ({ id: string; label: string } & Reading)[] }
  if (!id) {
    const list: unknown = JSON.parse(await request(host + "definitions:list?kind=dashboard&limit=50&" + query))
    if (!record(list) || !Array.isArray(list.items) || list.items.length > 50) throw Error("Invalid catalog")
    page.more = !!list.cursor
    for (const item of list.items) {
      if (!record(item) || item.kind !== "dashboard" || item.lifecycle !== "active") continue
      page.choices.push({ id: text(item.id), label: text(item.title) })
    }
    if (new Set(page.choices.map(c => c.id)).size !== page.choices.length) throw Error("Duplicate dashboard")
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
    for (const t of tiles) {
      let result: Reading = { value: "", status: "Unsupported view" }
      if (t.kind === "number") {
        const response = await send(host + "questions:evaluate?" + query, {
          method: "POST", credentials: "same-origin", redirect: "error", cache: "no-store",
          headers: { "content-type": "application/json", "x-norn-expected-org": active.org, "x-norn-expected-env": active.env },
          body: JSON.stringify({ question: t.question }),
        })
        if (response.status === 401 || response.status === 409) throw Error("Session changed")
        if (response.status === 200) result = reading(await response.text())
        else result = { value: "", status: response.status === 403 ? "Withheld" : "Unavailable" }
      }
      page.tiles.push({ id: t.id, label: t.label, ...result })
    }
  }
  await confirm()
  return [page]
}
