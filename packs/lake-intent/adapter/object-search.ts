import { readDocument } from "../../../apps/studio/src/lib/exact.ts"
import { sha } from "./resolve.ts"
import { indexCandidates, type Candidates, type IndexState } from "./search-index.ts"
import { concepts, dictionary, ranker, readable, words, type Concept } from "./search-language.ts"
import {
  describe,
  emptyPointer,
  project,
  projection,
  safeId,
  type Field,
  type Pointer,
  type RecordHit,
} from "./search-records.ts"

export type SearchAuthority = {
  org: string
  environment: string
  tenant: string
  actor: string
  session: string
  grants: string
  locale?: string
  send: (path: string, init: RequestInit) => Promise<Response>
}

type Work = { type: string; after: string }
type Page = { work: Work[]; offset: number; query: string; target: string; order: string; first: boolean }
type Selection = { pointer: Pointer; stamp: string }
type Ticket = { pin: string; select?: Selection; page?: Page }
type Suggestion = Selection & {
  title: string
  subtitle: string
  kind: "type" | "value" | "record"
  score: number
}
export type SearchPage = {
  kind: "matches" | "type" | "value" | "record"
  state: "ready" | "partial" | "denied"
  title: string
  subtitle: string
  insert: string
  next: string
  rows: { id: string; title: string; subtitle: string; kind: string; tone: string }[]
  fields: Field[]
  index: IndexState
}

const pageSize = 50
const typesPerPass = 8
const displaySize = 5
const ticketLifetime = 5 * 60_000
const tones = ["indigo", "violet", "emerald", "rose", "gold"] as const
const key = (ptr: Pointer) => JSON.stringify([ptr.type, ptr.id, ptr.property, ptr.value])
const part = (x: string) => encodeURIComponent(x)
const objectPath = (type: string) => "/v1/objects/" + part(type)

function stamp(authority: SearchAuthority) {
  const values = [
    authority.actor,
    authority.session,
    authority.tenant,
    authority.org,
    authority.environment,
    authority.grants,
    authority.locale ?? "en",
  ]
  if (!values.every(readable)) throw Error("Missing search authority")
  return sha(JSON.stringify(values))
}

function within(types: Map<string, Concept>, type: Concept, parent: string) {
  let current: Concept | undefined = type
  while (current) {
    if (current.name === parent) return true
    current = types.get(current.parent)
  }
  return false
}

function client(authority: SearchAuthority) {
  const params = new URLSearchParams({ orgId: authority.org, environmentId: authority.environment })
  return (path: string, init: RequestInit = {}) =>
    authority.send(path + (path.includes("?") ? "&" : "?") + params, {
      ...init,
      cache: "no-store",
      redirect: "error",
      signal: init.signal ?? AbortSignal.timeout(3500),
    })
}

async function catalog(send: ReturnType<typeof client>, auth: string) {
  const response = await send("/v1/definitions")
  if (!response.ok) throw Error("Definitions unavailable")
  const data: unknown = await response.json()
  if (
    !dictionary(data) ||
    data.admitted !== true ||
    !Array.isArray(data.artifacts) ||
    !readable(data.receiptSha256) ||
    !Number.isSafeInteger(data.version)
  )
    throw Error("Invalid definitions")
  return { pin: sha(JSON.stringify([auth, data.version, data.receiptSha256])), artifacts: data.artifacts }
}

async function load(send: ReturnType<typeof client>, job: Work, limit: number) {
  try {
    const resp = await send(objectPath(job.type) + "?limit=" + limit + (job.after ? "&after=" + part(job.after) : ""))
    if (resp.status === 401 || resp.status === 403) return { status: resp.status }
    if (!resp.ok) return { status: 503 }
    const { document, numbers } = readDocument<unknown>(await resp.text(), "live")
    if (
      !dictionary(document) ||
      document.objectType !== job.type ||
      !Array.isArray(document.records) ||
      document.records.length > limit ||
      !Object.hasOwn(document, "next")
    )
      return { status: 503 }
    return { status: 200, rows: document.records as unknown[], next: document.next, numbers }
  } catch {
    return { status: 503 }
  }
}

function vocabulary(type: Concept, rows: unknown[]) {
  const exposed = new Map(type.fields)
  for (const raw of rows) {
    const blocked = projection(raw)
    if (!blocked) return new Map<string, never>()
    for (const id of blocked) exposed.delete(id)
  }
  return exposed
}

function typeRank(type: Concept, fields: Concept["fields"], score: ReturnType<typeof ranker>) {
  const title = score(type.term.words)
  // Prefer user-facing names. Qualified names and field names remain searchable.
  let best = Math.max(title ? title + 4 : 0, score([type.name]) * 0.6)
  for (const field of fields.values()) best = Math.max(best, score(field.term.words) * 0.6)
  return best
}

// Catalog terms only schedule the bounded reads. A result always requires a
// successful scoped read and is scored again on the resulting projection.
function schedule(types: Map<string, Concept>, query: string) {
  const score = ranker(query)
  return Array.from(types.values())
    .filter((type) => !type.restricted)
    .map((type) => {
      let priority = query ? typeRank(type, type.fields, score) : 0
      if (query)
        for (const field of type.fields.values())
          for (const term of field.options.values()) priority = Math.max(priority, score(term.words))
      return { type: type.name, priority }
    })
    .sort((a, b) => b.priority - a.priority || a.type.localeCompare(b.type))
    .map(({ type }) => ({ type, after: "" }))
}

export function objectSearch(connect: () => Promise<SearchAuthority>) {
  const tickets = new Map<string, { ticket: Ticket; expires: number }>()
  const secret = crypto.randomUUID()
  let missingIndex: { pin: string; until: number } | undefined
  function issue(ticket: Ticket) {
    const id = sha(JSON.stringify([secret, ticket]))
    tickets.delete(id)
    tickets.set(id, { ticket, expires: Date.now() + ticketLifetime })
    if (tickets.size > 512) tickets.delete(tickets.keys().next().value!)
    return id
  }

  async function search(text: string, selected: string, after: string): Promise<SearchPage> {
    if (text.length > 256 || selected.length > 64 || after.length > 64) throw Error("Search input too long")
    const authority = await connect()
    const auth = stamp(authority)
    const send = client(authority)
    const scope = authority.org + "/" + authority.environment
    const { pin, artifacts } = await catalog(send, auth)
    const types = concepts(artifacts, authority.locale)
    const current = (id: string) => {
      const entry = tickets.get(id)
      if (!entry || entry.expires <= Date.now() || entry.ticket.pin !== pin) throw Error("Expired search selection")
      return entry.ticket
    }
    const selection = selected ? current(selected).select : undefined
    const target = selection?.pointer
    const page = after ? current(after).page : undefined
    const query = words(text)
    if ((selected && !target) || (after && (!page || page.query !== sha(query) || page.target !== selected)))
      throw Error("Search changed")
    const response: SearchPage = {
      kind: "matches",
      state: "ready",
      title: "",
      subtitle: "",
      insert: "",
      next: "",
      rows: [],
      fields: [],
      index: "unused",
    }
    async function finish() {
      const fresh = await connect()
      if (auth !== stamp(fresh) || (await catalog(client(fresh), auth)).pin !== pin) throw Error("Search scope changed")
      return response
    }
    async function read(pointer: Pointer) {
      const type = types.get(pointer.type)
      if (!type || type.restricted || !safeId(pointer.id)) return
      const result = await send(objectPath(type.name) + "/" + part(pointer.id))
      if (result.status === 401) throw Error("Session expired")
      if (!result.ok) return
      const { document, numbers } = readDocument<unknown>(await result.text(), "live")
      const row = project(document, type, scope, numbers)
      if (row?.pointer.id === pointer.id && row.pointer.version === pointer.version) return row
    }
    if (target?.id) {
      const record = await read(target)
      if (!record || record.stamp !== selection?.stamp) throw Error("Record changed or unavailable")
      response.title = record.title
      response.kind = "record"
      response.subtitle = types.get(target.type)!.term.title
      response.insert = record.title
      response.fields = record.values.map(({ id, label, value }) => ({ id, label, value }))
      return finish()
    }
    const focus = target ? types.get(target.type) : undefined
    if (target && (!focus || focus.restricted)) throw Error("Object unavailable")
    if (focus) {
      response.kind = "type"
      response.title = focus.term.title
    }

    const browse = !focus && !query
    const work = page?.work ?? (focus ? [{ type: focus.name, after: "" }] : schedule(types, query))
    const batch = work.slice(0, typesPerPass)
    const remaining = work.slice(typesPerPass)
    const first = page?.first ?? true
    async function index(): Promise<Candidates> {
      if (!query || !first || focus) return { state: "unused", hits: [] }
      if (missingIndex?.pin === pin && missingIndex.until > Date.now()) return { state: "missing", hits: [] }
      const result = await indexCandidates(query, send)
      if (result.state === "missing") missingIndex = { pin, until: Date.now() + 60_000 }
      return result
    }
    const [results, candidates] = await Promise.all([
      Promise.all(batch.map((job) => load(send, job, browse ? 1 : pageSize))),
      index(),
    ])
    const denied = new Set<string>()
    const records = new Map<string, RecordHit & { boost: number }>()
    const visible: { type: Concept; fields: Concept["fields"] }[] = []
    for (const [i, job] of batch.entries()) {
      const result = results[i]!
      if (result.status === 401) throw Error("Session expired")
      if (result.status === 403) {
        denied.add(job.type)
        continue
      }
      if (!result.rows) {
        response.state = "partial"
        continue
      }
      const type = types.get(job.type)!
      const fields = vocabulary(type, result.rows)
      if (target?.property) {
        const field = fields.get(target.property)
        const term = field?.options.get(target.value)
        if (!field || !term) throw Error("Object field unavailable")
        Object.assign(response, {
          kind: "value",
          title: term.title,
          subtitle: type.term.title + " · " + field.term.title,
          insert: term.title,
        })
        return finish()
      }
      if (!job.after && !focus) visible.push({ type, fields })
      if (browse) continue
      for (const [position, raw] of result.rows.entries()) {
        const actual = dictionary(raw) && readable(raw.objectType) ? types.get(raw.objectType) : undefined
        if (!actual || !within(types, actual, job.type)) continue
        const hit = project(raw, actual, scope, result.numbers, "/records/" + position)
        if (hit) records.set(key(hit.pointer), { ...hit, boost: 0 })
      }
      if (readable(result.next) && result.next !== job.after) remaining.push({ type: job.type, after: result.next })
      else if (result.next !== null) response.state = "partial"
    }
    if (focus && (denied.size || response.state === "partial")) throw Error("Object unavailable")

    response.index = candidates.state === "ranked" ? "empty" : candidates.state
    await Promise.all(
      candidates.hits.map(async ({ type, id, version, boost }) => {
        if (denied.has(type)) return
        const pointer = { ...emptyPointer(type), id, version }
        const hit = await read(pointer)
        if (!hit) return
        const k = key(pointer)
        if (boost > (records.get(k)?.boost ?? 0)) records.set(k, { ...hit, boost })
      }),
    )

    const examples = visible.flatMap(({ type, fields }) => [
      type.term.words,
      ...Array.from(fields.values()).flatMap((field) => [
        field.term.words,
        ...Array.from(field.options.values(), (t) => t.words),
      ]),
    ])
    const score = ranker(query, [...examples, ...Array.from(records.values(), (r) => r.words)])
    const sorted: Suggestion[] = []
    for (const { type, fields } of visible) {
      const pointer = emptyPointer(type.name)
      const rank = typeRank(type, fields, score)
      if (rank)
        sorted.push({ pointer, stamp: "", kind: "type", score: rank, title: type.term.title, subtitle: "Object type" })
      if (query)
        for (const [property, field] of fields) {
          for (const [value, term] of field.options) {
            const points = score(term.words)
            if (points)
              sorted.push({
                pointer: { ...pointer, property, value },
                stamp: "",
                kind: "value",
                score: points,
                title: term.title,
                subtitle: type.term.title + " · " + field.term.title,
              })
          }
        }
    }
    for (const hit of records.values()) {
      if (denied.has(hit.pointer.type)) continue
      const points = score(hit.words)
      if (!points) continue
      if (hit.boost) response.index = "ranked"
      sorted.push({
        pointer: hit.pointer,
        stamp: hit.stamp,
        title: hit.title,
        kind: "record",
        score: points + hit.boost,
        subtitle: describe(hit, types.get(hit.pointer.type)!, score),
      })
    }
    sorted.sort(
      (a, b) => b.score - a.score || a.title.localeCompare(b.title) || key(a.pointer).localeCompare(key(b.pointer)),
    )
    const order = sha(JSON.stringify(sorted.map(({ pointer, stamp }) => [pointer, stamp])))
    if (page?.order && page.order !== order) throw Error("Search results changed")
    const offset = page?.offset ?? 0
    response.rows = sorted.slice(offset, offset + displaySize).map((row) => ({
      id: issue({ pin, select: { pointer: row.pointer, stamp: row.stamp } }),
      title: row.title,
      subtitle: row.subtitle,
      kind: row.kind,
      tone: tones[parseInt(sha(row.pointer.type).slice(0, 4), 16) % tones.length]!,
    }))
    const more = offset + displaySize < sorted.length
    if (more || remaining.length)
      response.next = issue({
        pin,
        page: {
          work: more ? work : remaining,
          offset: more ? offset + displaySize : 0,
          query: sha(query),
          target: selected,
          order: more ? order : "",
          first: first && more,
        },
      })
    if (!sorted.length && batch.length && denied.size === batch.length && response.state === "ready")
      response.state = "denied"
    return finish()
  }

  return async (text: string, selected = "", after = "") => {
    let result = await search(text, selected, after)
    const source = result.index
    for (let extra = 0; extra < 2 && result.next && !result.rows.length && result.state === "ready"; extra++) {
      result = await search(text, selected, result.next)
    }
    return { ...result, index: source }
  }
}
