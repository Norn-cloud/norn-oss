import { accountProfile, changeSession, legacyMemberships, signOut } from "./dashboard.ts"
import { AccessEnded, recordInitials } from "./work-items.ts"
import type { Send } from "./work-session.ts"

export type OrganizationOption = {
  key: string
  id: string
  name: string
  initials: string
  logo: string
  tone: string
  environment: string
  accessMode: string
  role: string
  status: string
  hasCell: boolean
  active: boolean
  direct: boolean
  contextNote: string
}
export type OrganizationDirectory = {
  direct: boolean
  selectedKey: string
  currentName: string
  currentInitials: string
  currentLogo: string
  currentTone: string
  currentContext: string
  currentMode: string
  currentStatus: string
  notice: string
  items: OrganizationOption[]
}

type TabStorage = {
  getItem(key: string): string | null
  setItem(key: string, value: string): void
  removeItem(key: string): void
}
type Selection = {
  actor: string
  context: string
  id: string
  environmentId: string
  accessMode: string
  selectionKey: string
  sessionRevision: string
}
const projection = "x-norn-session-projection"
const contextHeader = "x-norn-workspace-context"
const read = { credentials: "same-origin", cache: "no-store", redirect: "error" } as const
const record = (v: unknown): v is Record<string, unknown> => !!v && typeof v === "object" && !Array.isArray(v)
const valid = (v: unknown): v is string => typeof v === "string" && !!v.trim() && !/[\x00-\x1f\x7f]/.test(v)
const text = (v: unknown) => valid(v) ? v : ""
const mode = (v: unknown) => v === "member" || v === "guest" || v === "practice" ? v : ""
const token = (v: unknown) => typeof v === "string" && /^[A-Za-z0-9._~-]{1,256}$/.test(v) ? v : ""
const revisionHash = (v: unknown) => typeof v === "string" && /^[a-f0-9]{64}$/.test(v) ? v : ""
const keyFor = (id: string, env: string, access: string, origin: string) => JSON.stringify([id, env, access, origin])

function encodeTabMarker(entry: Selection) {
  return JSON.stringify({ v: 1, k: entry.selectionKey, u: entry.actor, r: entry.sessionRevision })
}

function parseTabMarker(raw: string, origin: string) {
  if (!raw || raw.length > 1024 || !origin.startsWith("https://")) return null
  try {
    const parsed: unknown = JSON.parse(raw)
    if (!record(parsed) || parsed.v !== 1 || !valid(parsed.u) || typeof parsed.k !== "string") return null
    const rev = revisionHash(parsed.r)
    if (!rev) return null
    const tuple: unknown = JSON.parse(parsed.k)
    if (!Array.isArray(tuple) || tuple.length !== 4) return null
    const [id, environmentId, rawMode, markerOrigin] = tuple
    const accessMode = mode(rawMode)
    if (!valid(id) || !valid(environmentId) || !accessMode || accessMode === "guest" || markerOrigin !== origin) return null
    const selectionKey = keyFor(id, environmentId, accessMode, origin)
    if (selectionKey !== parsed.k) return null
    return { actor: parsed.u, id, environmentId, accessMode, selectionKey, sessionRevision: rev }
  } catch { return null }
}

function logo(value: unknown) {
  if (!valid(value) || /[\s\\]/.test(value)) return ""
  if (/^\/(?!\/)/.test(value)) return value
  if (!/^https:\/\/[^/]/i.test(value)) return ""
  try {
    const url = new URL(value)
    return url.hostname && !url.username && !url.password ? url.href : ""
  } catch { return "" }
}

function tone(id: string) {
  if (!id) return ""
  const tones = ["indigo", "emerald", "amber", "violet", "sky", "gold"]
  let hash = 2166136261
  for (let i = 0; i < id.length; i++) hash = Math.imul(hash ^ id.charCodeAt(i), 16777619)
  return tones[(hash >>> 0) % tones.length]!
}

function subtitle(environment: string, role: string, access: string) {
  const label = access === "practice" ? "Practice" : access === "guest" ? "Guest" : access === "sample" ? "Sample" : ""
  return [label, environment, role].filter(Boolean).join(" · ")
}

export function organizationProfile(data: unknown, sample = false) {
  const me = record(data) ? data : {}
  const org = record(me.organization) ? me.organization : {}
  const orgMode = sample ? "sample" : me.practice === true ? "practice" : mode(me.accessMode)
  return {
    orgInitials: recordInitials(text(org.name)), orgLogo: logo(org.logo), orgTone: tone(text(org.id)),
    orgContext: subtitle(text(me.environmentId), text(org.role), orgMode), orgMode, orgDirect: !!token(me.workspaceContext),
  }
}

function directEntry(value: unknown, origin: string) {
  if (!record(value) || !origin.startsWith("https://") || value.deployment !== origin ||
      !valid(value.id) || !valid(value.name) || typeof value.hasCell !== "boolean" ||
      !(value.environmentId === null || valid(value.environmentId))) return
  const { id, name, hasCell } = value
  const accessMode = mode(value.accessMode), environment = text(value.environmentId), role = text(value.role)
  const declared = text(value.status)
  if (!accessMode || !["available", "pending", "unavailable", "revoked", "expired"].includes(declared)) return
  const context = accessMode !== "guest" && hasCell && environment && declared === "available" ? token(value.context) : ""
  const status = !context && declared === "available" ? "unavailable" : declared
  const contextNote = status === "available" ? subtitle(environment, role, accessMode) :
    accessMode === "guest" && declared === "available" ? "Guest · Unavailable" :
    status === "unavailable" && !hasCell ? "Cell unavailable" : status.charAt(0).toUpperCase() + status.slice(1)
  const option = { key: keyFor(id, environment, accessMode, origin), id, name, initials: recordInitials(name),
    logo: logo(value.logo), tone: tone(id), environment, accessMode, role, status, hasCell, active: false, direct: true, contextNote }
  return { option, context }
}

const reasons = {
  CONTEXT_INVALID: "The workspace selection is invalid. Choose a workspace again.",
  UNAUTHORIZED: "Your session ended. Sign in again.",
  WORKSPACE_ACCESS_DENIED: "Workspace access was denied. Choose another workspace.",
  WORKSPACE_CHANGED: "Your workspace changed. Choose a workspace again.",
  WORKSPACE_UNAVAILABLE: "The workspace is unavailable. Choose another workspace.",
}
type Reason = keyof typeof reasons
const isReason = (s: unknown): s is Reason => typeof s === "string" && Object.hasOwn(reasons, s)

function browserStorage(): TabStorage | undefined {
  try { return (globalThis as { sessionStorage?: TabStorage }).sessionStorage } catch { return undefined }
}

export function createWorkspaceTab(transport: Send, origin: string, storage: TabStorage | undefined = browserStorage(),
  route: (path: string) => string = path => path) {
  const storageKey = "norn.workspace.v1:" + origin
  let selected: Selection | undefined
  let fence: { actor: string; reason: Reason } | undefined
  let revision = 0
  let switching = false

  function save() {
    try {
      if (selected || fence) storage?.setItem(storageKey, JSON.stringify(selected ?? fence))
      else storage?.removeItem(storageKey)
    } catch { storage = undefined }
  }
  function invalidate(actor: string, reason: Reason) {
    revision++
    selected = undefined
    fence = { actor, reason }
    save()
    return new AccessEnded(reasons[reason])
  }
  try {
    const saved: unknown = JSON.parse(storage?.getItem(storageKey) ?? "null")
    if (record(saved) && valid(saved.actor)) {
      const { actor, id, environmentId, selectionKey, reason } = saved
      const context = token(saved.context), accessMode = mode(saved.accessMode)
      if (isReason(reason)) fence = { actor, reason }
      else if (context && accessMode && valid(id) && valid(environmentId) && origin.startsWith("https://") &&
          selectionKey === keyFor(id, environmentId, accessMode, origin))
        selected = { actor, context, id, environmentId, accessMode, selectionKey, sessionRevision: revisionHash(saved.sessionRevision) }
      else invalidate(actor, "CONTEXT_INVALID")
    }
  } catch { storage?.removeItem(storageKey) }

  function check(version: number) {
    if (version !== revision) throw new AccessEnded("Workspace changed")
  }

  async function checkError(response: Response, actor: string, version: number, account: boolean) {
    if (![400, 401, 403, 409].includes(response.status)) return
    const body: unknown = await response.clone().json().catch(() => null)
    check(version)
    if (record(body) && isReason(body.code)) throw invalidate(actor, body.code)
    if (account || response.status === 401)
      throw invalidate(actor, response.status === 401 ? "UNAUTHORIZED" : "WORKSPACE_CHANGED")
  }

  async function scoped(path: string, init: RequestInit, entry: Selection, version: number) {
    const headers = new Headers(init.headers)
    headers.set(contextHeader, entry.context)
    headers.set(projection, "1")
    const me = path === "/api/me" || path === "/work/api/me"
    if ((path.startsWith("/api/host/") || path.startsWith("/api/connectors/")) && (init.method ?? "GET") !== "GET") {
      for (const [name, value] of [["x-norn-expected-org", entry.id], ["x-norn-expected-env", entry.environmentId]] as const) {
        if (headers.has(name) && headers.get(name) !== value) throw new AccessEnded("Workspace changed")
        headers.set(name, value)
      }
    }
    const response = await transport(path, { ...init, ...read, headers })
    check(version)
    await checkError(response, entry.actor, version, me)
    if (me && response.ok) {
      const body: unknown = await response.clone().json().catch(() => null)
      check(version)
      if (!record(body) || !record(body.user) || body.user.id !== entry.actor ||
          !record(body.organization) || body.organization.id !== entry.id || body.environmentId !== entry.environmentId ||
          (path === "/api/me" && body.workspaceContext !== entry.context) ||
          (body.accessMode !== undefined && body.accessMode !== entry.accessMode))
        throw invalidate(entry.actor, "WORKSPACE_CHANGED")
      if (path === "/api/me") {
        const bindingRev = record(body.sessionBinding) ? revisionHash(body.sessionBinding.revision) : ""
        if (!bindingRev || (entry.sessionRevision && bindingRev !== entry.sessionRevision))
          throw invalidate(entry.actor, "WORKSPACE_CHANGED")
        return Response.json({ ...body, accessMode: entry.accessMode })
      }
    }
    if (path === "/api/connectors/status" && response.ok)
      return Response.json({ linked: false })
    return response
  }

  function capture(): Send {
    const version = revision
    return async (input, init) => {
      check(version)
      const path = route(input)
      const bound = path === "/api/me" || ["/api/host/", "/api/connectors/", "/work/api/"].some(p => path.startsWith(p))
      if (bound && (switching || fence)) throw new AccessEnded(fence ? reasons[fence.reason] : "Workspace changing")
      const response = bound && selected ? await scoped(path, init, selected, version) : await transport(path, init)
      check(version)
      return response
    }
  }

  async function discover(pin: string) {
    const [actor] = JSON.parse(pin)
    if (!valid(actor) || (selected && actor !== selected.actor) || (fence && actor !== fence.actor)) throw Error("Session changed")
    const version = revision
    const response = await transport("/api/workspaces?contexts=1", { ...read, method: "GET" })
    if (selected || fence) await checkError(response, actor, version, true)
    if (response.status !== 200) throw Error("Workspace directory unavailable")
    const body: unknown = await response.json()
    check(version)
    if (!record(body) || !Array.isArray(body.workspaces)) throw Error("Invalid directory")
    if (body.contextVersion !== 1) {
      if (selected || fence) throw invalidate(actor, "WORKSPACE_UNAVAILABLE")
      const legacy = await legacyMemberships(capture(), pin, body.workspaces)
      return { direct: false as const, actor, legacy, items: legacy.map(item => ({
        id: item.id, name: item.name, key: item.id, active: item.active, direct: false,
        initials: recordInitials(item.name), logo: "", tone: tone(item.id), role: "", environment: "",
        accessMode: item.practice ? "practice" : "", status: "available", hasCell: false,
        contextNote: item.practice ? "Practice" : "",
      })) }
    }
    const contexts = new Map<string, string>()
    const items: OrganizationOption[] = []
    for (const row of body.workspaces) {
      const entry = directEntry(row, origin)
      if (!entry) continue
      const { option, context } = entry
      if (contexts.has(option.key)) throw Error("Ambiguous workspace")
      contexts.set(option.key, context)
      option.active = selected?.selectionKey === option.key && !!context && context === selected.context
      items.push(option)
    }
    if (selected) {
      const fresh = contexts.get(selected.selectionKey)
      if (!fresh) invalidate(actor, "WORKSPACE_UNAVAILABLE")
      else if (fresh !== selected.context) invalidate(actor, "WORKSPACE_CHANGED")
    }
    return { direct: true as const, actor, contexts, items }
  }

  async function directory(pin: string): Promise<OrganizationDirectory> {
    try {
      const { direct, items } = await discover(pin)
      if (direct && !fence) {
        const profile = await accountProfile(capture())
        if (profile.pin !== pin) throw Error("Session changed")
        if (!selected) {
          const matches = items.filter(item => item.id === JSON.parse(pin)[1] && item.environment === profile.environment &&
            (!profile.accessMode || profile.accessMode === item.accessMode) && item.status === "available")
          if (matches.length === 1) matches[0]!.active = true
        }
      }
      const current = items.find(item => item.active)
      return { direct, items, selectedKey: current?.key ?? "", currentName: current?.name ?? "",
        currentInitials: current?.initials ?? "", currentLogo: current?.logo ?? "", currentTone: current?.tone ?? "",
        currentContext: current?.contextNote ?? "", currentMode: current?.accessMode ?? "", currentStatus: current?.status ?? "",
        notice: fence ? reasons[fence.reason] : "" }
    } catch (error) {
      if (fence) {
        return { direct: true, items: [], selectedKey: "", currentName: "", currentInitials: "", currentLogo: "",
          currentTone: "neutral", currentContext: "", currentMode: "", currentStatus: "", notice: reasons[fence.reason] }
      }
      throw error
    }
  }

  async function select(pin: string, key: string, byId = false) {
    if (switching) throw Error("Workspace changing")
    if (key === "") {
      const direct = !!(selected || fence)
      switching = true
      try {
        if (direct) {
          if (JSON.parse(pin)[0] !== (selected ?? fence)?.actor) throw Error("Session changed")
          await signOut(transport)
        } else await changeSession(transport, pin, "")
      } finally {
        switching = false
        revision++
        selected = fence = undefined
        save()
      }
      return { confirmed: true, direct, notice: "", selection: "" }
    }
    const discovery = await discover(pin)
    const { direct, actor, items } = discovery
    const matches = items.filter(item => item.key === key || (byId && item.id === key))
    const entry = matches.length === 1 ? matches[0] : undefined
    if (!entry || entry.status !== "available") throw Error("Unavailable workspace")
    if (!direct) {
      await changeSession(capture(), pin, entry.id)
    } else {
      const context = discovery.contexts.get(entry.key)
      if (!context) throw Error("Unavailable workspace")
      const candidate: Selection = { actor, context, selectionKey: entry.key, id: entry.id,
        environmentId: entry.environment, accessMode: entry.accessMode, sessionRevision: "" }
      const version = ++revision
      switching = true
      try {
        const response = await scoped("/api/me", read, candidate, version)
        check(version)
        if (response.status !== 200) throw Error("Workspace unconfirmed")
        const confirmedBody: unknown = await response.clone().json().catch(() => null)
        const bindingRev = record(confirmedBody) && record(confirmedBody.sessionBinding)
          ? revisionHash(confirmedBody.sessionBinding.revision) : ""
        if (!bindingRev) throw invalidate(actor, "WORKSPACE_CHANGED")
        selected = { ...candidate, sessionRevision: bindingRev }
        fence = undefined
        save()
      } catch (error) {
        if (revision === version) invalidate(actor, "WORKSPACE_UNAVAILABLE")
        throw error
      } finally { switching = false }
    }
    return { confirmed: true, direct, notice: "", selection: direct && selected ? encodeTabMarker(selected) : "" }
  }

  async function restore(persisted: string) {
    if (!persisted || fence) return
    if (selected && encodeTabMarker(selected) === persisted) return
    const marker = parseTabMarker(persisted, origin)
    if (!marker) {
      const probe = await transport("/api/me", { ...read, method: "GET" }).catch(() => null)
      if (probe?.status === 401) { invalidate("session", "UNAUTHORIZED"); return }
      const body: unknown = probe?.ok ? await probe.json().catch(() => null) : null
      const actor = record(body) && record(body.user) && valid(body.user.id) ? body.user.id : "session"
      invalidate(actor, "CONTEXT_INVALID")
      return
    }
    const version = ++revision
    switching = true
    try {
      const response = await transport("/api/workspaces?contexts=1", { ...read, method: "GET" })
      check(version)
      if (response.status === 401) { invalidate(marker.actor, "UNAUTHORIZED"); return }
      if (response.status !== 200) { invalidate(marker.actor, "WORKSPACE_UNAVAILABLE"); return }
      const body: unknown = await response.json().catch(() => null)
      check(version)
      if (!record(body) || !Array.isArray(body.workspaces) || body.contextVersion !== 1) {
        invalidate(marker.actor, "WORKSPACE_UNAVAILABLE")
        return
      }
      let matched: { option: OrganizationOption; context: string } | undefined
      for (const row of body.workspaces) {
        const entry = directEntry(row, origin)
        if (entry && entry.option.key === marker.selectionKey) {
          if (matched) { invalidate(marker.actor, "WORKSPACE_UNAVAILABLE"); return }
          matched = entry
        }
      }
      if (!matched || !matched.context || matched.option.status !== "available") {
        invalidate(marker.actor, "WORKSPACE_UNAVAILABLE")
        return
      }
      const candidate: Selection = {
        actor: marker.actor, context: matched.context, selectionKey: marker.selectionKey,
        id: marker.id, environmentId: marker.environmentId, accessMode: marker.accessMode,
        sessionRevision: marker.sessionRevision,
      }
      const confirmed = await scoped("/api/me", read, candidate, version)
      check(version)
      if (confirmed.status !== 200) { invalidate(marker.actor, "WORKSPACE_UNAVAILABLE"); return }
      const confirmedBody: unknown = await confirmed.clone().json().catch(() => null)
      const bindingRev = record(confirmedBody) && record(confirmedBody.sessionBinding)
        ? revisionHash(confirmedBody.sessionBinding.revision) : ""
      selected = { ...candidate, sessionRevision: marker.sessionRevision || bindingRev }
      fence = undefined
      save()
    } catch {
      if (revision === version && !fence) invalidate(marker.actor, "WORKSPACE_UNAVAILABLE")
    } finally { switching = false }
  }

  async function accounts(pin: string) {
    const list = await discover(pin)
    if (!list.direct) return list.legacy
    const available = list.items.filter(item => item.status === "available")
    const counts = new Map<string, number>()
    for (const item of available) counts.set(item.name, (counts.get(item.name) ?? 0) + 1)
    return available.map(item => ({
      id: item.key,
      name: (counts.get(item.name) ?? 0) > 1 && item.contextNote ? `${item.name} · ${item.contextNote}` : item.name,
      active: item.active, practice: item.accessMode === "practice", managed: false,
    }))
  }
  return { capture, directory, select, restore, accounts, recovery: () => fence }
}

export const sessionResult = ({ confirmed }: { confirmed: boolean }) => ({ confirmed })

const positive = (v: unknown): v is number => typeof v === "number" && Number.isSafeInteger(v) && v > 0
function guestScope(v: unknown, environmentId: string) {
  if (!record(v)) return
  if (v.kind === "proposal" && environmentId === "staging" && valid(v.artifactId) && valid(v.viewId) && positive(v.version))
    return { kind: v.kind, artifactId: v.artifactId, viewId: v.viewId, version: v.version } as const
  if (v.kind === "evidence" && valid(v.objectType) && valid(v.objectId) && positive(v.version) &&
      Array.isArray(v.fields) && v.fields.length && v.fields.every(valid))
    return { kind: v.kind, objectType: v.objectType, objectId: v.objectId, version: v.version, fields: v.fields } as const
}

export async function probeGuestAccess(send: Send, orgId: string, environmentId: string) {
  const unavailable = { available: false, reason: "unavailable" } as const
  if (!valid(orgId) || !valid(environmentId)) return unavailable
  try {
    const query = "orgId=" + encodeURIComponent(orgId) + "&environmentId=" + encodeURIComponent(environmentId)
    const response = await send("/v1/guest/access?" + query, { ...read, method: "GET", headers: { "Cache-Control": "no-store" } })
    if (response.status !== 200 || response.redirected) return unavailable
    const body: unknown = await response.json()
    if (!record(body) || body.orgId !== orgId || body.environmentId !== environmentId || !valid(body.grantId) ||
        !positive(body.generation) || !positive(body.revision) || !positive(body.expiresAt) ||
        body.expiresAt <= Math.floor(Date.now() / 1000)) return unavailable
    const scope = guestScope(body.scope, environmentId)
    if (!scope) return unavailable
    return { available: true, orgId, environmentId, grantId: body.grantId, generation: body.generation,
      revision: body.revision, expiresAt: body.expiresAt, scope } as const
  } catch { return unavailable }
}
