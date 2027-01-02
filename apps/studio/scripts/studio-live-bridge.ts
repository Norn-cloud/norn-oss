import { LIVE_CHANGES_PROTOCOL } from "@norn/sdk/live"
import { followStudio, type LiveScope, type VisibleRead } from "../exact/studio-live-stream.ts"
import { embeddingPin } from "../exact/lookup.ts"
import type { LiveGrant } from "./live-gateway.ts"

export function studioEvents(grant: LiveGrant, scope: LiveScope, reads: VisibleRead[], signal: AbortSignal) {
  if (!grant.current() || signal.aborted) return new Response(null,{status:403})
  let cancelled = false
  let stop = () => {}
  const body = new ReadableStream<Uint8Array>({
    start(controller) {
      let active = true
      let renewAt = 0
      let checking = false
      let sequence = 0
      const encoder = new TextEncoder()
      const notify = (state: string) => {
        if (!active) return
        controller.enqueue(encoder.encode("data: " + JSON.stringify({state, sequence:++sequence}) + "\n\n"))
      }
      const token = () => {
        renewAt = Date.now() + grant.tokenSeconds * 600
        return grant.token()
      }
      let lastCheck = Date.now()
      let pending:Promise<boolean> | undefined
      let latest = 0
      const stream = followStudio(scope, reads, async update => {
        if (!active || update.state === "closed") return
        const order = ++latest
        if (!grant.current() || update.state === "revoked") return revoke()
        if (Date.now() - lastCheck >= 1000) {
          pending ??= grant.confirmed().catch(() => false)
          const allowed = await pending
          if (!active || order !== latest) return
          pending = undefined
          if (!allowed || !grant.current()) return revoke()
          lastCheck = Date.now()
        }
        notify(update.state)
      }, {
        origin:grant.origin, mounted:false,
        connect: () => new WebSocket(grant.origin.replace(/^http/, "ws") + "/v1/subscribe" + grant.search, {
          protocols:[LIVE_CHANGES_PROTOCOL], headers:{authorization:"Bearer " + token()},
        } as unknown as string[]),
      })
      function revoke() {
        notify("revoked")
        stop()
      }
      const timer = setInterval(async () => {
        if (!active || checking) return
        checking = true
        const confirmed = await grant.confirmed().catch(() => false)
        checking = false
        if (!active) return
        if (!confirmed || !grant.current()) return revoke()
        lastCheck = Date.now()
        if (Date.now() >= renewAt) stream.renew(token())
        stream.refresh()
        controller.enqueue(encoder.encode(": live\n\n"))
      }, Math.min(10_000, grant.tokenSeconds * 200))
      stop = () => {
        if (!active) return
        active = false
        clearInterval(timer)
        signal.removeEventListener("abort", stop)
        stream.close()
        if (!cancelled) controller.close()
      }
      signal.addEventListener("abort", stop, {once:true})
      if (signal.aborted) stop()
    },
    cancel() { cancelled = true; stop() },
  })
  return new Response(body, {headers:{"content-type":"text/event-stream","cache-control":"no-store","x-accel-buffering":"no"}})
}

export type EmbedQuery = (text:string, pin:typeof embeddingPin) => Promise<readonly number[]>

export async function searchDirectory(bytes: Uint8Array, send: (body: string) => Promise<Response>,
  allowed: (path: string) => boolean, current: () => Promise<boolean>, embed?:EmbedQuery) {
  const request = await new Response(new TextDecoder().decode(bytes)).json().catch(() => null)
  const text = request?.text
  if (typeof text !== "string" || !text.trim() || text.length > 200) return new Response(null, {status:400})
  const pin = request.embedding
  if (pin?.model_id !== embeddingPin.model_id || pin.dims !== embeddingPin.dims || pin.metric !== embeddingPin.metric)
    return new Response(null,{status:400})
  if (embed && !await current()) return new Response(null,{status:409})
  const vector = await embed?.(text,embeddingPin).catch(() => undefined)
  if (vector && (!Array.isArray(vector) || vector.length !== embeddingPin.dims ||
      !Array.from(vector).every(n => typeof n === "number" && Number.isFinite(Math.fround(n))) ||
      !vector.some(n => Math.fround(n) !== 0))) return new Response(null,{status:503})
  if (embed && !await current()) return new Response(null,{status:409})
  const response = await send(JSON.stringify({embedding:embeddingPin,query:{
    mode:"hybrid_rrf", text, vector, substring:text.length >= 3 ? text : null, filters:[], top_k:24, include_snippets:false, fix_typos:true,
  }})).catch(() => null)
  if (!response?.ok) return new Response(null, {status:response?.status ?? 503})
  const result = await response.json().catch(() => null)
  if (!Array.isArray(result?.hits) || result.hits.length > 24 ||
      Object.keys(result).some(key => !["hits","total_hits","corrections"].includes(key))) return new Response(null, {status:503})
  const fixes = result.corrections ?? []
  if (!Array.isArray(fixes) || fixes.length > 32 || fixes.some(fix => !record(fix) || Object.keys(fix).length !== 2 ||
      typeof fix.word !== "string" || typeof fix.read_as !== "string" || !fix.read_as)) return new Response(null, {status:503})
  const hits = result.hits.flatMap((hit: Record<string,unknown>) => {
    const {object_type:type, object_id:id, version} = hit ?? {}
    if (Object.keys(hit ?? {}).some(key => !["object_type","object_id","version","score","snippet"].includes(key)) ||
      typeof type !== "string" || !/^[a-z][a-z0-9_]*\.[A-Z][A-Za-z0-9_]*$/.test(type) ||
      typeof id !== "string" || !id || !Number.isSafeInteger(version) || Number(version) < 1 ||
      !allowed("/v1/objects/" + type)) return []
    return [{type, id, version}]
  })
  const inScope = await Promise.all(fixes.map(async fix => {
    if (fix.read_as.startsWith("ال")) return false
    const reply = await send(JSON.stringify({embedding:embeddingPin,query:{
      mode:"bm25_wand", text:fix.read_as, filters:[], top_k:24, include_snippets:false,
    }})).catch(() => null)
    const found = reply?.ok ? await reply.json().catch(() => null) : null
    return Array.isArray(found?.hits) && found.hits.some((hit:unknown) =>
      record(hit) && typeof hit.object_type === "string" && allowed("/v1/objects/" + hit.object_type))
  }))
  const admitted = fixes.length > 0 && inScope.every(Boolean)
  if (!await current()) return new Response(null, {status:409})
  return Response.json({hits, ...(admitted ? {corrections:fixes} : {})}, {headers:{"cache-control":"no-store"}})
}

function record(input:unknown): input is Record<string,unknown> {
  return typeof input === "object" && input !== null && !Array.isArray(input)
}

export function disclosedActivity(input:unknown, type:string, id:string) {
  if (!record(input) || !Array.isArray(input.entries) || input.entries.length > 40) throw Error("Invalid activity")
  const entries = input.entries.map((entry:unknown,index:number) => {
    if (!record(entry) || entry.objectType !== type || entry.id !== id || typeof entry.day !== "string" ||
      !/^\d{4}-\d{2}-\d{2}$/.test(entry.day) || typeof entry.partial !== "boolean" ||
      !Array.isArray(entry.changedProperties) || entry.changedProperties.some(name => typeof name !== "string"))
      throw Error("Activity outside selection")
    const row = {id:"activity-" + index, label:"Changes", value:entry.changedProperties.join(", "), amount:"", by:"", at:entry.day}
    const change = entry.change
    if (change == null && entry.partial) return row
    if (!record(change) || !Array.isArray(change.actions) || (change.kind !== "created" && change.kind !== "changed"))
      throw Error("Invalid change")
    row.label = change.kind === "created" ? "Created" : "Changed"
    switch (change.attribution) {
      case "recorded":
        row.by = [...new Set(change.actions.map(action => {
          if (!record(action) || typeof action.actor !== "string" || !action.actor.trim()) throw Error("Invalid attribution")
          return action.actor
        }))].join(", ")
        break
      case "none": break
      case "unclear": row.label += " · Attribution unclear"; break
      default: throw Error("Unknown attribution")
    }
    return row
  })
  return {entries, partial:!!input.nextCursor || input.truncated === true}
}

export function overdueActions(input:unknown, allowed:ReadonlySet<string>) {
  if (!record(input) || !Array.isArray(input.actions) || typeof input.partial !== "boolean") throw Error("Invalid timers")
  const timers = input.actions.flatMap((item:unknown) => {
    if (!record(item) || typeof item.action !== "string" || !allowed.has(item.action)) return []
    const {overdue,refused,oldest} = item
    if (typeof overdue !== "number" || typeof refused !== "number" || !Number.isSafeInteger(overdue) ||
      !Number.isSafeInteger(refused) || refused < 0 || overdue < 1 || refused > overdue ||
      (oldest !== "hours" && oldest !== "days" && oldest !== "weeks")) throw Error("Invalid overdue action")
    return [{id:item.action,label:item.action + " · " + overdue + " overdue · oldest waiting " + oldest,
      held:refused ? refused + " waiting for permission" : ""}]
  })
  return {timers, partial:input.partial}
}
