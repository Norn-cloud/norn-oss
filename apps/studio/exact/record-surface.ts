import { formatBoolean, formatMoney, formatNumber, humanize, localDate, localInstant, signedText } from "./record-model.ts"
import { isCurrency, money, timestamp } from "./work-items.ts"

export type RecordValueKind = "text" | "number" | "money" | "date" | "instant" | "bool" | "enum" | "reference" | "json"
export type RecordValueState = "value" | "empty" | "masked" | "withheld"
export type RecordValue = {
  id: string; label: string; value: string; kind: RecordValueKind; state: RecordValueState
  linkType: string; linkId: string; tone: string
}
export type RecordGroup = { id: string; label: string; code: string; values: RecordValue[] }

export type FieldOption = { id: string; label?: string; tone?: string }
export type SurfaceField = { key: string; label: string; kind: string; group?: string; options?: readonly FieldOption[] }
export type SurfaceLink = { type: string; label?: string }

export type RecordState = { id: string; label: string; state: "done" | "current" | "upcoming" | "terminal"; terminal: boolean }
export type RecordTransition = { id: string; label: string; from: string; fromId: string; to: string; toId: string; available: boolean; reason: string }
export type RecordTimer = { id: string; label: string; due: string; after: string; detail: string }
export type RecordClaim = { id: string; label: string; mode: "pinned" | "single-use" | "consumed"; detail: string }
export type RecordLifecycle = { states: RecordState[]; transitions: RecordTransition[]; timers: RecordTimer[]; claims: RecordClaim[] }
export type RelatedItem = { type: string; id: string; title: string; detail: string }
export type RelatedGroup = { id: string; label: string; items: RelatedItem[] }

export type ActivityKind = "edit" | "approval" | "receipt" | "refusal" | "timer" | "import" | "created"
export type ActivityEntry = { id: string; kind: ActivityKind | ""; title: string; detail: string; changed: string; version: number; by: string; withheld: boolean; at: string; receipt: string }
export type HistoryRow = { version: number; commit: number; recordedAt: string; writer: string; source: string; changed?: string[]; by?: string }
export type ActivityReceipt = {
  id?: string; kind?: "approval" | "receipt" | "refusal" | "timer"; title: string; detail?: string; by?: string; withheld?: boolean
  at: string; receipt: string; commit?: number
}

export type TableColumn = { id: string; label: string; align: "start" | "end"; width: "narrow" | "normal" | "wide" }
export type TableCell = { id: string; value: string; align: "start" | "end"; width: "narrow" | "normal" | "wide"; status: boolean; ltr: boolean; rank: number }
export type TableRow = { id: string; cells: TableCell[]; tone: string; status: string }
export type TableRecord = { id: string; values: Readonly<Record<string, unknown>>; tone?: string; status?: string }

const groupLimit = 8
const identityKey = /(^|_)(id|key|title|name|display_name|label|code|reference|ref|number|no|slug|subject|version)$/
const actorKey = /(^|_)(by|owner|assignee|approver|reviewer|requester|author|manager|contact)$/
const amountKey = /(^|_)(amount|total|subtotal|balance|price|cost|fee|tax|rate|quantity|qty|count|units|weight|percent|value)$/
const dateKey = /(^|_)(at|on|date|day|time|due|deadline|until|from|since|expires|period)$/

export function valueKind(kind: string): RecordValueKind {
  const k = kind.toLowerCase()
  if (k === "int" || k === "decimal" || k === "quantity" || k === "number" || k === "integer" || k === "float") return "number"
  if (k === "currency" || k === "money") return "money"
  if (k === "date") return "date"
  if (k === "instant" || k === "datetime" || k === "timestamp") return "instant"
  if (k === "bool" || k === "boolean") return "bool"
  if (k === "enum" || k === "state" || k === "status") return "enum"
  if (k === "reference" || k === "ref" || k === "link") return "reference"
  if (k === "json" || k === "object" || k === "list" || k === "record" || k === "array") return "json"
  return "text"
}

const isBlank = (value: unknown) => value === undefined || value === null || value === "" ||
  (Array.isArray(value) && value.length === 0) ||
  (typeof value === "object" && !Array.isArray(value) && Object.keys(value as object).length === 0)

const dict = (value: unknown): value is Record<string, unknown> => typeof value === "object" && value !== null && !Array.isArray(value)
const scalar = (value: unknown) => typeof value === "string" ? value : typeof value === "number" || typeof value === "bigint" ? String(value) : ""

function moneyText(value: unknown): string {
  if (!dict(value)) return formatNumber(scalar(value))
  const currency = typeof value.currency === "string" ? value.currency : ""
  const minor = value.minor ?? value.minorUnits
  if (isCurrency(currency) && (typeof minor === "number" || typeof minor === "bigint")) {
    try { return money(minor, currency) } catch { return formatMoney(scalar(minor), currency) }
  }
  return formatMoney(scalar(value.amount ?? value.value), currency)
}

function numberText(value: unknown): string {
  if (!dict(value)) return formatNumber(typeof value === "number" ? String(value) : scalar(value))
  const unit = typeof value.unit === "string" ? value.unit : ""
  const amount = formatNumber(scalar(value.value ?? value.amount ?? value.quantity))
  return unit ? amount + " " + unit : amount
}

export function displayText(kind: RecordValueKind, value: unknown, options: readonly FieldOption[] = [], locale = "en"): string {
  if (isBlank(value)) return ""
  if (kind === "number") return signedText(numberText(value), locale)
  if (kind === "money") return signedText(moneyText(value), locale)
  if (kind === "date") return localDate(scalar(value), locale)
  if (kind === "instant") return /^en(-|$)/i.test(locale) ? timestamp(scalar(value)) : localInstant(scalar(value), locale)
  if (kind === "bool") return typeof value === "boolean" ? formatBoolean(value) : scalar(value)
  if (kind === "enum") {
    const key = scalar(value)
    return options.find(option => option.id === key)?.label ?? humanize(key)
  }
  if (kind === "json") return typeof value === "string" ? value : JSON.stringify(value)
  if (dict(value)) return scalar(value.label ?? value.title ?? value.name ?? value.id)
  return typeof value === "boolean" ? formatBoolean(value) : scalar(value)
}

function referenceId(value: unknown): string {
  return dict(value) ? scalar(value.id ?? value.key) : scalar(value)
}

export function recordValue(field: SurfaceField, raw: unknown, masked: readonly string[] = [], withheld: readonly string[] = [],
  links: Readonly<Record<string, SurfaceLink>> = {}, locale = "en"): RecordValue {
  const kind = valueKind(field.kind)
  const base = { id: field.key, label: field.label, kind, value: "", linkType: "", linkId: "", tone: "" }
  if (withheld.includes(field.key)) return { ...base, state: "withheld" }
  if (masked.includes(field.key)) return { ...base, state: "masked" }
  if (isBlank(raw)) return { ...base, state: "empty" }
  const tone = kind === "enum" ? field.options?.find(option => option.id === scalar(raw))?.tone ?? "" : ""
  const link = kind === "reference" ? links[field.key] : undefined
  const id = link ? referenceId(raw) : ""
  const value = link?.label ?? displayText(kind, raw, field.options, locale)
  return { ...base, value: value === "" ? id : value, state: "value", tone, linkType: link && id ? link.type : "", linkId: link ? id : "" }
}

type Category = "identity" | "amounts" | "dates" | "people" | "references" | "other"
const categories: readonly { id: Category; label: string }[] = [
  { id: "identity", label: "Names and references" }, { id: "amounts", label: "Amounts" }, { id: "dates", label: "Dates and times" },
  { id: "people", label: "People" }, { id: "references", label: "Linked records" }, { id: "other", label: "Other details" },
]

export function fieldCategory(field: Pick<SurfaceField, "key" | "kind">): Category {
  const key = field.key.toLowerCase(), kind = valueKind(field.kind)
  if (actorKey.test(key)) return "people"
  if (kind === "reference") return "references"
  if (identityKey.test(key) && kind !== "money" && kind !== "date" && kind !== "instant") return "identity"
  if (kind === "money" || kind === "number" || (amountKey.test(key) && kind === "text")) return "amounts"
  if (kind === "date" || kind === "instant" || (dateKey.test(key) && kind === "text")) return "dates"
  return "other"
}

const slug = (label: string) => label.toLowerCase().replace(/[^\p{L}\p{N}]+/gu, "-").replace(/^-|-$/g, "") || "group"

function chunked(id: string, label: string, code: string, values: RecordValue[]): RecordGroup[] {
  const groups: RecordGroup[] = []
  for (let start = 0; start < values.length; start += groupLimit) {
    const part = start / groupLimit
    groups.push({ id: part ? id + "-" + (part + 1) : id, label: part ? "" : label, code: part ? "" : code, values: values.slice(start, start + groupLimit) })
  }
  return groups
}

export function fieldGroups(fields: readonly SurfaceField[], values: Readonly<Record<string, unknown>>, masked: readonly string[] = [],
  withheld: readonly string[] = [], links: Readonly<Record<string, SurfaceLink>> = {}, locale = "en"): RecordGroup[] {
  const named = new Map<string, RecordValue[]>()
  const sorted = new Map<Category, RecordValue[]>(categories.map(c => [c.id, []]))
  for (const field of fields) {
    const value = recordValue(field, values[field.key], masked, withheld, links, locale)
    const group = field.group?.trim()
    if (group) named.set(group, [...named.get(group) ?? [], value])
    else sorted.get(fieldCategory(field))!.push(value)
  }
  const used = new Set<string>()
  const unique = (id: string) => {
    let next = id, n = 2
    while (used.has(next)) next = id + "-" + n++
    used.add(next)
    return next
  }
  return [
    ...[...named].flatMap(([label, list]) => chunked(unique(slug(label)), label, "", list)),
    ...categories.flatMap(c => chunked(unique(c.id), c.label, c.id, sorted.get(c.id)!)),
  ]
}

const instant = (iso: string) => {
  const ms = Date.parse(iso)
  return Number.isFinite(ms) ? ms : -Infinity
}

function writerActivity(writer: string, version: number): { kind: ActivityKind; title: string } {
  if (version === 1) return { kind: "created", title: "" }
  if (/^mapped|import/i.test(writer)) return { kind: "import", title: "" }
  const action = /^Action · (.+)$/.exec(writer)?.[1]
  if (action) {
    const name = humanize(action.split(".").pop() ?? action)
    return { kind: /approv/i.test(action) ? "approval" : /reject|refus|deny|denied/i.test(action) ? "refusal" : "edit", title: name }
  }
  return { kind: "edit", title: "" }
}

export function activityFrom(history: readonly HistoryRow[], receipts: readonly ActivityReceipt[] = [], names: Readonly<Record<string, string>> = {}, locale = "en"): ActivityEntry[] {
  const at = (iso: string) => displayText("instant", iso, [], locale)
  const byCommit = new Map<number, ActivityReceipt>()
  for (const receipt of receipts) if (receipt.commit !== undefined && !byCommit.has(receipt.commit)) byCommit.set(receipt.commit, receipt)
  const joined = new Set<ActivityReceipt>()
  const rows: { ms: number; order: number; entry: ActivityEntry }[] = history.map((row, order) => {
    const { kind, title } = writerActivity(row.writer, row.version)
    const receipt = byCommit.get(row.commit)
    if (receipt) joined.add(receipt)
    const source = /unavailable$/.test(row.source) ? "" : row.source
    const changed = row.version > 1 && row.changed?.length ? row.changed.map(key => (names[key] ?? humanize(key.replace(/_minor$/, ""))).toLowerCase()).join(", ") : ""
    const detail = [receipt?.detail ?? "", source].filter(Boolean).join(" · ")
    return { ms: instant(row.recordedAt), order, entry: {
      id: "v" + row.version, kind: receipt?.kind && receipt.kind !== "receipt" ? receipt.kind : kind,
      title: receipt?.title || title, detail, changed, version: row.version, by: receipt?.by ?? row.by ?? "", withheld: receipt?.withheld === true, at: at(row.recordedAt), receipt: receipt?.receipt ?? "",
    } }
  })
  receipts.forEach((receipt, index) => {
    if (joined.has(receipt)) return
    rows.push({ ms: instant(receipt.at), order: history.length + index, entry: {
      id: receipt.id ?? "r" + index, kind: receipt.kind ?? "receipt", title: receipt.title, detail: receipt.detail ?? "", changed: "", version: 0,
      by: receipt.by ?? "", withheld: receipt.withheld === true, at: at(receipt.at), receipt: receipt.receipt,
    } })
  })
  return rows.sort((a, b) => b.ms - a.ms || a.order - b.order).map(row => row.entry)
}

export function changeReceipts(doc: unknown, type: string, id: string, label: (action: string) => string, person: (actor: string) => string): ActivityReceipt[] {
  if (!dict(doc) || !Array.isArray(doc.entries)) throw Error("Invalid activity")
  const seen = new Set<unknown>()
  return doc.entries.flatMap((entry: unknown): ActivityReceipt[] => {
    if (!dict(entry) || entry.objectType !== type || entry.id !== id) throw Error("Invalid activity")
    const change = entry.change
    if (change === undefined || (dict(change) && seen.has(change.commit))) return []
    if (!dict(change) || !Number.isSafeInteger(change.commit) || !Array.isArray(change.actions)) throw Error("Invalid activity")
    seen.add(change.commit)
    const calls = change.actions.map((call: unknown) => {
      if (!dict(call) || typeof call.actionId !== "string" || typeof call.actor !== "string") throw Error("Invalid activity")
      return { title: label(call.actionId), by: person(call.actor) }
    })
    return [{ title: [...new Set(calls.map(call => call.title))].filter(Boolean).join(" · "), by: [...new Set(calls.map(call => call.by))].join(", "),
      withheld: change.attribution === "unclear", at: "", receipt: "", commit: Number(change.commit) }]
  })
}

export function historyRows(doc: unknown, type: string, id: string): HistoryRow[] {
  if (!dict(doc) || doc.objectType !== type || doc.id !== id || !Array.isArray(doc.versions) || doc.versions.length > 64)
    throw Error("Invalid history")
  return doc.versions.map((version): HistoryRow => {
    if (!dict(version) || !Number.isSafeInteger(version.version) || Number(version.version) < 1 || !Number.isSafeInteger(version.commit) ||
        !Number.isSafeInteger(version.logicalTime) || Number(version.logicalTime) < 0 || Number(version.logicalTime) > 8640000000000000 ||
        (version.changedProperties !== undefined && !Array.isArray(version.changedProperties))) throw Error("Invalid history")
    const reported = dict(version.reportedSource) && dict(version.reportedSource.sourceRecordRef) ? version.reportedSource.sourceRecordRef : undefined
    const source = reported && scalar(reported.system) && scalar(reported.record) ? scalar(reported.system) + " · " + scalar(reported.record) : ""
    const changed = (Array.isArray(version.changedProperties) ? version.changedProperties : []).filter((key): key is string => typeof key === "string").slice(0, 12)
    return { version: Number(version.version), commit: Number(version.commit), recordedAt: new Date(Number(version.logicalTime)).toISOString(),
      writer: reported ? "Mapped from source" : "Updated", source, changed }
  })
}

export function lifecycleStates(states: readonly (string | { id: string; label?: string })[], initial: string, terminal: readonly string[],
  current: string): RecordState[] {
  const list = states.map(item => typeof item === "string" ? { id: item, label: humanize(item) } : { id: item.id, label: item.label ?? humanize(item.id) })
  const start = list.findIndex(item => item.id === initial)
  if (start > 0) list.unshift(...list.splice(start, 1))
  if (current && !list.some(item => item.id === current)) list.push({ id: current, label: humanize(current) })
  const at = list.findIndex(item => item.id === current)
  return list.map((item, index) => {
    const end = terminal.includes(item.id)
    const state = item.id === current ? "current" : end ? "terminal" : at >= 0 && index < at ? "done" : "upcoming"
    return { id: item.id, label: item.label, state, terminal: end }
  })
}

export function tableColumns(fields: readonly SurfaceField[]): TableColumn[] {
  return fields.map(field => {
    const kind = valueKind(field.kind)
    const align = kind === "number" || kind === "money" ? "end" : "start"
    const wide = kind === "json" || (kind === "text" && /(^|_)(title|name|label|subject|description)$/.test(field.key))
    const width = wide ? "wide" : kind === "bool" || kind === "date" || kind === "number" ? "narrow" : "normal"
    return { id: field.key, label: field.label, align, width }
  })
}

function sortKey(kind: RecordValueKind, value: unknown): number | string | undefined {
  if (isBlank(value)) return undefined
  if (kind === "number" || kind === "money") {
    const raw = dict(value) ? value.minor ?? value.minorUnits ?? value.amount ?? value.value ?? value.quantity : value
    const n = typeof raw === "bigint" ? Number(raw) : Number(scalar(raw).replace(/[,\s]/g, "").replace("−", "-"))
    if (Number.isFinite(n)) return n
  }
  if (kind === "date" || kind === "instant") {
    const ms = Date.parse(scalar(value))
    if (Number.isFinite(ms)) return ms
  }
  if (kind === "bool" && typeof value === "boolean") return value ? 1 : 0
  return displayText(kind, value)
}

const collator = new Intl.Collator(undefined, { numeric: true, sensitivity: "base" })

function sorted(fields: readonly SurfaceField[], records: readonly TableRecord[], sortColumn: string, descending: boolean) {
  const field = fields.find(item => item.key === sortColumn)
  const kind = field ? valueKind(field.kind) : "text"
  const keyed = records.map((record, order) => ({ record, order, key: field ? sortKey(kind, record.values[field.key]) : undefined }))
  if (field) keyed.sort((a, b) => {
    if (a.key === undefined || b.key === undefined) return a.key === b.key ? a.order - b.order : a.key === undefined ? 1 : -1
    const cmp = typeof a.key === "number" && typeof b.key === "number" ? a.key - b.key : collator.compare(String(a.key), String(b.key))
    return (descending ? -cmp : cmp) || a.order - b.order
  })
  return keyed.map(item => item.record)
}

export function tableRows(fields: readonly SurfaceField[], records: readonly TableRecord[], sortColumn = "", descending = false,
  statusColumn = "status", locale = "en"): TableRow[] {
  const columns = tableColumns(fields)
  const ranks = new Map(fields.map(item => [item.key, new Map(sorted(fields, records, item.key, false).map((record, index) => [record, index]))]))
  const decimals = (value: string) => /[.](\d+)$/.exec(value)?.[1]!.length ?? 0
  const rows = sorted(fields, records, sortColumn, descending).map(record => ({
    id: record.id, tone: record.tone ?? "", status: record.status ?? "",
    cells: fields.map((item, index) => {
      const isStatus = item.key === statusColumn
      const value = isStatus && record.status ? record.status : displayText(valueKind(item.kind), record.values[item.key], item.options, locale)
      return { id: item.key, value, align: columns[index]!.align, width: columns[index]!.width, status: isStatus,
        ltr: value !== "" && value !== "Protected" && value !== "Not shared" && ["money", "number", "date", "instant"].includes(valueKind(item.kind)),
        rank: ranks.get(item.key)!.get(record)! }
    }),
  }))
  for (const [index, column] of columns.entries()) if (column.align === "end") {
    const longest = Math.max(0, ...rows.map(row => decimals(row.cells[index]!.value)))
    for (const row of rows) {
      const cell = row.cells[index]!, short = longest - decimals(cell.value)
      if (cell.ltr && short) cell.value += (decimals(cell.value) ? "" : "\u2008") + "\u2007".repeat(short)
    }
  }
  return rows
}
