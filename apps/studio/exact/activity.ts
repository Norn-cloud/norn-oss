import { readDocument, member } from "../src/lib/exact.ts"
import type { CoreType, GeneratedAction, NamedAction, GeneratedField, GeneratedObject } from "./generated-model.ts"
import { fixedOptions, uiLimits } from "./cardinality.ts"
import { behaviorText } from "./behavior-locale.ts"
import { humanize, localDate } from "./record-model.ts"
import { activityLanes, stagesOf, type ActivityAbout, type ActivityStage, type StepLine } from "./activity-lanes.ts"
import type { LanesData } from "./lanes.ts"
import { stripData, timelineData, type StripData, type TimelineData, type TimelineInput } from "./timeline.ts"
import { currentWork, dutyKey, hostRequest, labelledModel, missingDuties, nameBook, record, type Active, type Send } from "./work-session.ts"
import { cellText } from "./work-generated.ts"
import { isCurrency, recordInitials, type WorkAdapter } from "./work-items.ts"

export type ActivityQuery = { type: string; id: string; person: string; action: string; result: string; period: string; pages: number; locale: string }
export type FieldChange = { property: string; masked: boolean; before: unknown; after: unknown }
export type Call = { action: string; actor: string }
export type RecordChange = {
  commit: number; at: number; kind: "created" | "changed"; attribution: "recorded" | "none" | "unclear"
  calls: Call[]; fields: FieldChange[]
}
export type ActivityEntry = { type: string; id: string; day: string; partial: boolean; changed: string[]; change: RecordChange | null }
export type RefusedAttempt = { type: string; id: string; action: string; actor: string; reason: string; first: number; last: number; count: number }
export type ActivityLine = { id: string; label: string; before: string; after: string; state: "set" | "changed" | "opaque" | "protected" }
export type ActivityRow = {
  id: string; kind: string; title: string; note: string; at: number; date: string; step: string; group: string; icon: string; tone: string
  by: string; action: string; initials: string; doubt: string; time: string
  partial: boolean; reason: string; needs: string; count: number
}
export type ActivityDay = { id: string; near: string; label: string; rows: ActivityRow[] }
export type ActivityChoice = { id: string; label: string; note: string }
export type ActivityFeed = {
  state: string; days: ActivityDay[]; about: ReadonlyMap<string, ActivityAbout>; stages: readonly ActivityStage[]; more: boolean; stopped: string; type: string; whole: boolean; refusals: boolean; from: number; to: number
  objects: ActivityChoice[]; actions: ActivityChoice[]; people: ActivityChoice[]
}
export type ActivityRecord = { id: string; object: string; record: string; page: string; kind: string; partial: boolean; names: string; lines: ActivityLine[] }
export type ActivityDetail = {
  state: string; row: ActivityRow; near: string; day: string; exact: string; until: string; receipt: string; commit: number
  calls: { id: string; by: string; action: string; initials: string }[]; records: ActivityRecord[]
}

const pageLimit = 100
const pageMaximum = 100
const listedRows = 500
const drawnRows = 1000
const currencyReads = 40
const dayMs = 86400000
const refusedPages = 5
const periods: Readonly<Record<string, number>> = { today: 0, week: 6, month: 29 }
const typeName = /^[a-z][a-z0-9_]*\.[A-Z][A-Za-z0-9_]*$/
const names = (value: unknown): value is string[] => Array.isArray(value) && value.every(item => typeof item === "string" && !!item)
const count = (value: unknown): value is number => typeof value === "number" && Number.isSafeInteger(value) && value >= 0
const words = (value: unknown): value is string => typeof value === "string" && !!value && value.length <= 512
const utcDay = (at: number) => new Date(at).toISOString().slice(0, 10)
const localDay = (at: number) => {
  const day = new Date(at)
  return [String(day.getFullYear()).padStart(4, "0"), String(day.getMonth() + 1).padStart(2, "0"), String(day.getDate()).padStart(2, "0")].join("-")
}
const clock = (at: number) => { const day = new Date(at); return [day.getHours(), day.getMinutes()].map(part => String(part).padStart(2, "0")).join(":") }
const exactTime = (at: number) => new Date(at).toISOString().slice(0, 19).replace("T", " ") + " UTC"
const daysBefore = (at: number, days: number) => { const day = new Date(at); return new Date(day.getFullYear(), day.getMonth(), day.getDate() - days).getTime() }
const nearDay = (day: string, now: number) => day === localDay(now) ? "today" : day === localDay(daysBefore(now, 1)) ? "yesterday" : ""
const inner = (type: CoreType): CoreType => type.kind === "option" ? type.inner : type

function readChange(value: unknown, exact: (path: string, value: unknown) => unknown): RecordChange {
  if (!record(value) || !count(value.commit) || !count(value.at) || value.at > 8640000000000000 ||
      (value.kind !== "created" && value.kind !== "changed") || !Array.isArray(value.fields) ||
      (value.attribution !== "recorded" && value.attribution !== "none" && value.attribution !== "unclear") ||
      !Array.isArray(value.actions) || (value.attribution === "recorded") !== value.actions.length > 0)
    throw Error("Invalid change")
  const fields = value.fields.map((field: unknown, index): FieldChange => {
    if (!record(field) || !words(field.property) || typeof field.masked !== "boolean" ||
        (field.masked && (field.before !== undefined || field.after !== undefined))) throw Error("Invalid change")
    return { property: field.property, masked: field.masked, before: exact("/fields/" + index + "/before", field.before), after: exact("/fields/" + index + "/after", field.after) }
  })
  const calls = value.actions.map((call: unknown): Call => {
    if (!record(call) || !words(call.actionId) || !words(call.actor)) throw Error("Invalid change")
    return { action: call.actionId, actor: call.actor }
  })
  return { commit: value.commit, at: value.at, kind: value.kind, attribution: value.attribution, calls, fields }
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
        (query.person && !change?.calls.some(call => call.actor === query.person)) || (query.action && !change?.calls.some(call => call.action === query.action))) throw Error("Invalid activity")
    return { type: entry.objectType, id: entry.id, day: entry.day, partial: entry.partial, changed: entry.changedProperties, change }
  })
  if (entries.some((entry, index) => index > 0 && entry.day > entries[index - 1]!.day)) throw Error("Invalid activity")
  return { entries, next: document.nextCursor ?? "" }
}

const reasons = new Set<unknown>(["not_allowed", "rule_not_met", "limit_exceeded", "invalid_request"])

export function readRefused(source: string, person = "") {
  const { document } = readDocument<unknown>(source, "live")
  if (!record(document) || !Array.isArray(document.entries) || document.entries.length > pageLimit || (document.current !== undefined && !Array.isArray(document.current)) ||
      (document.nextCursor !== undefined && !words(document.nextCursor))) throw Error("Invalid attempts")
  const entries = [...document.current ?? [], ...document.entries].flatMap((entry: unknown): RefusedAttempt[] => {
    if (!record(entry)) throw Error("Invalid attempts")
    if (entry.kind !== "refused") return []
    if (!words(entry.actor) || (person && entry.actor !== person) || !count(entry.first) || !count(entry.last) || entry.last < entry.first || entry.last > 8640000000000000 ||
        !count(entry.count) || entry.count < 1 || !(reasons.has(entry.reason) || entry.reason === undefined) || entry.partial !== (entry.reason === undefined)) throw Error("Invalid attempts")
    return words(entry.actionId) && words(entry.objectType) && words(entry.id)
      ? [{ type: entry.objectType, id: entry.id, action: entry.actionId, actor: entry.actor, reason: (entry.reason ?? "") as string, first: entry.first, last: entry.last, count: entry.count }] : []
  })
  return { entries, next: document.nextCursor ?? "" }
}

const moneyField = (field: GeneratedField | undefined) => {
  const kind = field?.money ? inner(field.type).kind : ""
  return kind === "int" || kind === "decimal" ? field!.money : null
}

export function currencyAt(entries: readonly ActivityEntry[], entry: ActivityEntry, property: string, held: unknown): string {
  const own = entry.change?.fields.find(field => field.property === property)
  if (own) return isCurrency(own.before) && own.before !== own.after ? "" : isCurrency(own.after) ? own.after : ""
  const chain = entries.filter(other => other.type === entry.type && other.id === entry.id && other.change)
  const place = chain.includes(entry) ? chain.indexOf(entry) : chain.findIndex(other => JSON.stringify(other.change) === JSON.stringify(entry.change))
  if (place < 0) return ""
  const later = chain.slice(0, place).reverse().flatMap(other => other.change!.fields.filter(field => field.property === property))[0]
  const code = later ? later.before : held
  return isCurrency(code) ? code : ""
}

const unset = (value: unknown) => value === undefined || value === null || value === ""

export function changeLines(entry: ActivityEntry, object: GeneratedObject | undefined, currency: (property: string) => string,
  people: ReadonlyMap<string, string>, locale: string): ActivityLine[] {
  const change = entry.change
  if (!change) return []
  const opens = (name: string) => object?.fields.find(field => field.key === name)?.revealable === true
  return change.fields.filter(field => field.masked ? opens(field.property) : !unset(field.before) || !unset(field.after)).map(({ property, masked, before, after }): ActivityLine => {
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

type Held = Map<string, Record<string, unknown> | null>
type Walk = { entries: ActivityEntry[]; cursors: Set<string>; cursor: string; pages: number; held: Held }
const walks = new Map<string, Walk>()

async function collect(request: Send, query: Pick<ActivityQuery, "type" | "id" | "person" | "action" | "pages">, from?: number, to?: number, size = pageLimit, walk?: Walk) {
  const entries = [...walk?.entries ?? []], cursors = new Set(walk?.cursors)
  const wanted = Math.min(pageMaximum, Math.max(1, Math.trunc(query.pages)))
  let cursor = walk?.cursor ?? ""
  for (let page = walk?.pages ?? 0; page < wanted; page++) {
    const params = new URLSearchParams({ limit: String(size) })
    for (const [key, value] of [["objectType", query.type], ["id", query.id], ["actor", query.person], ["actionId", query.action], ["cursor", cursor]] as const)
      if (value) params.set(key, value)
    if (from !== undefined) params.set("from", String(from))
    if (to !== undefined) params.set("to", String(to))
    const path = "/v1/activity?" + params
    let response = await request(path, {})
    if (response.status === 409) response = await request(path, {})
    if (!response.ok) return { entries, cursors, cursor: "", more: false, stopped: failures[response.status] ?? "unavailable" }
    const read = readActivity(await response.text(), query)
    entries.push(...read.entries)
    if (!read.next) return { entries, cursors, cursor: "", more: false, stopped: "" }
    if (cursors.has(read.next)) throw Error("Repeated activity page")
    cursors.add(read.next)
    cursor = read.next
  }
  return { entries, cursors, cursor, more: wanted < pageMaximum, stopped: wanted < pageMaximum ? "" : "pages" }
}

async function heldValues(request: Send, entries: readonly ActivityEntry[], objects: ReadonlyMap<string, GeneratedObject>, held: Held = new Map()) {
  const wanted = new Map<string, ActivityEntry>()
  for (const entry of entries) for (const changed of entry.change?.fields ?? []) {
    const cost = moneyField(objects.get(entry.type)?.fields.find(field => field.key === changed.property))
    const key = entry.type + "/" + entry.id
    if (cost && !changed.masked && !cost.via && !wanted.has(key) && !held.has(key) && !entry.change!.fields.some(field => field.property === cost.currency))
      wanted.set(key, entries.find(other => other.type === entry.type && other.id === entry.id && !!other.change)!)
  }
  await Promise.all([...wanted].slice(0, currencyReads).map(async ([key, entry]) => {
    held.set(key, null)
    const response = await request("/v1/objects/" + encodeURIComponent(entry.type) + "/" + encodeURIComponent(entry.id), {}).catch(() => null)
    if (!response?.ok) return
    const row: unknown = await response.json().catch(() => null)
    const latest = await collect(request, { type: entry.type, id: entry.id, person: "", action: "", pages: 1 }, undefined, undefined, 1).catch(() => none)
    if (record(row) && row.objectType === entry.type && row.id === entry.id && latest.entries[0]?.change?.commit === entry.change!.commit && record(row.values)) held.set(key, row.values)
  }))
  return held
}

async function attempts(send: Send, active: Active, person: string, from: number | undefined, to: number | undefined, pages: number) {
  const entries: RefusedAttempt[] = [], cursors = new Set<string>(), duties: [string, string[]][] = [], request = hostRequest(send, active)
  let cursor = ""
  for (let page = 0; page < pages; page++) {
    const params = new URLSearchParams({ limit: String(pageLimit) })
    for (const [key, value] of [["actor", person], ["from", from], ["to", to], ["cursor", cursor]] as const) if (value !== undefined && value !== "") params.set(key, String(value))
    const response = await request("/v1/activity/refused?" + params, {})
    if (!response.ok) return { entries, duties, more: false, stopped: failures[response.status] ?? "unavailable" }
    const read = readRefused(await response.text(), person)
    entries.push(...read.entries)
    if (read.entries.some(item => item.reason === "not_allowed")) duties.push(...await missingDuties(send, active, params))
    if (!read.next) return { entries, duties, more: false, stopped: "" }
    if (cursors.has(read.next)) throw Error("Repeated attempts page")
    cursors.add(read.next)
    cursor = read.next
  }
  return { entries, duties, more: true, stopped: "" }
}

const base64 = (parts: readonly string[]) => btoa(String.fromCharCode(...new TextEncoder().encode(JSON.stringify(parts)))).replaceAll("+", "-").replaceAll("/", "_").replace(/=+$/, "")
const changeKey = (change: RecordChange) => "c" + change.at + "-" + change.commit
const hiddenKey = (entry: ActivityEntry) => "h" + base64([entry.type, entry.id, entry.day])
const refusedKey = (item: RefusedAttempt) => "r" + base64([item.actor, item.action, item.type, item.id, item.reason, String(item.first)])

export function readKey(key: string): { kind: "change"; at: number; commit: number } | { kind: "hidden" | "refused"; parts: string[] } | null {
  const change = /^c(\d{1,16})-(\d{1,16})$/.exec(key)
  if (change) return count(+change[1]!) && +change[1]! <= 8640000000000000 && count(+change[2]!) ? { kind: "change", at: +change[1]!, commit: +change[2]! } : null
  const packed = /^([hr])([A-Za-z0-9_-]{1,4096})$/.exec(key)
  if (!packed) return null
  try {
    const bytes = Uint8Array.from(atob(packed[2]!.replaceAll("-", "+").replaceAll("_", "/")), letter => letter.charCodeAt(0))
    const parts: unknown = JSON.parse(new TextDecoder("utf-8", { fatal: true }).decode(bytes))
    const size = packed[1] === "h" ? 3 : 6
    if (!Array.isArray(parts) || parts.length !== size || !parts.every(words)) return null
    const last: string = parts[size - 1]!
    if (size === 3 ? !/^\d{4}-\d\d-\d\d$/.test(last) || !Number.isFinite(Date.parse(last)) : !/^\d{1,16}$/.test(last)) return null
    return { kind: size === 3 ? "hidden" : "refused", parts }
  } catch { return null }
}

const pastWords: Readonly<Record<string, string>> = { apply: "applied", choose: "chose", submit: "submitted", put: "put", set: "set", send: "sent", pay: "paid",
  hold: "held", make: "made", take: "took", give: "gave", write: "wrote", withdraw: "withdrew", begin: "began", stop: "stopped", ship: "shipped", plan: "planned", split: "split" }
const plainVerbs = new Set(["accept", "activate", "add", "adjust", "allocate", "approve", "archive", "assign", "book", "cancel", "change", "check", "claim", "close", "complete", "confirm",
  "correct", "count", "create", "decide", "decline", "deliver", "dismiss", "escalate", "expire", "import", "invoice", "issue", "match", "open", "order", "pause", "post", "process",
  "propose", "publish", "receive", "reconcile", "record", "register", "reject", "release", "remove", "renew", "reopen", "replace", "report", "request", "resolve", "restore", "resume",
  "retire", "return", "review", "revoke", "schedule", "settle", "sign", "start", "suspend", "transfer", "update", "verify", "void"])

export function pastAction(label: string): string {
  const [verb = "", ...rest] = label.trim().split(/\s+/), word = verb.toLowerCase()
  const past = pastWords[word] ?? (!plainVerbs.has(word) ? "" : word.endsWith("e") ? word + "d" : /[^aeiou]y$/.test(word) ? word.slice(0, -1) + "ied" : word + "ed")
  return past ? [past, ...rest].join(" ") : ""
}

const say = (locale: string, text: string, parts: Readonly<Record<string, string>> = {}) =>
  Object.entries(parts).reduce((line, [name, part]) => line.replace("{" + name + "}", () => part), behaviorText(text, locale))

function reasonWords(locale: string, reason: string, needs: string) {
  if (needs) return say(locale, "This action needs the {name} role", { name: needs })
  return say(locale, reason === "not_allowed" ? "This person is not allowed to do this" : reason === "rule_not_met" ? "A rule was not met" : reason === "limit_exceeded" ? "A limit was exceeded"
    : reason === "invalid_request" ? "The request was not valid" : "The reason is not shown")
}

const timerActor = "service:norn.timer"
const granted = new Set(["approve", "accept"])
const decided = new Set(["reject", "decline", "decide"])
const verbOf = (id: string) => id.slice(id.lastIndexOf(".") + 1).split("_")[0]!

type Known = { objects: ReadonlyMap<string, GeneratedObject>; actions: ReadonlyMap<string, GeneratedAction>; named: ReadonlyMap<string, NamedAction>; duties: ReadonlyMap<string, string>; names: ReadonlyMap<string, string>
  pages: ReadonlyMap<string, string>; kept: readonly ActivityChoice[]; locale: string; now: number }

const plainName = (id: string) => id.replace(/^user:/, "")
const personName = (known: Known, id: string) => id === timerActor ? say(known.locale, "Timer") : known.names.get(id) ?? plainName(id)
const actionName = (known: Known, id: string) => known.named.get(id)?.label ?? known.actions.get(id)?.label ?? humanize(id.slice(id.indexOf(".") + 1))
const objectName = (known: Known, type: string) => known.objects.get(type)?.label ?? known.kept.find(item => item.id === type)?.label ?? humanize(type.slice(type.indexOf(".") + 1).replace(/([a-z0-9])(?=[A-Z])/g, "$1_").toLowerCase())
const joined = (names: readonly string[]) => names.length < 3 ? names.join(" and ") : names.slice(0, -1).join(", ") + " and " + names.at(-1)
const english = (known: Known) => /^en(-|$)/i.test(known.locale)
const statusOf = (object: GeneratedObject | undefined) => object?.lifecycle?.property ?? object?.fields.find(field => field.key === "status" && field.type.kind === "enum")?.key ?? ""

const finalState = (object: GeneratedObject | undefined, state: unknown) => {
  const life = object?.lifecycle
  return typeof state !== "string" || !!life && (life.terminal.includes(state) || !life.transitions.some(step => step.from.includes(state)))
}

export function leadingLine(lines: readonly ActivityLine[], object: GeneratedObject | undefined, by = ""): ActivityLine | undefined {
  const shown = lines.filter(line => line.state === "changed"), status = statusOf(object)
  const field = (line: ActivityLine) => object?.fields.find(item => item.key === line.id)
  const kind = (line: ActivityLine) => { const type = field(line)?.type; return type ? inner(type).kind : "" }
  return shown.find(line => line.id === status) ?? shown.find(line => !!moneyField(field(line))) ?? shown.find(line => kind(line) === "enum") ??
    shown.find(line => kind(line) !== "date" && kind(line) !== "instant" && line.after !== by) ?? shown[0]
}

const outcomes = /(?:^|_)(?:outcome|result|verdict|decision)$/

export function outcomeLine(lines: readonly ActivityLine[], object: GeneratedObject | undefined): ActivityLine | undefined {
  return lines.find(line => (line.state === "set" || line.state === "changed") && !!line.after && outcomes.test(line.id) &&
    object?.fields.some(field => field.key === line.id && inner(field.type).kind === "enum"))
}

const changedNames = (known: Known, entry: ActivityEntry) => entry.changed.map(name => known.objects.get(entry.type)?.fields.find(field => field.key === name)?.label ?? humanize(name)).join(", ")

type Written = { entry: ActivityEntry; lines: ActivityLine[] }

function leading(known: Known, written: readonly Written[]): Written {
  const rank = ({ entry, lines }: Written) => {
    const bindings = entry.change?.calls.flatMap(call => known.named.get(call.action)?.objects ?? []) ?? []
    const place = bindings.indexOf(entry.type), status = statusOf(known.objects.get(entry.type))
    return [entry.change?.kind === "changed" && lines.some(line => line.id === status) ? 0 : 1, place < 0 ? bindings.length : place, entry.change?.kind === "changed" ? 0 : 1]
  }
  return written.map(item => ({ item, rank: rank(item) })).sort((a, b) => a.rank[0]! - b.rank[0]! || a.rank[1]! - b.rank[1]! || a.rank[2]! - b.rank[2]!)[0]!.item
}

const blank: ActivityRow = { id: "", kind: "", title: "", note: "", at: -1, date: "", step: "", group: "", icon: "", tone: "neutral", by: "", action: "", initials: "", doubt: "", time: "",
  partial: false, reason: "", needs: "", count: 0 }
const doubts: Readonly<Record<string, string>> = { none: "No action or person was recorded for this change.", unclear: "More than one action wrote this change, so no person is shown." }

function changeRow(known: Known, written: readonly Written[]): ActivityRow {
  const { entry, lines } = leading(known, written), change = entry.change, words = (text: string) => say(known.locale, text)
  const subject = change?.calls.length ? entry.id : objectName(known, entry.type) + " " + entry.id, group = entry.type + "/" + entry.id
  if (!change) return { ...blank, id: hiddenKey(entry), kind: "changed", title: words("Changed") + " · " + subject, note: changedNames(known, entry), date: entry.day, step: words("Changed"), group, icon: "lock", partial: true }
  const actors = [...new Set(change.calls.map(call => call.actor))], people = [...new Set(actors.map(id => personName(known, id)))], calls = change.calls.length
  const by = english(known) ? joined(people) : people.join(" · "), only = calls === 1 ? change.calls[0]!.action : "", action = only ? actionName(known, only) : ""
  const past = only && english(known) ? pastAction(action) : "", line = change.kind === "changed" ? leadingLine(lines, known.objects.get(entry.type), by) : undefined
  const ended = [{ entry, lines }, ...written].flatMap(item => { const found = outcomeLine(item.lines, known.objects.get(item.entry.type)); return found ? [{ type: item.entry.type, found }] : [] })[0]
  const kind = words(change.kind === "created" ? "Created" : "Changed"), step = calls > 1 ? calls + " " + words("actions") : action || kind
  const value = (text: string) => !text ? words("Not set") : text === "Yes" || text === "No" ? words(text) : text
  const moved = line && line !== ended?.found ? line.label + ": " + value(line.before) + (/^ar(-|$)/i.test(known.locale) ? " ← " : " → ") + value(line.after) : ""
  const note = [ended ? objectName(known, ended.type) + ": " + ended.found.after : "", moved].filter(Boolean).join(" · ")
  const timer = actors.length === 1 && actors[0] === timerActor, verb = only && verbOf(only), stands = granted.has(verb) || decided.has(verb) || !!ended
  return { ...blank, id: changeKey(change), kind: change.kind, title: past ? by + " " + past + " " + subject : [by, step, subject].filter(Boolean).join(" · "),
    note: note || (change.attribution !== "recorded" ? words(doubts[change.attribution]!) : change.kind === "created" && lines.length ? kind + " · " + (lines.length === 1 ? words("1 field") : lines.length + " " + words("fields")) : ""),
    at: change.at, step: past || step, group: stands ? "" : group, by, action, count: calls, doubt: change.attribution === "recorded" ? "" : change.attribution, time: clock(change.at),
    icon: timer ? "timer" : verb === "import" ? "down" : calls > 1 ? "people" : stands ? "checkmark" : change.kind === "created" ? "plus" : "document",
    initials: people.length === 1 && !timer && verb !== "import" ? recordInitials(people[0]!) : "", tone: granted.has(verb) ? "emerald" : stands ? "indigo" : "neutral" }
}

function refusedRow(known: Known, item: RefusedAttempt): ActivityRow {
  const by = personName(known, item.actor), action = actionName(known, item.action), needs = known.duties.get(dutyKey(item.action, item.actor)) ?? ""
  const tried = (english(known) ? action[0]!.toLowerCase() + action.slice(1) : action) + " " + item.id
  return { ...blank, id: refusedKey(item), kind: "refused", title: say(known.locale, "{name} tried to {action}", { name: by, action: tried }),
    note: reasonWords(known.locale, item.reason, needs) + (item.count > 1 ? " · " + say(known.locale, "Attempts") + ": " + item.count : ""), at: item.last, step: action, icon: "close", tone: "rose",
    by, action, initials: item.actor === timerActor ? "" : recordInitials(by), time: clock(item.last), reason: item.reason, needs, count: item.count }
}

async function context(send: Send, active: Active, entries: readonly ActivityEntry[], refused: readonly RefusedAttempt[], more: { type: string; action: string; people: readonly string[]; duties?: readonly [string, string[]][] }, locale: string) {
  const { pages, kept } = targets(active), book = nameBook(send, active)
  const types = [more.type, more.action, ...entries.map(entry => entry.type), ...refused.map(item => item.type)].filter(Boolean)
  const model = await labelledModel(send, active, [...new Set(types.map(name => name.split(".")[0]!))], locale).catch(() => null)
  await book.resolve([...more.people, ...refused.map(item => item.actor), ...entries.flatMap(entry => entry.change?.calls.map(call => call.actor) ?? []),
    ...entries.flatMap(entry => entry.change?.fields.flatMap(field => [field.before, field.after]) ?? [])])
  const shared = new Set([...book.names.values()].filter((name, at, all) => all.indexOf(name) !== at))
  const known: Known = { objects: new Map((model?.objects ?? []).map(object => [object.type, object])), actions: new Map((model?.actions ?? []).map(action => [action.id, action])), named: new Map((model?.named ?? []).map(action => [action.id, action])),
    duties: new Map((more.duties ?? []).map(([key, roles]) => [key, roles.map(role => active.say(humanize(role))).join(" / ")])),
    names: new Map([...book.names].map(([id, name]) => [id, shared.has(name) ? name + " · " + plainName(id) : name])), pages, kept, locale,
    now: active.clock ? Date.parse(active.clock.asOf) : Date.now() }
  return { model, known }
}

const empty = { days: [], about: new Map<string, ActivityAbout>(), stages: [], more: false, stopped: "", refusals: false, from: 0, to: 0, objects: [], actions: [], people: [] }
const none = { entries: [], cursors: new Set<string>(), cursor: "", duties: [], more: false, stopped: "" }

export async function loadActivity(send: Send, adapters: readonly WorkAdapter[], pin: string, query: ActivityQuery): Promise<ActivityFeed> {
  const active = await currentWork(send, adapters, pin, { locale: query.locale })
  const { kept } = targets(active), whole = active.activity === "all"
  if (!active.activity || (query.type && !typeName.test(query.type)) || (query.id && !query.type) || !Object.hasOwn({ ...periods, "": 0 }, query.period) ||
      !["", "done", "refused"].includes(query.result)) return { ...empty, state: "unavailable", type: query.type, whole }
  const type = query.type || (whole ? "" : kept[0]?.id ?? "")
  if (!whole && !type) return { ...empty, state: "ready", type, whole }
  const request = hostRequest(send, active), asked = active.refusals && whole && query.result !== "done"
  const opened = query.period ? daysBefore(active.clock ? Date.parse(active.clock.asOf) : Date.now(), periods[query.period]!) : undefined
  const start = opened === undefined ? undefined : Math.floor(opened / dayMs) * dayMs
  const place = JSON.stringify([pin, type, query.id, query.person, query.action, start]), before = walks.get(place), walk = before && before.pages < query.pages ? before : undefined
  const read = query.result === "refused" ? none : await collect(request, { ...query, type }, start, undefined, pageLimit, walk), values: Held = new Map(walk?.held)
  const entries = read.entries.filter(entry => opened === undefined || (entry.change ? entry.change.at >= opened : entry.day >= localDay(opened)))
  const oldest = read.more || read.stopped ? entries.at(-1) : undefined
  const reach = oldest ? oldest.change?.at ?? Date.parse(oldest.day) : opened
  const tried = asked ? await attempts(send, active, query.person, reach, undefined, query.result === "refused" ? Math.min(refusedPages, query.pages) : refusedPages) : none
  const refused = tried.entries.filter(item => (!type || item.type === type) && (!query.id || item.id === query.id) && (!query.action || item.action === query.action))
  const more = query.result === "refused" ? tried.more && query.pages < refusedPages : read.more
  const stopped = query.result === "refused" ? tried.stopped || (tried.more && !more ? "pages" : "") : read.stopped || (tried.more ? "pages" : "")
  const people = remembered(pin, [...entries.flatMap(entry => entry.change?.calls.map(call => call.actor) ?? []), ...refused.map(item => item.actor), ...query.person ? [query.person] : []])
  const { model, known } = await context(send, active, entries, refused, { type, action: query.action, people, duties: tried.duties }, query.locale)
  const complete = !query.person && !query.action
  if (complete) await heldValues(request, entries, known.objects, values)
  await currentWork(send, adapters, pin)
  walks.clear()
  if (read.cursor) walks.set(place, { entries: read.entries, cursors: read.cursors, cursor: read.cursor, pages: query.pages, held: values })
  const chains = Map.groupBy(entries, entry => entry.type + "/" + entry.id)
  const groups = new Map<string, { day: string; at: number; written: Written[] }>(), about = new Map<string, ActivityAbout>(), steps: StepLine[] = []
  const subject = (type: string, id: string): ActivityAbout => ({ key: type + "/" + id, label: objectName(known, type) + " " + id, icon: "document" })
  for (const entry of entries) {
    const id = entry.change ? changeKey(entry.change) : hiddenKey(entry), own = entry.type + "/" + entry.id
    const lines = changeLines(entry, known.objects.get(entry.type), property => complete ? currencyAt(chains.get(own)!, entry, property, values.get(own)?.[property])
      : currencyAt([], entry, property, undefined), known.names, query.locale)
    const group = groups.get(id) ?? { day: entry.change ? localDay(entry.change.at) : entry.day, at: entry.change?.at ?? -1, written: [] }
    group.written.push({ entry, lines })
    const status = statusOf(known.objects.get(entry.type)), line = lines.find(item => item.id === status && (item.state === "set" || item.state === "changed"))
    if (line && entry.change) steps.push({ entry, line, id, final: finalState(known.objects.get(entry.type), entry.change.fields.find(field => field.property === status)?.after) })
    groups.set(id, group)
  }
  const rows = [...[...groups.values()].map(({ day, at, written }) => {
    const row = changeRow(known, written), lead = leading(known, written).entry
    about.set(row.id, subject(lead.type, lead.id))
    return { day, at, row }
  }), ...refused.map(item => {
    const row = refusedRow(known, item)
    about.set(row.id, subject(item.type, item.id))
    return { day: localDay(item.last), at: item.last, row }
  })]
    .sort((a, b) => b.day.localeCompare(a.day) || b.at - a.at)
  const days: ActivityDay[] = []
  for (const { day, row } of rows) {
    if (days.at(-1)?.id !== day) days.push({ id: day, near: nearDay(day, known.now), label: localDate(day, query.locale), rows: [] })
    days.at(-1)!.rows.push(row)
  }
  const byLabel = (a: ActivityChoice, b: ActivityChoice) => a.label.localeCompare(b.label, query.locale)
  const offered = model && whole ? model.objects.map(object => ({ id: object.type, label: object.label, note: "" })) : kept
  const scoped = (model?.named ?? []).filter(action => type ? action.objects.includes(type) : action.objects.length > 0)
  return { state: rows.length || !stopped ? "ready" : stopped, days, about, stages: complete ? stagesOf(steps) : [], more, stopped: rows.length ? stopped : "", type, whole, refusals: asked ? !tried.stopped : active.refusals && whole,
    from: (more || stopped ? reach : opened) ?? rows.findLast(({ at }) => at >= 0)?.at ?? 0, to: known.now + 1,
    objects: [...offered].sort(byLabel), actions: scoped.map(action => ({ id: action.id, label: action.label, note: "" })).sort(byLabel),
    people: people.map(id => ({ id, label: personName(known, id), note: "" })).sort(byLabel) }
}

const noDetail = (state: string): ActivityDetail => ({ state, row: blank, near: "", day: "", exact: "", until: "", receipt: "", commit: 0, calls: [], records: [] })

export async function loadActivityChange(send: Send, adapters: readonly WorkAdapter[], pin: string, key: string, locale: string): Promise<ActivityDetail> {
  const active = await currentWork(send, adapters, pin, { locale }), wanted = readKey(key), whole = active.activity === "all"
  if (!active.activity || !wanted) return noDetail("gone")
  const request = hostRequest(send, active), { kept } = targets(active)
  const all = { person: "", action: "", pages: pageMaximum }
  const person = (known: Known, call: Call, at: number) => ({ id: String(at), by: personName(known, call.actor), action: actionName(known, call.action), initials: recordInitials(personName(known, call.actor)) })
  const dated = (known: Known, at: number) => ({ near: nearDay(localDay(at), known.now), day: localDate(localDay(at), locale), exact: exactTime(at) })
  if (wanted.kind === "refused") {
    if (!active.refusals || !whole) return noDetail("gone")
    const [actor, , type, , , first] = wanted.parts, start = Number(first)
    const tried = await attempts(send, active, actor!, start, (Math.floor(start / 3600000) + 1) * 3600000, refusedPages)
    const item = tried.entries.find(entry => refusedKey(entry) === key)
    if (!item) return noDetail(tried.stopped || "gone")
    const { known } = await context(send, active, [], [item], { type: type!, action: item.action, people: [item.actor], duties: tried.duties }, locale)
    await currentWork(send, adapters, pin)
    return { ...noDetail("ready"), row: refusedRow(known, item), ...dated(known, item.last), until: item.count > 1 ? exactTime(item.first) : "", calls: [person(known, item, 0)],
      records: [{ id: item.type + "/" + item.id, object: objectName(known, item.type), record: item.id, page: known.pages.get(item.type) ?? "", kind: "refused", partial: false, names: "", lines: [] }] }
  }
  const [start, end] = wanted.kind === "change" ? [wanted.at, wanted.at + 1] : [Date.parse(wanted.parts[2]!), Date.parse(wanted.parts[2]!) + dayMs]
  const scopes = wanted.kind === "hidden" ? [{ type: wanted.parts[0]!, id: wanted.parts[1]! }] : whole ? [{ type: "", id: "" }] : kept.map(item => ({ type: item.id, id: "" }))
  const reads = await Promise.all(scopes.map(scope => collect(request, { ...all, ...scope }, start, end)))
  const entries = reads.flatMap(read => read.entries).filter(entry => wanted.kind === "change" ? entry.change?.commit === wanted.commit : !entry.change)
  if (!entries.length) return noDetail(reads.find(read => read.stopped)?.stopped || "gone")
  const { known } = await context(send, active, entries, [], { type: "", action: entries[0]!.change?.calls[0]?.action ?? "", people: [] }, locale)
  const priced = (entry: ActivityEntry) => !!entry.change?.fields.some(field => !field.masked && moneyField(known.objects.get(entry.type)?.fields.find(item => item.key === field.property)))
  const later = await Promise.all(entries.map(entry => priced(entry) ? collect(request, { ...all, type: entry.type, id: entry.id }, start) : none))
  const chains = later.map((read, at) => read.more || read.stopped ? [entries[at]!] : read.entries)
  const held = await heldValues(request, chains.filter((_, at) => !later[at]!.more && !later[at]!.stopped).flat(), known.objects)
  await currentWork(send, adapters, pin)
  const written = entries.map((entry, at) => ({ entry, lines: changeLines(entry, known.objects.get(entry.type), property =>
    currencyAt(chains[at]!, entry, property, held.get(entry.type + "/" + entry.id)?.[property]), known.names, locale) }))
  const lead = leading(known, written), change = lead.entry.change, row = changeRow(known, written)
  const records = [lead, ...written.filter(item => item !== lead)].map(({ entry, lines }): ActivityRecord => { const first = leadingLine(lines, known.objects.get(entry.type), row.by); return { id: entry.type + "/" + entry.id, object: objectName(known, entry.type),
    record: entry.id, page: known.pages.get(entry.type) ?? "", kind: entry.change?.kind ?? "changed", partial: entry.partial, lines: first ? [first, ...lines.filter(line => line !== first)] : lines,
    names: entry.change ? "" : changedNames(known, entry) } })
  return { ...noDetail("ready"), row, ...change ? { ...dated(known, change.at), receipt: String(change.commit), commit: change.commit } : { near: "", day: localDate(lead.entry.day, locale) },
    calls: change?.calls.map((call, at) => person(known, call, at)) ?? [], records }
}

export type ActivityLook = { open: string[]; top: number; from: number; to: number; sure: boolean; grouped: boolean; view: string; by: string; find: string; locale: string }
export type ActivityPage = Omit<ActivityFeed, "days" | "about" | "stages"> & { key: string; count: number }
export type ActivityShown = { line: TimelineData; strip: StripData; days: ActivityDay[]; first: string; cut: boolean; count: number; views: ReturnType<typeof choices>; view: string; ways: ReturnType<typeof choices>; by: string; lanes: LanesData; undated: boolean }

const viewChoice = (id: string, label: string) => ({ id, label, icon: "", owner: "", short: "", tone: "" })
const choices = (locale: string) => fixedOptions(uiLimits(), viewChoice("timeline", say(locale, "Timeline")), viewChoice("lanes", say(locale, "Lanes")), viewChoice("list", say(locale, "List")))
const ways = (locale: string) => fixedOptions(uiLimits(), viewChoice("record", say(locale, "By record")), viewChoice("person", say(locale, "By person")))
const noLanes = { lanes: { ready: false, more: 0, now: -1, first: "", last: "", lanes: [] }, undated: false }
const span = (row: ActivityRow): [number, number] => row.date ? [Date.parse(row.date), Date.parse(row.date) + dayMs] : [row.at, row.at + 1]

export function foldTitle(rows: readonly ActivityRow[], locale: string): string {
  const comma = /^ar(-|$)/i.test(locale) ? "، " : ", ", id = rows[0]!.group.slice(rows[0]!.group.indexOf("/") + 1)
  const steps = [...new Map(rows.toReversed().map(row => [JSON.stringify([row.by, row.step]), row])).values()], shown = steps.slice(0, 4), more = steps.length > 4 ? comma + "…" : ""
  const listed = (by: string) => shown.filter(row => row.by === by).map(row => row.step).join(comma), people = [...new Set(shown.map(row => row.by))], by = people[0]!
  if (by && steps.every(row => row.by === by && row.step[0] !== row.step[0]!.toUpperCase())) return by + " " + listed(by) + more + " " + id
  return [id, ...people.map(name => (name ? name + ": " : "") + listed(name))].join(" · ") + more
}

const strips = new WeakMap<readonly ActivityDay[], { locale: string; strip: StripData }>()

function overTime(feed: ActivityFeed, locale: string): StripData {
  const held = strips.get(feed.days)
  if (held?.locale === locale) return held.strip
  const wide = feed.to - feed.from > 2 * dayMs
  const counted = feed.days.flatMap(day => day.rows).flatMap(row => row.date && !wide ? [] : [{ at: row.date ? Date.parse(row.date) + dayMs / 2 : row.at, refused: row.kind === "refused" }])
  const strip = feed.from > 0 && feed.from < feed.to ? stripData({ events: counted, from: feed.from, to: feed.to, locale }) : { ready: false, from: 0, to: 0, first: "", last: "", bars: [] }
  strips.set(feed.days, { locale, strip })
  return strip
}

const laid = new WeakMap<readonly ActivityDay[], { key: string; rows: ReadonlyMap<string, ActivityRow>; events: TimelineInput[]; days: ActivityDay[]; cut: boolean }>()

function lay(feed: ActivityFeed, look: ActivityLook) {
  const key = look.from + "-" + look.to, held = laid.get(feed.days)
  if (held?.key === key) return held
  const within = (row: ActivityRow) => { const [start, end] = span(row); return look.to <= look.from || (start >= look.from && end <= look.to) }
  const kept = feed.days.map(day => ({ ...day, rows: day.rows.filter(within) })).filter(day => day.rows.length), days: ActivityDay[] = []
  let left = listedRows
  for (const day of kept) if (left > 0) { days.push({ ...day, rows: day.rows.slice(0, left) }); left -= day.rows.length }
  const rows = kept.flatMap(day => day.rows)
  const known = new Map(rows.map(row => [row.id, row]))
  const made = { key, days, cut: left < 0, rows: known, events: [...known.values()].map((row): TimelineInput => ({ id: row.id, at: row.date || row.at, title: row.title, detail: row.note, initials: row.initials,
    icon: row.icon, tone: row.tone, refused: row.kind === "refused", fold: row.group })) }
  laid.set(feed.days, made)
  return made
}

export function activityView(feed: ActivityFeed, look: ActivityLook): ActivityShown {
  const { rows, events, days, cut } = lay(feed, look)
  const line = timelineData(events, { now: feed.to - 1, open: look.open, locale: look.locale, grouped: look.grouped, foldTitle: list => foldTitle(list.map(item => rows.get(item.id)!), look.locale),
    quiet: look.sure && !feed.stopped && !events.some(event => typeof event.at === "string"), ...events.length > drawnRows ? { top: look.top } : {} })
  return { line, strip: overTime(feed, look.locale), days: look.view === "list" ? days : [], first: days[0]?.rows[0]?.id ?? "", cut, count: events.length, views: choices(look.locale), view: look.view || "timeline",
    ways: ways(look.locale), by: look.by || "record", ...look.view === "lanes" ? activityLanes(feed, look, say(look.locale, "No person recorded")) : noLanes }
}

const feeds = new Map<string, ActivityFeed>(), keptFeeds = 8
let feedCount = 0

export function keepFeed(feed: ActivityFeed): ActivityPage {
  const { days, about: _about, stages: _stages, ...page } = feed, key = "feed-" + ++feedCount
  feeds.set(key, feed)
  for (const old of feeds.keys()) if (feeds.size > keptFeeds) feeds.delete(old)
  return { ...page, key, count: days.reduce((sum, day) => sum + day.rows.length, 0) }
}

function keptView(key: string, look: ActivityLook): ActivityShown {
  const feed = feeds.get(key)
  if (!feed) throw Error("Activity is no longer loaded")
  feeds.delete(key)
  feeds.set(key, feed)
  return activityView(feed, look)
}

export type ActivityAsk = { ask: "feed" | "view" | "change"; key: string; query: ActivityQuery; look: ActivityLook; locale: string }

export type ActivityAnswer = { feed: ActivityPage; shown: ActivityShown; detail: ActivityDetail }

const emptyFeed: ActivityFeed = { state: "", days: [], about: new Map(), stages: [], more: false, stopped: "", type: "", whole: false, refusals: false, from: 0, to: 0, objects: [], actions: [], people: [] }
const emptyPage: ActivityPage = { state: "", more: false, stopped: "", type: "", whole: false, refusals: false, from: 0, to: 0, objects: [], actions: [], people: [], key: "", count: 0 }

export async function workActivity(send: Send, adapters: readonly WorkAdapter[], pin: string, { ask, key, query, look, locale }: ActivityAsk): Promise<ActivityAnswer> {
  const none = { feed: emptyPage, shown: activityView(emptyFeed, { ...look, view: "" }), detail: noDetail("") }
  if (ask === "view") return { ...none, shown: keptView(key, look) }
  return ask === "change" ? { ...none, detail: await loadActivityChange(send, adapters, pin, key, locale) } : { ...none, feed: keepFeed(await loadActivity(send, adapters, pin, query)) }
}
