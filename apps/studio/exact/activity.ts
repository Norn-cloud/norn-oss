import { readDocument, member } from "../src/lib/exact.ts"
import type { CoreType, GeneratedField, GeneratedObject } from "./generated-model.ts"
import { humanize, localDate } from "./record-model.ts"
import { currentWork, hostRequest, labelledModel, nameBook, record, type Active, type Send } from "./work-session.ts"
import { cellText } from "./work-generated.ts"
import { isCurrency, type WorkAdapter } from "./work-items.ts"

export type ActivityQuery = { type: string; id: string; person: string; action: string; period: string; pages: number; locale: string }
export type FieldChange = { property: string; masked: boolean; before: unknown; after: unknown }
export type RecordChange = {
  version: number; commit: number; at: number; kind: "created" | "changed"; attribution: "recorded" | "none" | "unclear"
  action: string; actor: string; fields: FieldChange[]
}
export type ActivityEntry = { type: string; id: string; day: string; partial: boolean; changed: string[]; change: RecordChange | null }
export type ActivityLine = { id: string; label: string; before: string; after: string; state: "set" | "changed" | "opaque" | "protected" }
export type ActivityRow = {
  id: string; kind: string; title: string; object: string; type: string; record: string; page: string
  by: string; person: string; doubt: string; time: string; partial: boolean; names: string; lines: ActivityLine[]
}
export type ActivityDay = { id: string; label: string; rows: ActivityRow[] }
export type ActivityChoice = { id: string; label: string; note: string }
export type ActivityFeed = {
  state: string; days: ActivityDay[]; more: boolean; stopped: string; type: string; whole: boolean
  objects: ActivityChoice[]; actions: ActivityChoice[]; people: ActivityChoice[]
}

const pageLimit = 50
const pageMaximum = 10
const currencyReads = 40
const dayMs = 86400000
const periods: Readonly<Record<string, number>> = { today: 0, week: 6, month: 29 }
const typeName = /^[a-z][a-z0-9_]*\.[A-Z][A-Za-z0-9_]*$/
const names = (value: unknown): value is string[] => Array.isArray(value) && value.every(item => typeof item === "string" && !!item)
const count = (value: unknown): value is number => typeof value === "number" && Number.isSafeInteger(value) && value >= 0
const words = (value: unknown): value is string => typeof value === "string" && !!value && value.length <= 512
const utcDay = (at: number) => new Date(at).toISOString().slice(0, 10)
const inner = (type: CoreType): CoreType => type.kind === "option" ? type.inner : type

function readChange(value: unknown, exact: (path: string, value: unknown) => unknown): RecordChange {
  if (!record(value) || !count(value.version) || value.version < 1 || !count(value.commit) || !count(value.at) || value.at > 8640000000000000 ||
      (value.kind !== "created" && value.kind !== "changed") || !Array.isArray(value.fields) ||
      (value.attribution !== "recorded" && value.attribution !== "none" && value.attribution !== "unclear") ||
      (value.attribution === "recorded" ? !words(value.actor) || !words(value.actionId) : value.actor !== undefined || value.actionId !== undefined))
    throw Error("Invalid change")
  const fields = value.fields.map((field: unknown, index): FieldChange => {
    if (!record(field) || !words(field.property) || typeof field.masked !== "boolean" ||
        (field.masked && (field.before !== undefined || field.after !== undefined))) throw Error("Invalid change")
    return { property: field.property, masked: field.masked, before: exact("/fields/" + index + "/before", field.before), after: exact("/fields/" + index + "/after", field.after) }
  })
  return { version: value.version, commit: value.commit, at: value.at, kind: value.kind, attribution: value.attribution,
    action: words(value.actionId) ? value.actionId : "", actor: words(value.actor) ? value.actor : "", fields }
}

export function readActivity(source: string, query: Pick<ActivityQuery, "type" | "id" | "person" | "action">) {
  const { document, numbers } = readDocument<unknown>(source, "live")
  if (!record(document) || !Array.isArray(document.entries) || document.entries.length > pageLimit ||
      (document.nextCursor !== undefined && !words(document.nextCursor))) throw Error("Invalid activity")
  const entries = document.entries.map((entry: unknown, index): ActivityEntry => {
    if (!record(entry) || typeof entry.objectType !== "string" || !typeName.test(entry.objectType) || !words(entry.id) ||
        typeof entry.day !== "string" || !/^\d{4}-\d\d-\d\d$/.test(entry.day) || typeof entry.partial !== "boolean" || !names(entry.changedProperties) ||
        (query.type && entry.objectType !== query.type) || (query.id && entry.id !== query.id)) throw Error("Invalid activity")
    const exact = (path: string, value: unknown): unknown => {
      if (Array.isArray(value)) return value.map((item, at) => exact(path + "/" + at, item))
      if (record(value)) return Object.fromEntries(Object.entries(value).map(([key, item]) => [key, exact(path + "/" + member(key), item)]))
      return numbers.get("/entries/" + index + "/change" + path) ?? value
    }
    const change = entry.change === undefined ? null : readChange(entry.change, exact)
    if ((change && utcDay(change.at) !== entry.day) || (!change && !entry.partial) ||
        (query.person && change?.actor !== query.person) || (query.action && change?.action !== query.action)) throw Error("Invalid activity")
    return { type: entry.objectType, id: entry.id, day: entry.day, partial: entry.partial, changed: entry.changedProperties, change }
  })
  if (entries.some((entry, index) => index > 0 && entry.day > entries[index - 1]!.day)) throw Error("Invalid activity")
  return { entries, next: document.nextCursor ?? "" }
}

const moneyField = (field: GeneratedField | undefined) => {
  const kind = field?.money ? inner(field.type).kind : ""
  return kind === "int" || kind === "decimal" ? field!.money : null
}

export function currencyAt(entries: readonly ActivityEntry[], entry: ActivityEntry, property: string, held: unknown): string {
  const own = entry.change?.fields.find(field => field.property === property)
  if (own) return isCurrency(own.before) && own.before !== own.after ? "" : isCurrency(own.after) ? own.after : ""
  const later = entries.filter(other => other.type === entry.type && other.id === entry.id && other.change && other.change.version > entry.change!.version)
    .sort((a, b) => a.change!.version - b.change!.version)
    .flatMap(other => other.change!.fields.filter(field => field.property === property))[0]
  const code = later ? later.before : held
  return isCurrency(code) ? code : ""
}

const unset = (value: unknown) => value === undefined || value === null || value === ""

export function changeLines(entry: ActivityEntry, object: GeneratedObject | undefined, currency: (property: string) => string,
  people: ReadonlyMap<string, string>, locale: string): ActivityLine[] {
  const change = entry.change
  if (!change) return []
  return change.fields.filter(field => field.masked || !unset(field.before) || !unset(field.after)).map(({ property, masked, before, after }): ActivityLine => {
    const field = object?.fields.find(item => item.key === property)
    const base = { id: property, label: field?.label ?? humanize(property) }
    if (masked) return { ...base, before: "", after: "", state: "protected" }
    const cost = moneyField(field), code = cost && !cost.via ? currency(cost.currency) : ""
    const opaque = { ...base, before: "", after: "", state: "opaque" as const }
    if (cost && !code) return opaque
    const text = (value: unknown) => {
      if (typeof value === "string" && people.has(value)) return people.get(value)!
      if (typeof value === "boolean") return value ? "Yes" : "No"
      return cellText(field, value, cost ? { [cost.currency]: code } : {}, locale)
    }
    const shown = { ...base, before: text(before), after: text(after) }
    if (shown.before === shown.after && JSON.stringify(before) !== JSON.stringify(after)) return opaque
    return { ...shown, state: before === undefined ? "set" : "changed" }
  })
}

function targets(active: Active) {
  const pages = new Map<string, string>()
  for (const page of active.pages) if (!pages.has(page.source)) pages.set(page.source, page.id)
  const kept = active.designs.filter(design => design.kind === "records" && design.id === design.sourceId)
  for (const design of kept) pages.set(design.source + ".Record", design.id)
  return { pages, kept: kept.map(design => ({ id: design.source + ".Record", label: design.title, note: "" })) }
}

export function recordedType(active: Active, page: string): string {
  return active.activity === "" ? "" : [...targets(active).pages].find(([, id]) => id === page)?.[0] ?? ""
}

const seenPeople = new Map<string, Set<string>>()

function remembered(pin: string, found: readonly string[]) {
  if (!seenPeople.has(pin) && seenPeople.size > 7) seenPeople.clear()
  const people = seenPeople.get(pin) ?? new Set<string>()
  for (const person of found) if (people.size < 500) people.add(person)
  seenPeople.set(pin, people)
  return [...people]
}

const failures: Readonly<Record<number, string>> = { 403: "denied", 409: "moved", 413: "wide" }

async function collect(request: Send, query: ActivityQuery, from: number | undefined) {
  const entries: ActivityEntry[] = [], cursors = new Set<string>()
  const wanted = Math.min(pageMaximum, Math.max(1, Math.trunc(query.pages)))
  let cursor = ""
  for (let page = 0; page < wanted; page++) {
    const params = new URLSearchParams({ limit: String(pageLimit) })
    for (const [key, value] of [["objectType", query.type], ["id", query.id], ["actor", query.person], ["actionId", query.action], ["cursor", cursor]] as const)
      if (value) params.set(key, value)
    if (from !== undefined) params.set("from", String(from))
    const path = "/v1/activity?" + params
    let response = await request(path, {})
    if (response.status === 409) response = await request(path, {})
    if (!response.ok) return { entries, more: false, stopped: failures[response.status] ?? "unavailable" }
    const read = readActivity(await response.text(), query)
    entries.push(...read.entries)
    if (!read.next) return { entries, more: false, stopped: "" }
    if (cursors.has(read.next)) throw Error("Repeated activity page")
    cursors.add(read.next)
    cursor = read.next
  }
  return { entries, more: wanted < pageMaximum, stopped: wanted < pageMaximum ? "" : "pages" }
}

async function heldValues(request: Send, entries: readonly ActivityEntry[], objects: ReadonlyMap<string, GeneratedObject>) {
  const wanted = new Map<string, ActivityEntry>()
  for (const entry of entries) for (const changed of entry.change?.fields ?? []) {
    const cost = moneyField(objects.get(entry.type)?.fields.find(field => field.key === changed.property))
    const key = entry.type + "/" + entry.id
    if (cost && !changed.masked && !cost.via && !wanted.has(key) && !entry.change!.fields.some(field => field.property === cost.currency))
      wanted.set(key, entries.find(other => other.type === entry.type && other.id === entry.id && !!other.change)!)
  }
  const held = new Map<string, Record<string, unknown>>()
  await Promise.all([...wanted].slice(0, currencyReads).map(async ([key, entry]) => {
    const response = await request("/v1/objects/" + encodeURIComponent(entry.type) + "/" + encodeURIComponent(entry.id), {}).catch(() => null)
    if (!response?.ok) return
    const row: unknown = await response.json().catch(() => null)
    if (record(row) && row.objectType === entry.type && row.id === entry.id && row.version === entry.change!.version && record(row.values)) held.set(key, row.values)
  }))
  return held
}

const empty = { days: [], more: false, stopped: "", objects: [], actions: [], people: [] }

export async function loadActivity(send: Send, adapters: readonly WorkAdapter[], pin: string, query: ActivityQuery): Promise<ActivityFeed> {
  const active = await currentWork(send, adapters, pin, { locale: query.locale })
  const { pages, kept } = targets(active), whole = active.activity === "all"
  if (!active.activity || (query.type && !typeName.test(query.type)) || (query.id && !query.type) || !Object.hasOwn({ ...periods, "": 0 }, query.period))
    return { ...empty, state: "unavailable", type: query.type, whole }
  const type = query.type || (whole ? "" : kept[0]?.id ?? "")
  if (!whole && !type) return { ...empty, state: "ready", type, whole }
  const request = hostRequest(send, active), book = nameBook(send, active)
  const now = active.clock ? Date.parse(active.clock.asOf) : Date.now()
  const from = query.period ? (Math.floor(now / dayMs) - periods[query.period]!) * dayMs : undefined
  const { entries, more, stopped } = await collect(request, { ...query, type }, from)
  const areas = [...new Set([type, ...entries.map(entry => entry.type), query.action].filter(Boolean).map(name => name.split(".")[0]!))]
  const model = await labelledModel(send, active, areas, query.locale).catch(() => null)
  const objects = new Map((model?.objects ?? []).map(object => [object.type, object]))
  const actions = new Map((model?.actions ?? []).map(action => [action.id, action.label]))
  const complete = !query.person && !query.action
  const held = complete ? await heldValues(request, entries, objects) : new Map<string, Record<string, unknown>>()
  const people = remembered(pin, [...entries.flatMap(entry => entry.change?.actor || []), ...query.person ? [query.person] : []])
  await book.resolve([...people, ...entries.flatMap(entry => entry.change?.fields.flatMap(field => [field.before, field.after]) ?? [])])
  await currentWork(send, adapters, pin)
  const shared = new Set([...book.names.values()].filter((name, at, all) => all.indexOf(name) !== at))
  const plain = (id: string) => id.replace(/^user:/, "")
  const shownNames = new Map([...book.names].map(([id, name]) => [id, shared.has(name) ? name + " · " + plain(id) : name]))
  const nameOf = (id: string) => shownNames.get(id) ?? plain(id)
  const actionLabel = (id: string) => actions.get(id) ?? humanize(id.slice(id.indexOf(".") + 1))
  const days: ActivityDay[] = []
  for (const entry of entries) {
    const { change } = entry, object = objects.get(entry.type)
    if (days.at(-1)?.id !== entry.day) days.push({ id: entry.day, label: localDate(entry.day, query.locale), rows: [] })
    const values = held.get(entry.type + "/" + entry.id)
    days.at(-1)!.rows.push({
      id: [entry.type, entry.id, change ? change.version : entry.day].join("/"), kind: change?.kind ?? "changed",
      title: change?.action ? actionLabel(change.action) : "", type: entry.type, record: entry.id, page: pages.get(entry.type) ?? "",
      object: object?.label ?? kept.find(item => item.id === entry.type)?.label ?? humanize(entry.type.slice(entry.type.indexOf(".") + 1)),
      by: change?.actor ? nameOf(change.actor) : "", person: change?.actor ?? "", doubt: change && change.attribution !== "recorded" ? change.attribution : "",
      time: change ? new Date(change.at).toISOString().slice(11, 16) + " UTC" : "", partial: entry.partial,
      names: change ? "" : entry.changed.map(key => object?.fields.find(field => field.key === key)?.label ?? humanize(key)).join(", "),
      lines: changeLines(entry, object, property => complete ? currencyAt(entries, entry, property, values?.[property])
        : currencyAt([], entry, property, undefined), shownNames, query.locale),
    })
  }
  const byLabel = (a: ActivityChoice, b: ActivityChoice) => a.label.localeCompare(b.label, query.locale)
  const offered = model && whole ? model.objects.map(object => ({ id: object.type, label: object.label, note: "" })) : kept
  const scoped = (model?.actions ?? []).filter(action => !type || action.bindings.some(binding => binding.objectType === type))
  return { state: entries.length || !stopped ? "ready" : stopped, days, more, stopped: entries.length ? stopped : "", type, whole,
    objects: [...offered].sort(byLabel), actions: scoped.map(action => ({ id: action.id, label: action.label, note: "" })).sort(byLabel),
    people: people.map(id => ({ id, label: nameOf(id), note: "" })).sort(byLabel) }
}
