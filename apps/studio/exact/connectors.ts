import { workspace } from "./dashboard.ts"
import { recordInitials, timestamp } from "./work-items.ts"

type Send = (path: string, init: RequestInit) => Promise<Response>
const record = (v: unknown): v is Record<string, unknown> => !!v && typeof v === "object" && !Array.isArray(v)
function text(v: unknown) {
  if (typeof v !== "string" || !v.trim() || v.length > 180 || /[\x00-\x1f\u202a-\u202e]/.test(v)) throw Error("Invalid label")
  return v
}
function segment(v: unknown) {
  const part = text(v)
  if (part === "." || part === ".." || /[/\\]/.test(part)) throw Error("Invalid path")
  return encodeURIComponent(part)
}
function list(value: unknown) {
  if (!Array.isArray(value) || !value.every(record)) throw Error("Invalid inventory")
  return value as Record<string, unknown>[]
}

const scopeWords: Readonly<Record<string,string>> = {
  read:"Read", write:"Write", readonly:"Read only", "read-only":"Read only", read_only:"Read only", readwrite:"Read and write",
  offline_access:"Stay signed in", openid:"Sign-in identity", profile:"Basic profile", email:"Email address", admin:"Administration",
}

function scopeName(scope:string) {
  const known = scopeWords[scope.toLowerCase()]
  if (known) return known
  const parts = scope.split(/[:./\s]+/).filter(Boolean)
  const action = parts.length > 1 ? scopeWords[parts.at(-1)!.toLowerCase()] : undefined
  const subject = (action ? parts.slice(0,-1) : parts).join(" ").replace(/[_-]+/g," ").trim()
  if (!subject || !/^[\p{L}\p{N} ]+$/u.test(subject)) return scope
  const title = subject.charAt(0).toLocaleUpperCase() + subject.slice(1)
  return action ? title + " · " + action.toLowerCase() : title
}

function capped(items:readonly string[], limit:number) {
  const unique = [...new Set(items)]
  return unique.length > limit ? unique.slice(0,limit).join(", ") + " and " + (unique.length - limit) + " more" : unique.join(", ")
}
const scopeList = (scopes:readonly string[]) => capped(scopes.map(scopeName),6)
const accountList = (names:readonly string[]) => capped(names,3)

export function connectorGateway(status:unknown) {
  if (!record(status) || typeof status.gateway !== "string" ||
      !/^https:\/\/[^/?#\\]/.test(status.gateway) || /[\s\\?#]/.test(status.gateway)) return
  let url:URL
  try { url = new URL(status.gateway) } catch { return }
  if (url.protocol !== "https:" || !url.hostname || url.username || url.password) return
  return { origin:url.origin, linked:status.linked === true && (status.refreshRequired === false || status.refreshRequired === undefined) }
}

async function connection(send: Send, pin: string) {
  const state = await workspace(send,pin)
  const { org, env } = state.active
  async function call(path: string, method = "GET", data?: object) {
    const response = await send("/api/connectors" + path, { method, credentials:"same-origin", redirect:"error", cache:"no-store",
      headers:{ "x-norn-expected-org":org, "x-norn-expected-env":env, ...(data ? {"content-type":"application/json"} : {}) },
      ...(data ? {body:JSON.stringify(data)} : {}) })
    if (response.status === 401) throw Error("Connector sign-in required")
    if (response.status === 403) throw Error("Connector access denied")
    if (response.status >= 500 || response.status === 408 || response.status === 429) throw Error("Connector service unavailable")
    if (!response.ok) throw Error("Connector unavailable")
    const result:unknown = await response.json()
    if (!record(result)) throw Error("Invalid connector result")
    return result
  }
  const status = await call("/status")
  const gateway = connectorGateway(status)
  const expired = !!gateway && status.linked === true && status.refreshRequired === true
  return {...state,call,gateway,expired}
}

export async function connectors(send: Send, expected: string) {
  if (!expected) throw Error("Missing Studio scope")
  const {call,pin,confirm,gateway,expired} = await connection(send,expected)
  const enabled = !!gateway
  const linked = gateway?.linked === true
  const apps = []
  if (linked) {
    const inventory = await call("/inventory")
    const accounts = list(inventory.accounts)
    const links = list(inventory.links)
    const seen = new Set<string>()
    for (const app of list(inventory.apps)) {
      const id = text(app.id), title = text(app.name)
      if (seen.has(id)) throw Error("Duplicate app")
      seen.add(id)
      const names = accounts.filter(a=>links.some(l=>l.app === id && l.account === a.id)).map(a=>text(a.label || a.provider))
      apps.push({id,title,initial:recordInitials(title).slice(0,2) || "·", account:accountList(names),
        tone:names.length ? "emerald" : "neutral", linked:names.length>0})
    }
  }
  await confirm()
  const scope = expired ? "Your gateway sign-in expired. Sign in again to manage connected accounts."
    : enabled && !linked ? "This workspace isn’t linked to the gateway yet." : ""
  return {pin,scope, enabled, linked,apps}
}

export async function requirements(send: Send, pin:string, id:string) {
  if (!pin) throw Error("No workspace")
  const session = await connection(send,pin)
  const rows = await accountRows(session,id)
  await session.confirm()
  return rows
}

async function accountRows({call,gateway}: Awaited<ReturnType<typeof connection>>, id:string) {
  if (!gateway?.linked) throw Error("Connector unavailable")
  const result = await call("/apps/"+segment(id)+"/accounts")
  return list(result.requirements).map(row=>{
    const account = row.account === null ? "" : text(row.account)
    const ready = !!account && row.state === "connected"
    const name = text(row.requirement)
    return { name, account, key:JSON.stringify([name,account]), ready,
      status: !account ? "Not connected" : ready ? "Connected"
        : row.state === "expired" ? "Sign-in expired · Reconnect to resume syncing"
          : row.state === "reconnect_required" ? "Reconnect required" : "Needs review",
      sync: typeof row.lastSuccessfulSync === "string" && Number.isFinite(Date.parse(row.lastSuccessfulSync)) ?
        timestamp(new Date(row.lastSuccessfulSync).toISOString()) : "Not reported",
      permissions: Array.isArray(row.permissions) && row.permissions.length ? scopeList(row.permissions.map(text)) : "Review at sign-in" }
  })
}

export async function manage(send:Send, pin:string, operation:string, id:string, name:string, account:string) {
  if (!pin) throw Error("No workspace")
  const session = await connection(send,pin)
  const {call,confirm,gateway} = session
  if (!gateway) throw Error("No gateway")
  let url:unknown
  if (operation === "link") {
    if (gateway.linked || id || name || account) throw Error("Account changed")
    await confirm()
    url = (await call("/link","POST")).url
  } else {
    if (!["connect","disconnect"].includes(operation) || !(await accountRows(session,id)).some(r=>r.name===name && r.account===account))
      throw Error("Account changed")
    await confirm()
    const base = "/apps/"+segment(id)+"/accounts/"+segment(name)
    if (operation === "disconnect") {
      const removed = await call(base+"/"+segment(account),"DELETE")
      await confirm()
      if (removed.disconnected !== account || !removed.deleted) throw Error("Removal unconfirmed")
      return {url:"",removed:true}
    }
    url = (await call(base+"/connect","POST",account ? {account} : {})).url
  }
  await confirm()
  const target = new URL(textUrl(url))
  if (target.protocol !== "https:" || target.origin !== gateway.origin || target.username || target.password) throw Error("Invalid gateway")
  return {url:target.href,removed:false}
}

function textUrl(value:unknown) {
  if(typeof value !== "string" || value.length > 8192) throw Error("Invalid redirect")
  return value
}
