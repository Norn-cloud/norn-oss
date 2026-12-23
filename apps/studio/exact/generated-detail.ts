import { dateLine, limitBar, partsBar, trendLine, twoMarks, type DateInput, type DatesData, type LimitData, type MarksData, type PartsData, type Reading, type Show, type TrendData } from "./figure.ts"
import { roundOf, walked, type Measure, type Trace } from "./generated-measures.ts"
import type { GeneratedAction, GeneratedField, GeneratedObject } from "./generated-model.ts"
import { timelineData, type TimelineData, type TimelineInput } from "./timeline.ts"
import { minorUnits, money, recordInitials, type CellRow } from "./work-items.ts"
import { clockTime, formatNumber, localDate, localDayOf, signedText } from "./record-model.ts"
import type { HistoryRow } from "./record-surface.ts"

export const detailLimits = { primary: 1, secondary: 1, visuals: 1, facts: 6, events: 3, lines: 5, more: 45 } as const

export type DetailStep = { id: string; label: string; state: "done" | "current" | "upcoming" | "stopped"; by: string; initials: string; at: string }
export type DetailFact = { id: string; explained: boolean; label: string; value: string; icon: string; initials: string; kind: "text" | "person" | "record" | "protected"; tone: string; ltr: boolean
  linkType: string; linkId: string; trend: TrendData }
export type DetailOnward = { id: string; label: string; page: string; record: string }
export type DetailLine = { id: string; title: string; code: string; status: string; tone: string; note: string; amount: string }
export type DetailLines = { label: string; page: string; count: number; items: DetailLine[]; more: DetailLine[] }
export type DetailBar = { id: string; label: string; shown: string; share: number; tone: string }
export type DetailSecret = { id: string; label: string; held: boolean }
export type DetailLayers = {
  icon: string; lead: string; leadLabel: string; leadField: string; figureField: string; visual: "" | "limit" | "part" | "pair" | "locked"; label: string; other: string
  limit: LimitData; parts: PartsData; marks: MarksData; bars: DetailBar[]; secrets: DetailSecret[]; steps: DetailStep[]; dates: DatesData; facts: DetailFact[]; events: TimelineData; onward: DetailOnward[]; lines: DetailLines; listed: DetailLines
}

export type DetailSpec = { lead: string; visual: "" | "none" | Measure["kind"]; facts: string[]; icons: Record<string, string>; trend: { field: string; by: string } | null; compare: string[]; quiet: string[]; list: DetailList | null; made: string[]; stamped: string[] }
export type DetailList = { object: string; by: string; from: string; field: string; value: string; note: string; numbers?: readonly string[] }
export type Figure = { value: Reading; show: Show }

const inner = (type: GeneratedField["type"]): GeneratedField["type"] => type.kind === "option" ? inner(type.inner) : type
const plainNumber: Show = value => formatNumber(value)

export function figure(value: unknown, kind: string, currency: string, locale: string): Figure {
  if (!currency) return { value: typeof value === "number" && Number.isFinite(value) ? value : typeof value === "string" && /^-?\d+(\.\d+)?$/.test(value) ? Number(value) : null, show: amount => signedText(plainNumber(amount), locale) }
  const minor = kind === "int" ? value === null || value === undefined || value === "" ? undefined : Number(value) : Number(minorUnits(value, currency) ?? NaN)
  return { value: minor !== undefined && Number.isSafeInteger(minor) ? minor : null, show: amount => signedText(money(Math.round(amount), currency), locale) }
}

const signs: readonly [RegExp, string][] = [[/event|history|log$|step/i, "history"], [/person|people|employee|member|customer|supplier|vendor/i, "people"], [/order|purchase/i, "purchasing"],
  [/product|item|stock|parcel|shipment/i, "package"], [/invoice|bill|payment|receipt|contract/i, "document"], [/shift|leave|booking|schedule/i, "calendar"], [/request|ticket/i, "requests"]]

export const signOf = (...names: string[]) => names.flatMap(name => signs.find(([pattern]) => pattern.test(name))?.[1] ?? [])[0] ?? ""

const meanings: readonly [RegExp, string][] = [
  [/(^|_)(branch|outlet|shop)(_|$)/, "branch"], [/(^|_)(address|site|place|location|country|city)(_|$)/, "globe"], [/(^|_)(account|bank|iban)(_|$)/, "spaces"], [/(^|_)(email|mail)(_|$)/, "mail"],
  [/(^|_)(supplier|vendor|customer|buyer|company|owner)(_|$)/, "people"], [/(^|_)(product|item|sku|parcel)(_|$)/, "package"],
  [/(^|_)(shift|due|deadline|expires)(_|$)/, "timer"], [/(^|_)(report|invoice|receipt|document|slip)(_|$)/, "document"], [/(^|_)(reason|note|comment)(_|$)/, "compose"],
]

export function fieldIcon(field: GeneratedField, icons: Readonly<Record<string, string>> = {}) {
  const kind = inner(field.type).kind
  if (icons[field.key]) return icons[field.key]!
  if (field.person) return "person"
  if (field.money) return "money"
  if (kind === "date" || kind === "instant") return "calendar"
  const meant = meanings.find(([pattern]) => pattern.test(field.key))?.[1]
  return meant ?? (kind === "int" || kind === "decimal" || kind === "quantity" ? "quantity" : kind === "bool" ? "checkmark" : "tag")
}

const single = (field: GeneratedField) => { const type = inner(field.type); return type.kind === "enum" && type.values.length === 1 }

export const emptyFigures = {
  limit: limitBar({ value: null, limit: null, show: plainNumber }), parts: partsBar({ total: null, parts: [{ id: "none", label: "", value: null }], show: plainNumber }),
  marks: twoMarks({ expected: null, actual: null, show: plainNumber }), dates: dateLine({ dates: [], now: "2000-01-01", locale: "en" }), trend: trendLine({ points: [], current: "", show: plainNumber }),
}

const routine = /^(id|code|revision|version|created_by|updated_by|updated_at|created_at)$/

export function readsOf(object: GeneratedObject, action: GeneratedAction | undefined): string[] {
  const own = action?.bindings.find(binding => binding.mode !== "produce" && binding.objectType === object.type)?.name
  if (!action || !own) return []
  const of = (place: { binding: string; property: string } | null | undefined) => place?.binding === own ? [place.property] : []
  const sums = (sum: GeneratedAction["limits"][number]["value"]): string[] => "op" in sum ? [...sums(sum.left), ...sums(sum.right)] : "binding" in sum ? of(sum) : []
  return [...new Set([...action.limits.flatMap(limit => [...sums(limit.value), ...sums(limit.bound), ...limit.field?.type === object.type ? [limit.field.property] : []]),
    ...action.needs.flatMap(need => [...of(need), ...of(need.other)]), ...action.apart.flatMap(of)])]
}

export type FactSource = { key: string; label: string; text: string; kind: DetailFact["kind"]; linkType: string; linkId: string; icon: string; tone: string; ltr: boolean }

const quota = { amount: 2, date: 2, person: 2, other: 2 } as const

const zero = (value: unknown) => value !== null && value !== undefined && value !== "" && Number(value) === 0

export function chosenFacts(object: GeneratedObject, row: CellRow, reads: readonly string[], skip: ReadonlySet<string>, title: string, source: (field: GeneratedField) => FactSource | null): FactSource[] {
  const family = (field: GeneratedField): keyof typeof quota => field.person ? "person" : ["date", "instant"].includes(inner(field.type).kind) ? "date" : ["int", "decimal", "quantity"].includes(inner(field.type).kind) ? "amount" : "other"
  const { facts: declared, made, stamped } = object.detail
  const usable = object.fields.filter(field => !field.technical && !(object.detail.quiet.includes(field.key) && zero(row.values[field.key])) && !skip.has(field.key) && field.key !== object.title && !single(field) && inner(field.type).kind !== "currency" && !object.fields.some(other => other.money?.currency === field.key && !other.money.via) && (declared.includes(field.key) || !routine.test(field.key) || field.person))
  const order = ["amount", "date", "person", "other"]
  const wanted = [...new Set([...reads, ...made])], started = (field: GeneratedField) => field.person && field.key === "created_by"
  const place = (field: GeneratedField) => started(field) && wanted.some(key => object.fields.find(item => item.key === key)?.person) ? 0.5 : wanted.includes(field.key) ? wanted.indexOf(field.key) : stamped.includes(field.key) ? 900 : 100 + order.indexOf(family(field)) * 100 + object.fields.indexOf(field)
  const sorted = declared.length ? declared.flatMap(key => usable.filter(field => field.key === key)) : [...usable].sort((a, b) => place(a) - place(b))
  const found: FactSource[] = [], used = { amount: 0, date: 0, person: 0, other: 0 }, told = new Set([row.id, title])
  const later: { field: GeneratedField; fact: FactSource }[] = []
  const take = (field: GeneratedField, fact: FactSource) => { found.push(fact); told.add(fact.text); used[family(field)]++ }
  const repeated = (field: GeneratedField, fact: FactSource) => ["person", "other"].includes(family(field)) && !!fact.text && told.has(fact.text)
  for (const field of sorted) {
    const fact = source(field)
    if (!fact || repeated(field, fact)) continue
    if (declared.length || used[family(field)] < quota[family(field)]) take(field, fact)
    else later.push({ field, fact })
    if (found.length === detailLimits.facts) break
  }
  for (const { field, fact } of later) if (found.length < detailLimits.facts && !repeated(field, fact)) take(field, fact)
  const at = (fact: FactSource) => ["record", "text", "person", "protected"].indexOf(fact.kind)
  return declared.length ? found : found.map((fact, i) => ({ fact, i })).sort((a, b) => Number(at(a.fact) > 0) - Number(at(b.fact) > 0) || Number(a.fact.kind === "protected") - Number(b.fact.kind === "protected") || a.i - b.i).map(item => item.fact)
}

export type TraceEvent = { id: string; title: string; by: string; at: string; to: string }

export function traceEvents(row: CellRow, traces: readonly Trace[], rows: (type: string) => readonly CellRow[], person: (id: string, held: CellRow) => string): TraceEvent[] {
  return traces.flatMap((trace, index) => {
    const held = trace.join.length ? rows(trace.type).filter(item => trace.join.every(({ own, other }) => row.values[own] !== undefined && item.values[other] === row.values[own])) : [row]
    return held.flatMap((item): TraceEvent[] => {
      const by = trace.by ? item.values[trace.by] : "", at = trace.at ? item.values[trace.at] : ""
      if ((trace.only && item.values[trace.only.property] !== trace.only.value) || (!by && !at)) return []
      return [{ id: index + ":" + item.id, title: trace.label, by: typeof by === "string" && by ? person(by, item) : "", at: typeof at === "string" ? at : "", to: trace.to }]
    })
  }).sort((a, b) => Date.parse(b.at || "1970-01-01") - Date.parse(a.at || "1970-01-01"))
}

export function recordedEvents(events: readonly TraceEvent[], traces: readonly Trace[], history: readonly HistoryRow[], property: string, state: string, word: string, person: (id: string) => string): TraceEvent[] {
  const traceOf = (event: TraceEvent) => traces[Number(event.id.slice(0, event.id.indexOf(":")))]!
  const changedAll = (entry: HistoryRow, keys: readonly string[]) => keys.every(key => !key || !!entry.changed?.includes(key))
  const timed = events.map(event => {
    const { join, by, at, to, loose } = traceOf(event)
    if (loose && !join.length && !history.find(item => item.changed?.includes(at))?.changed!.includes(by)) return { ...event, by: "" }
    if (join.length || event.at.includes("T")) return event
    const entry = history.find(item => !item.source && changedAll(item, [by, at, to ? property : ""]))
    const same = !!entry && (event.at ? [localDayOf(entry.recordedAt), entry.recordedAt.slice(0, 10)].includes(event.at) : entry.version > 1)
    return same ? { ...event, at: entry.recordedAt } : event
  })
  const entry = property ? history.find(item => changedAll(item, [property])) : undefined
  if (!entry || entry.version === 1 || entry.source) return timed
  const told = timed.map(event => {
    if (event.to !== state) return event
    const { join, by, at } = traceOf(event)
    return (join.length ? !event.at.includes("T") || Date.parse(event.at) >= Date.parse(entry.recordedAt) - 60000 : changedAll(entry, [by, at])) ? event : { ...event, to: "" }
  })
  return told.some(event => event.to === state) ? told : [{ id: traces.length + ":v" + entry.version, title: word, by: entry.by ? person(entry.by) : "", at: entry.recordedAt, to: state }, ...told]
}

export function detailSteps(object: GeneratedObject, state: string, events: readonly TraceEvent[], word: (state: string) => string, locale: string, stopped: boolean): DetailStep[] {
  const path = object.path, way = walked(path, state), whole = way.length || !path || path.starts.includes(state) || !path.moves.some(move => move.from === state) ? way : [path.starts[0]!, state], at = whole.indexOf(state), route = roundOf(object.path, state) === "resting" ? whole.slice(0, at + 1) : whole
  if (at < 0) return []
  return route.map((id, i) => {
    const reached = i <= at ? events.filter(item => item.to === id) : [], event = reached.find(item => item.at.includes("T")) ?? reached[0]
    return { id, label: word(id), state: i < at ? "done" : i > at ? "upcoming" : stopped ? "stopped" : i === route.length - 1 && !path?.moves.some(move => move.from === id) ? "done" : "current",
      by: event?.by ?? "", initials: event?.by ? recordInitials(event.by) : "", at: event?.at ? (event.at.includes("T") ? clockTime(event.at, locale) : localDate(event.at, locale)).replaceAll(" ", "\u00a0").replace(/([,،·])\u00a0/g, "$1 ") : "" }
  })
}

export function detailEvents(events: readonly TraceEvent[], now: number, locale: string): TimelineData {
  const source = (event: TraceEvent) => Number(event.id.slice(0, event.id.indexOf(":")))
  const told = (event: TraceEvent) => events.some(other => other.title === event.title && other.by === event.by && (other.at.includes("T") || other.at === event.at && source(other) < source(event)))
  const shown = events.filter(event => event.at && (event.at.includes("T") || !told(event))).slice(0, detailLimits.events)
  return timelineData(shown.map((event): TimelineInput => ({ id: event.id, at: event.at.includes("T") ? Date.parse(event.at) : event.at, title: event.title, detail: event.by, initials: event.by ? recordInitials(event.by) : "",
    icon: "activity", tone: "neutral", refused: false, fold: "" })), { now, open: [], locale, foldTitle: () => "", grouped: false })
}

export function detailTrend(object: GeneratedObject, row: CellRow, rows: readonly CellRow[], currencyOf: (row: CellRow, field: GeneratedField) => string, locale: string): { field: string; data: TrendData } | null {
  const trend = object.detail.trend, field = object.fields.find(item => item.key === trend?.field), dated = object.dated[0] ?? object.fields.find(item => item.type.kind === "date" && !item.marking)?.key
  if (!trend || !field || field.marking || !dated) return null
  const group = row.values[trend.by], currency = currencyOf(row, field), kind = inner(field.type).kind
  const day = (item: CellRow) => String(item.values[dated] ?? "")
  const all = group ? rows.filter(item => item.values[trend.by] === group && currencyOf(item, field) === currency && day(item)).sort((a, b) => day(a) < day(b) ? -1 : day(a) > day(b) ? 1 : a.id < b.id ? -1 : 1) : []
  const at = all.findIndex(item => item.id === row.id), start = Math.max(0, Math.min(at - 6, all.length - 12))
  if (at < 0 || all.length < 3) return null
  const { show } = figure(0, kind, currency, locale)
  return { field: field.key, data: trendLine({ points: all.slice(start, start + 12).map(item => ({ id: item.id, label: localDate(day(item).slice(0, 10), locale), value: figure(item.values[field.key], kind, currency, locale).value })), current: row.id, show }) }
}

export function detailDates(started: readonly DateInput[], dates: readonly DateInput[], now: string, locale: string): DatesData {
  const today = now.slice(0, 10)
  const ahead = dates.filter(date => date.at && date.at.slice(0, 10) >= today).sort((a, b) => a.at! < b.at! ? -1 : 1)[0]
  const begun = started.filter(date => date.at && date.at.slice(0, 10) <= today).sort((a, b) => a.at! < b.at! ? -1 : 1).slice(0, 1)
  return ahead ? dateLine({ dates: [...begun, ...dates], now, locale, focus: ahead.id }) : emptyFigures.dates
}

const barTones = ["neutral", "indigo", "emerald", "amber"]

export function detailBars(given: readonly { id: string; label: string; figure: Figure | null }[]): DetailBar[] {
  const read = given.flatMap(({ id, label, figure }, at) => typeof figure?.value === "number" && figure.value >= 0 ? [{ id, label, value: figure.value, shown: figure.show(figure.value), tone: barTones[at]! }] : [])
  const most = Math.max(...read.map(bar => bar.value), 0)
  return read.length < 2 || !most ? [] : read.map(({ value, ...bar }) => ({ ...bar, share: Math.round(value / most * 1000) / 10 }))
}

export function detailFigure(measure: Measure | undefined, labels: (type: string, property: string) => string, read: (type: string, property: string) => Figure | null, most: (value: number | string) => Figure | null) {
  const none = { visual: "" as const, label: "", other: "", limit: emptyFigures.limit, parts: emptyFigures.parts, marks: emptyFigures.marks }
  if (!measure) return none
  if (measure.kind === "pair") {
    const expected = read(measure.expected.type, measure.expected.property), actual = read(measure.actual.type, measure.actual.property)
    const marks = expected && actual ? twoMarks({ expected: expected.value, actual: actual.value, show: actual.show }) : emptyFigures.marks
    return { ...none, visual: marks.ready ? "pair" as const : "" as const, label: labels(measure.expected.type, measure.expected.property), other: labels(measure.actual.type, measure.actual.property), marks }
  }
  const value = read("", measure.field)
  if (!value) return none
  if (measure.kind === "limit") {
    const top = most(measure.most), limit = limitBar({ value: value.value, limit: top?.value ?? null, show: value.show })
    return { ...none, visual: limit.ready ? "limit" as const : "" as const, label: labels("", measure.field), other: top && top.value !== null ? top.show(top.value) : "", limit }
  }
  const total = read("", measure.of)
  const parts = total ? partsBar({ total: total.value, parts: [{ id: measure.field, label: labels("", measure.field), value: value.value }], show: total.show }) : emptyFigures.parts
  return { ...none, visual: parts.ready ? "part" as const : "" as const, label: labels("", measure.of), parts }
}

