import { listed } from "./area-text.ts"
import { goodsIcon } from "./goods.ts"
import { objectShape } from "./cardinality.ts"
import { entryPoints, fieldLabel, stateField, vouches, generatedPageId, type CoreType, type GeneratedAction, type GeneratedBinding, type GeneratedField, type GeneratedInput, type GeneratedObject, type KeyPart, type MemberModel } from "./generated-model.ts"
import { formatBoolean, formatNumber, humanize, localDate, localDayOf, localInstant, localShortDate, namedPart, shortList, spread, stageLabel, signedText } from "./record-model.ts"
import { fieldError, formField, formInput, majorUnits, readValue, referenceField, workedOut, type IrType, type JsonValue } from "./work-form.ts"
import { amountIn, readRows, rowLines, rowsTotal, rowType, shownColumns, shownLines, structured, type ItemView } from "./item-rows.ts"
import { fieldGroups, lifecycleStates, tableColumns, tableRows, type RecordGroup, type RecordLifecycle, type RelatedGroup, type SurfaceField, type TableRow,
  type SurfaceLink, type RecordTransition } from "./record-surface.ts"
import { digest, isCurrency, minorUnits, money, type CellRow, type Command, type Commits, type Fact, type FieldStart, type Offer, type StepStamp, type Tone, type WorkAdapter,
  type RecordDates, type TypedKey, businessDay, type WorkColumn, type WorkContext, type WorkFieldOption, type WorkFormField, type WorkItem, type WorkList, type WorkOutcome, emptyList, pendingName, recordInitials } from "./work-items.ts"
import { doneText } from "./work-done.ts"
import { personWord } from "./work-words.ts"
import type { WorkBinding, WorkPage, WorkScope } from "./work-pages.ts"
import { chosenFacts, daysLate, detailDates, detailEvents, detailFigure, detailLimits, detailSteps, detailTrend, emptyFigures, noTrend, type DetailTrend, fieldIcon, figure, readsOf, recordedEvents, traceEvents, type DetailFact, type DetailLayers, type DetailLine, type DetailLines, type DetailOnward, type DetailSecret, type FactSource, type Figure, type DetailTurn, type DetailVisual } from "./generated-detail.ts"
import type { HistoryRow } from "./record-surface.ts"
import { periodOf } from "./cardinality.ts"
import { onMainPath, goalTold, movesForward, roundOf, walked, type Measure } from "./generated-measures.ts"
import { brokenLimit, exactOf, leaves, type ChangeText, type FoundLimit } from "./rule-limits.ts"

const definition = "0".repeat(64)
const optionLimit = 200
const inner = (type: CoreType): CoreType => type.kind === "option" ? type.inner : type
const wait = (after: string) => after.replace(/^P(T?)/, "").toLowerCase()

const personName = (value: string, values: Readonly<Record<string, unknown>> = {}) => {
  const known = values["person." + value]
  return typeof known === "string" ? known : value.replace(/^user:/, "")
}

const codedPeople = /(^|_)(person|employee|worker|owner|assignee|approver|reviewer|requester|manager|reports_to)_code$/

function namedCode(field: GeneratedField, code: unknown, held: readonly unknown[], names: ReadonlyMap<string, string> | undefined, locale?: string) {
  if (typeof code !== "string" || !code) return []
  const account = "user:" + code
  return held.includes(account) || field.technical && /^[a-z]+(?:_[a-z]+)*$/.test(code)
    ? [["shown." + field.key, { of: code, text: personWord(account, held.includes(account) ? names : undefined, locale) }] as const] : []
}

function named(object: GeneratedObject | undefined, rows: readonly CellRow[], names: ReadonlyMap<string, string> | undefined, locale?: string): CellRow[] {
  const people = object?.fields.filter(field => field.person) ?? []
  const codes = object?.fields.filter(field => !field.person && inner(field.type).kind === "text" && codedPeople.test(field.key)) ?? []
  if (!object || !people.length && !codes.length) return [...rows]
  const shared = new Set([...names?.values() ?? []].filter((name, at, all) => name !== pendingName && all.indexOf(name) !== at))
  return rows.map(row => ({ ...row, values: { ...row.values, ...Object.fromEntries(codes.flatMap(field => namedCode(field, row.values[field.key], people.map(person => row.values[person.key]), names, locale))),
    ...Object.fromEntries(people.flatMap(field => {
      const id = row.values[field.key]
      if (typeof id !== "string" || !id) return []
      const name = personWord(id, names, locale)
      return [["person." + id, shared.has(name) && names?.has(id) ? name + " · " + personName(id) : name]]
    })) } }))
}

const arabicOf = (object: GeneratedObject) => object.fields.flatMap(field => {
  const plain = field.key.endsWith("_ar") && inner(field.type).kind === "text" ? object.fields.find(other => other.key + "_ar" === field.key && inner(other.type).kind === "text") : undefined
  return plain ? [{ key: plain.key, arabic: field.key, open: !field.marking }] : []
})

const arabicKeys = (object: GeneratedObject) => arabicOf(object).filter(pair => pair.open).map(pair => pair.arabic)

function translated(object: GeneratedObject | undefined, rows: CellRow[], locale = "en"): CellRow[] {
  const pairs = object && locale.split("-")[0] === "ar" ? arabicOf(object) : []
  return !pairs.length ? rows : rows.map(row => ({ ...row, values: { ...row.values, ...Object.fromEntries(pairs.flatMap(({ key, arabic }) => {
    const text = row.values[arabic]
    return typeof text === "string" && text.trim() ? [["shown." + key, { of: row.values[key], text }]] : []
  })) } }))
}

const asTyped = (values: Readonly<Record<string, unknown>>) => Object.fromEntries(Object.entries(values).filter(([key]) => !key.startsWith("shown.")))

function worded(object: GeneratedObject, row: CellRow): GeneratedObject {
  if (!object.entry || row.values[object.entry.field] !== object.entry.value) return object
  return { ...object, fields: object.fields.map(field => field.entryLabel ? { ...field, label: field.entryLabel } : field) }
}

export function phrase(labels: readonly string[], locale = "en", article: "a" | "the" = "a") {
  const english = /^en(-|$)/i.test(locale)
  const words = labels.map(label => {
    if (!english) return label
    const plain = /^[A-Z][a-z]/.test(label) ? label.charAt(0).toLowerCase() + label.slice(1) : label
    return (article === "the" ? "the " : /^[aeiou]/i.test(plain) ? "an " : "a ") + plain
  })
  return new Intl.ListFormat(locale, { type: "conjunction" }).format(words)
}
const statusKey = (object: GeneratedObject) => object.lifecycle?.property ?? stateField(object)
function declaredStates(object: GeneratedObject) {
  const field = object.fields.find(item => item.key === statusKey(object)), type = field && inner(field.type)
  return type?.kind === "enum" ? type.values : []
}
const stateWord = (object: GeneratedObject, state: string) => object.lifecycle?.labels[state] ??
  object.fields.find(field => field.key === statusKey(object))?.values[state] ?? humanize(state)

function currencyIn(field: GeneratedField | undefined, values: Record<string, unknown>) {
  if (!field?.money) return ""
  const { currency, via } = field.money
  const code = values[via ? via.type + "." + currency : currency]
  return isCurrency(code) ? code : ""
}

const minorOf = (value: unknown) => typeof value === "number" && Number.isSafeInteger(value) ? value : typeof value === "string" && /^-?\d+$/.test(value) ? BigInt(value) : undefined

function worthOf(field: GeneratedField | undefined, values: Record<string, unknown>) {
  const currency = currencyIn(field, values), raw = field && values[field.key]
  const minor = !field || !currency ? undefined : inner(field.type).kind === "int" ? minorOf(raw) : minorUnits(raw, currency)
  return minor === undefined ? undefined : { minor: String(minor), currency }
}

function gatheredText(field: GeneratedField | undefined, value: object, values: Record<string, unknown>, locale: string): string {
  const type = field && inner(field.type)
  const typed = (type: CoreType | undefined) => field && type ? { ...field, type } : undefined
  if (!Array.isArray(value)) return Object.entries(value).map(([key, part]) => namedPart(key, part, cellText(typed(type?.kind === "record" ? type.members[key] : undefined), part, values, locale))).filter(Boolean).join(" · ")
  return shortList(value.map(part => cellText(typed(type?.kind === "list" ? type.elem : undefined), part, values, locale)).filter(Boolean))
}

export function cellText(field: GeneratedField | undefined, value: unknown, values: Record<string, unknown>, locale = "en") {
  if (value === undefined || value === null || value === "") return ""
  const other = field && values["shown." + field.key] as { of: unknown; text: string } | undefined
  if (other?.of === value) return other!.text
  const type: CoreType = field ? inner(field.type) : { kind: "text" }
  const currency = currencyIn(field, values)
  if (type.kind === "bool") return typeof value === "boolean" ? formatBoolean(value, locale) : String(value)
  if ((type.kind === "int" || type.kind === "decimal") && currency) {
    const minor = type.kind === "int" ? minorOf(value) : minorUnits(value, currency)
    return signedText(minor === undefined ? formatNumber(String(value)) + " " + currency : money(minor, currency), locale)
  }
  if (type.kind === "int" || type.kind === "decimal") return signedText(formatNumber(typeof value === "number" ? value : String(value)), locale)
  if (type.kind === "quantity" && value && typeof value === "object") {
    const amount = (value as Record<string, unknown>).amount
    const unit = type.unit?.code ?? ""
    return signedText(formatNumber(String(amount)) + (unit ? " " + unit : ""), locale)
  }
  if (type.kind === "date" && typeof value === "string") return localDate(value, locale)
  if (type.kind === "instant" && typeof value === "string") return localInstant(value, locale)
  if (type.kind === "enum" && typeof value === "string") return field?.values[value] ?? humanize(value)
  if (field?.person && typeof value === "string") return personName(value, values)
  const whole = !field || type.kind === "list" || type.kind === "record" || type.kind === "json-ext" ? spread(value) : value
  if (typeof whole === "object" && whole) return gatheredText(field, whole, values, locale)
  return field?.values[String(value)] ?? String(value)
}

const isPlace = (object: GeneratedObject, actions: readonly GeneratedAction[], field: GeneratedField) =>
  actions.some(action => action.moves.some(move => move.property === field.key && action.bindings.some(binding => binding.name === move.binding && binding.objectType === object.type)))

const placeText = (object: GeneratedObject, actions: readonly GeneratedAction[], field: GeneratedField, value: unknown, values: Record<string, unknown>, locale?: string) =>
  typeof value === "string" && value && isPlace(object, actions, field)
    ? field.values[value] ?? stageLabel(value) : cellText(field, value, values, locale)

function titleOf(object: GeneratedObject, row: CellRow, locale?: string) {
  const keys = object.key.length > 1 && object.key.includes(object.title) ? [object.title, ...object.key.filter(key => key !== object.title)] : [object.title]
  const parts = keys.map(key => {
    const field = object.fields.find(item => item.key === key), text = cellText(field, row.values[key], row.values, locale)
    return text && key !== object.title && field && inner(field.type).kind === "int" ? field.label + " " + text : text
  }).filter(Boolean)
  return parts.join(" · ") || row.id
}

function usesOf(object: GeneratedObject, actions: readonly GeneratedAction[]): NonNullable<WorkList["uses"]> {
  const own = (keys: readonly (string | undefined)[]) => keys.flatMap(key => key ? [object.type + "." + key] : [])
  const paid = (field: GeneratedField | undefined) => {
    if (!field?.money) return own([field?.key])
    const { currency, via } = field.money
    return via ? [...own([field.key, via.field]), via.type, via.type + "." + via.key, via.type + "." + currency] : own([field.key, currency])
  }
  const some = (keys: string[]) => keys.length ? keys : [object.type + "."]
  const status = some(own([statusKey(object)]))
  const attention = actions.flatMap(action => {
    const name = action.bindings.find(binding => binding.mode !== "produce" && binding.objectType === object.type)?.name
    const places = [...action.needs.flatMap(need => need.other ? [need, need.other] : [need]), ...action.apart, ...action.mine, ...action.opens]
    return own([...action.separation, ...places.flatMap(place => place.binding === name ? [place.property] : [])])
  })
  const others = new Set(actions.flatMap(action => action.bindings.flatMap(binding => binding.mode === "produce" || binding.objectType === object.type ? [] : [binding.objectType])))
  return { rows: [object.type], status, amount: some(paid(money_(object))), attention: [...status, ...attention, ...[...others].flatMap(type => [type, type + "."])],
    search: [...status, ...[object.title, ...object.key, ...arabicOf(object).flatMap(pair => pair.key === object.title || object.key.includes(pair.key) ? [pair.arabic] : [])].flatMap(key => [...own([key, key + "_ar"]), ...paid(object.fields.find(field => field.key === key))])] }
}

const opaque = (object: GeneratedObject | undefined) => !!object && object.key.some(key => object.fields.find(field => field.key === key)?.technical)
const coded = (text: string) => /(^|[-:_])[0-9a-f]{24,}$/i.test(text)
const byName = (object: GeneratedObject | undefined) => !!object?.key.length && /^(display_name|full_name|holder_name|name|title|label)$/.test(object.title) && !object.key.includes(object.title) && object.key.every(key => /(^|_)(code|id)$/.test(key))
const unnamed = (object: GeneratedObject, id: string) => opaque(object) || byName(object) || coded(id) || /^[a-z]+(?:[-_]|$)/.test(id)

function pickLabel(object: GeneratedObject, row: CellRow, titles: ReadonlyMap<string, number>, locale: string) {
  const title = titleOf(object, row, locale)
  if (title === row.id || row.values[object.title] === row.id) return title
  if (!unnamed(object, row.id)) return title + " · " + row.id
  if (titles.get(title) === 1) return title
  let priced = false
  const told = object.columns.filter(key => key !== object.title && key !== statusKey(object) && !(byName(object) && key === object.key[0])).flatMap(key => {
    const field = object.fields.find(item => item.key === key), text = cellText(field, row.values[key], row.values, locale)
    if (!text || coded(text) || title.split(" · ").includes(text) || (field?.money && priced)) return []
    priced ||= !!field?.money
    return [text]
  })
  return [title, ...told.slice(0, 2)].join(" · ")
}

function stateOf(object: GeneratedObject, row: CellRow) {
  const property = statusKey(object)
  const value = property ? row.values[property] : undefined
  return typeof value === "string" ? value : ""
}

const hintTones: Record<string, Tone> = { positive: "emerald", critical: "rose", warning: "amber", info: "indigo", neutral: "neutral" }
const endingTones: Record<string, Tone> = { completed: "emerald", compensated: "amber", resting: "neutral", cancelled: "rose", breached_visible: "rose" }

const setAside = (object: GeneratedObject, state: string) => !!object.path && !onMainPath(object.path, state) &&
  object.path.moves.some(move => move.from === state && roundOf(object.path, move.to) === "resting")

function toneOf(model: MemberModel, object: GeneratedObject, state: string): Tone {
  const told = object.type.endsWith(".StepEvent") ? model.objects.find(item => object.links.some(link => link.name === "record" && link.target === item.type)) : undefined
  if (told) return toneOf(model, told, state)
  const hint = object.fields.find(field => field.key === statusKey(object))?.tones[state]
  const known = hintTones[hint ?? ""] ?? endingTones[object.lifecycle?.endings[state] ?? ""]
  if (known) return known
  if (setAside(object, state)) return "neutral"
  if (roundOf(object.path, state) === "resting") return "emerald"
  if (object.lifecycle?.terminal.includes(state)) return object.lifecycle.terminal.length > 1 && object.path && !onMainPath(object.path, state) ? "rose" : "emerald"
  if (!state) return "neutral"
  const onward = object.path?.moves.filter(move => move.from === state && !move.back) ?? []
  if (object.path?.starts.includes(state)) return onward.length ? "neutral" : object.path.starts.some(start => walked(object.path, start).length) ? "emerald" : "indigo"
  if (object.lifecycle || !object.path || onward.length === 1 || roundOf(object.path, state) === "closing") return "indigo"
  if (onward.length) return "amber"
  return onMainPath(object.path, state) ? "emerald" : "rose"
}

const toneNames: Record<string, string> = { positive: "emerald", critical: "rose", warning: "amber", info: "indigo" }
const stepId = (action: string) => action.replace(/\./g, "-")
const offerId = (action: GeneratedAction) => stepId(action.id)

function pageOf(model: MemberModel, type: string) {
  const target = model.objects.find(object => object.type === type)
  return target && !target.desk && model.domains.some(domain => domain.objects.includes(type)) ? generatedPageId(type) : ""
}

const homeOf = (model: MemberModel, type: string) => model.objects.find(object => object.type === type)?.desk || pageOf(model, type)

const linkOf = (object: GeneratedObject, key: string) => object.links.find(link => link.name === key || link.name + "_ref" === key)

function surfaceField(model: MemberModel, object: GeneratedObject, field: GeneratedField): SurfaceField {
  const type = inner(field.type)
  const link = linkOf(object, field.key)
  const kind = link && pageOf(model, link.target) && type.kind === "text" ? "reference"
    : type.kind === "currency" || type.kind === "duration" ? "text"
    : field.money ? "money"
    : type.kind === "list" || type.kind === "record" || type.kind === "json-ext" ? "json" : type.kind
  return { key: field.key, label: field.label, kind, ...type.kind === "enum" ? { options: type.values.map(id =>
    ({ id, label: field.values[id] ?? humanize(id), ...toneNames[field.tones[id] ?? ""] ? { tone: toneNames[field.tones[id]!] } : {} })) } : {} }
}

const stepFields = ["record_ref", "revision", "step_label", "from_stage", "to_stage", "actor_id", "occurred_at"]

const stepLog = (model: MemberModel, object: GeneratedObject) =>
  model.objects.find(entry => entry.type === object.domain + ".StepEvent" && entry.links.some(link => link.target === object.type))

const followed = (model: MemberModel, object: GeneratedObject) => object.type !== object.domain + ".StepEvent" ? undefined
  : model.objects.find(entry => entry.type === object.links.find(link => link.name === "record")?.target)

function doneBy(object: GeneratedObject, row: CellRow): Pick<WorkItem, "initials" | "face" | "icon"> {
  const id = object.fields.some(field => field.key === "actor_id" && field.person) ? row.values.actor_id : "", name = typeof id === "string" && id ? personName(id, row.values) : ""
  return name && name !== pendingName ? { icon: "person", initials: recordInitials(name), face: String(id) } : { icon: "activity" }
}

const people = new Set(["employee", "person", "worker", "contact", "candidate", "applicant", "patient", "student", "driver", "technician", "volunteer"])
const cards = new Set(["profile", "master", "card", "file"])
const accounts = new Set(["user", "user_id", "account", "account_id", "principal", "principal_id", "subject", "login", "actor_id", "member_id"])
const companies = new Set(["supplier", "vendor", "company", "organization", "organisation", "customer", "client", "manufacturer", "bank", "carrier"])

function faceOf(object: GeneratedObject, row: CellRow, title: string): { icon: string; initials: string; face: string } | undefined {
  const sort = object.fields.find(field => !field.marking && inner(field.type).kind === "enum" && ["person", "organization"].every(value => Object.hasOwn(field.values, value)))
  const words = object.type.slice(object.type.lastIndexOf(".") + 1).split(/(?=[A-Z])|_/).map(word => word.toLowerCase()).filter(Boolean)
  const name = (words.length > 1 && cards.has(words.at(-1)!) ? words.at(-2) : words.at(-1)) ?? "", called = sort ? String(row.values[sort.key]) : name
  const icon = people.has(called) ? "person" : companies.has(called) ? "company" : "", initials = icon && title !== row.id && !coded(title) ? recordInitials(title) : ""
  const account = icon === "person" ? object.fields.find(field => field.person && accounts.has(field.key)) : undefined
  const held = account && row.values[account.key] || (icon === "person" ? row.values[called + "_code"] : "")
  return initials ? { icon, initials, face: typeof held === "string" && held ? held : row.id } : undefined
}

const retold = (object: GeneratedObject) => object.type === object.domain + ".StepEvent" &&
  object.fields.some(field => field.key === "step_key" && inner(field.type).kind === "enum") ? ["step_label"] : []

function stepped(model: MemberModel, object: GeneratedObject, row: CellRow, locale?: string): Pick<WorkItem, "steps"> {
  const { reference, revision } = row.values
  const events = stepLog(model, object)
  if (!events || !stepFields.every(key => events.fields.some(field => field.key === key)) || typeof reference !== "string" ||
      typeof revision !== "number" || object.fields.some(field => field.marking)) return {}
  const prefix = object.domain + "."
  const kept = object.fields.filter(field => !stepFields.includes(field.key) && events.fields.some(held => held.key === field.key))
  return { steps: { reference, revision, recorded: event => Object.fromEntries(kept.flatMap(field => event[field.key] === undefined ? []
      : [[field.key, event[field.key] === null ? "" : placeText(object, model.actions, field, event[field.key], event, locale)]])),
    stages: object.fields.find(field => field.key === statusKey(object))?.values ?? {},
    ...locale && !/^en(-|$)/i.test(locale) ? { labels: { ...Object.fromEntries(model.actions.filter(action => action.id.startsWith(prefix)).map(action => [action.id.slice(prefix.length), action.label])),
      ...events.fields.find(field => field.key === "step_key")?.values } } : {} } }
}

function stamped(model: MemberModel, object: GeneratedObject, row: CellRow, today: string, locale?: string): StepStamp[] {
  const state = object.fields.find(field => field.key === statusKey(object))
  return object.traces.filter(trace => trace.type === object.type && !trace.join.length && trace.at).flatMap((trace): StepStamp[] =>
    traceEvents(row, [trace], () => [], (id, from) => personName(id, from.values), today).filter(event => event.at.includes("T")).map(event => ({
      at: trace.at, time: Date.parse(event.at), signed: trace.loose ? trace.by : "", holds: [trace.by, trace.only?.property ?? ""].filter(Boolean), by: event.by, label: trace.label,
      state: state && trace.to ? state.key : "", to: state && trace.to ? placeText(object, model.actions, state, trace.to, row.values, locale) : "" })))
}

function surfaceValues(object: GeneratedObject, row: CellRow, actions: readonly GeneratedAction[]) {
  const values: Record<string, unknown> = { ...row.values }
  for (const field of object.fields) {
    const raw = row.values[field.key], type = inner(field.type)
    if (field.person && typeof raw === "string") values[field.key] = personName(raw, row.values)
    else if (row.values["shown." + field.key]) values[field.key] = cellText(field, raw, row.values)
    else if (type.kind === "text" && typeof raw === "string" && raw && (Object.hasOwn(field.values, raw) || isPlace(object, actions, field))) values[field.key] = field.values[raw] ?? stageLabel(raw)
    else if (field.money && raw !== undefined && raw !== null) {
      const currency = currencyIn(field, row.values)
      const minor = !currency ? undefined : type.kind === "int" ? minorOf(raw) : minorUnits(raw, currency)
      values[field.key] = minor === undefined ? currency ? { currency, amount: raw } : raw : { currency, minor }
    }
    else if (type.kind === "quantity" && raw && typeof raw === "object") values[field.key] = { amount: (raw as Record<string, unknown>).amount, unit: type.unit?.code ?? "" }
  }
  return values
}

function hiddenOf(object: GeneratedObject, row: CellRow) {
  const masked = row.revealable ?? []
  return { masked, withheld: object.fields.filter(f => f.marking && !(f.key in row.values) && !masked.includes(f.key)).map(f => f.key) }
}

const detailOrder = ["amounts", "dates", "references", "people", "other", "identity"] as const

function groupsOf(model: MemberModel, object: GeneratedObject, row: CellRow, lookup: Lookup, headed: ReadonlySet<string>, locale?: string) {
  const fields = object.fields.filter(field => field.key !== object.title && !headed.has(field.key)).map(field => surfaceField(model, object, field))
  const links: Record<string, SurfaceLink> = {}, homes: Record<string, string> = {}
  for (const field of fields) {
    const named = object.links.find(other => other.name + "_code" === field.key), target = named && model.objects.find(entry => entry.type === named.target)
    const code = row.values[field.key], home = target && typeof code === "string" && code && pageOf(model, target.type)
      ? lookup.get(target.type)?.find(option => option.id === code || target.key.length === 1 && option.values[target.key[0]!] === code) : undefined
    if (target && home) {
      field.kind = "reference"
      links[field.key] = { type: pageOf(model, target.type), label: home.label }
      homes[field.key] = home.id
      continue
    }
    const link = field.kind === "reference" ? linkOf(object, field.key) : undefined
    const id = row.values[field.key]
    const label = link && lookup.get(link.target)?.find(option => option.id === id)?.label
    if (link && typeof id === "string") links[field.key] = { type: pageOf(model, link.target), ...label ? { label } : {} }
  }
  const { masked, withheld } = hiddenOf(object, row)
  const groups = fieldGroups(fields, { ...surfaceValues(object, row, model.actions), ...homes }, masked, withheld, links, locale)
  const technical = new Set(object.fields.filter(field => field.technical).map(field => field.key))
  const unset = groups.flatMap(group => group.values).filter(value => value.state === "empty")
  const details = groups.flatMap(group => group.values).filter(value => value.state !== "empty" && technical.has(value.id))
  const rest: RecordGroup[] = [...details.length ? [{ id: "technical", label: "", code: "technical", values: details }] : [],
    ...unset.length ? [{ id: "unset", label: "", code: "unset", values: unset }] : []]
  const main = groups.map(group => ({ ...group, code: group.code || group.id.replace(/-\d+$/, ""),
    values: group.values.filter(value => value.state !== "empty" && !technical.has(value.id)) })).filter(group => group.values.length)
  const place = (code: string) => detailOrder.indexOf(code as typeof detailOrder[number])
  const sorted = main.map((group, at) => ({ group, at })).sort((a, b) => place(a.group.code) - place(b.group.code) || a.at - b.at).map(item => item.group)
  return [...sorted, ...rest]
}

function linkedIds(row: CellRow, name: string) {
  const raw = row.values[name] ?? row.values[name + "_ref"]
  return (Array.isArray(raw) ? raw : [raw]).flatMap((value): string[] => {
    const id = value && typeof value === "object" ? (value as Record<string, unknown>).id : value
    return typeof id === "string" && id ? [id] : []
  })
}

function relatedOf(model: MemberModel, object: GeneratedObject, row: CellRow, lookup: Lookup): RelatedGroup[] {
  return object.links.flatMap(link => {
    if (object.fields.some(field => linkOf(object, field.key) === link && field.key !== object.title)) return []
    const ids = linkedIds(row, link.name)
    const page = pageOf(model, link.target)
    if (!ids.length || !page) return []
    const target = model.objects.find(item => item.type === link.target)!
    return [{ id: link.name, label: link.label, items: [...new Set(ids)].slice(0, 20).map(id =>
      ({ type: page, id, title: lookup.get(link.target)?.find(option => option.id === id)?.label ?? id, detail: target.label })) }]
  })
}

const refusedMove = (why: string | null) => why === null ? "stage" : why || "separation"

function lifecycleOf(model: MemberModel, object: GeneratedObject, row: CellRow, state: string, actions: GeneratedAction[], offers: Offer[], context: WorkContext): RecordLifecycle | undefined {
  const cycle = object.lifecycle
  const offered = actions.filter(action => offers.some(offer => offer.action === action.id))
  const transitions = !cycle || cycle.terminal.includes(state) ? [] : cycle.transitions.filter(t => !t.from.length || t.from.includes(state)).map(t => {
    const action = actions.find(item => transitionFor(object, item) === t)
    const open = !!action && offered.includes(action)
    return { id: action ? offerId(action) : "transition-" + t.action, label: action?.label ?? humanize(t.action), from: stateWord(object, state), fromId: state, to: stateWord(object, t.to), toId: t.to,
      available: open, reason: open ? "" : action ? refusedMove(barred(action, object, row, context)) : "role" }
  })
  const timers = offered.flatMap(action => action.timers.map(timer => ({ id: offerId(action) + "-" + timer.id, label: humanize(timer.id),
    due: action.label, after: wait(timer.after), detail: timer.daily ? "day-start" : "" })))
  const consumers = model.actions.filter(action => action.bindings.some(b => b.mode === "consume" && b.objectType === object.type)).map(action => action.label)
  const claims = object.consumption && !cycle ? [{ id: "consumption", label: "", mode: "single-use" as const, detail: listed(consumers) }] : []
  const states = cycle?.states.length ? lifecycleStates(cycle.states.map(id => ({ id, label: stateWord(object, id) })), cycle.initial[0] ?? "", cycle.terminal, state) : []
  return states.length + transitions.length + timers.length + claims.length ? { states, transitions, timers, claims } : undefined
}

function money_(object: GeneratedObject) {
  const shown = object.fields.filter(field => !field.marking && !/_(days|hours|count)$/.test(field.key) && ["int", "decimal"].includes(inner(field.type).kind))
  return [/^amount(_minor)?$/, /^(total|balance)(_|$)/, /amount|total|balance|price|_minor$/]
    .flatMap(pattern => shown.find(field => pattern.test(field.key)) ?? [])[0]
}

type People = Record<string, Record<string, readonly { id: string; name: string }[]>>
type Lookup = Map<string, { id: string; label: string; values: Record<string, unknown> }[]>

function transitionFor(object: GeneratedObject, action: GeneratedAction) {
  const name = action.id.slice(action.id.indexOf(".") + 1)
  return object.lifecycle?.transitions.find(item => item.action === name)
}

function settles(object: GeneratedObject, action: GeneratedAction) {
  const own = action.bindings.find(item => item.mode !== "produce" && item.objectType === object.type)?.name, status = statusKey(object)
  return !!own && !!status && action.needs.some(need => need.binding === own && need.property === status && need.value !== null && !need.not) &&
    action.saved.some(item => item.binding === own && item.property === status && action.input.some(input => input.key === item.input && inner(input.type).kind === "enum"))
}

function returnBarred(model: MemberModel, object: GeneratedObject, action: GeneratedAction, row: CellRow, actor: string) {
  const state = stateOf(object, row), to = transitionFor(object, action)?.to
  if (!to || to === state || !object.standing.includes(state)) return ""
  return model.actions.flatMap(other => {
    const back = transitionFor(object, other), own = other.bindings.find(binding => binding.mode !== "produce" && binding.objectType === object.type)
    if (!own || back?.to !== state || !back.from.includes(to)) return []
    return other.apart.filter(place => place.code && place.binding === own.name && samePerson(row.values[place.property], actor))
      .flatMap(place => other.refusals.find(refusal => refusal.code === place.code)?.message || [])
  })[0] ?? ""
}

const refKey = (binding: string) => "x_ref_" + binding
const inputKind = (input: GeneratedInput) => inner(input.type).kind

const memberOptions = (people: Readonly<Record<string, readonly { id: string; name: string }[]>>, input: GeneratedInput) =>
  input.person === "member" && Object.hasOwn(people, input.key) ? people[input.key]!.map(({ id, name }, _, all) =>
    ({ id, label: all.some(other => other.id !== id && other.name === name) ? name + " · " + personName(id) : name })) : undefined

const joinedRow = (row: CellRow, measure: GeneratedObject["measures"][number], rows: readonly CellRow[]) => measure.kind !== "pair" ? undefined :
  rows.find(item => measure.join.every(({ own, other }) => row.values[own] !== undefined && item.values[other] === row.values[own]))

function measureOf(object: GeneratedObject) {
  const { visual } = object.detail
  return visual === "none" ? undefined : object.measures.find(measure => !visual || measure.kind === visual)
}

const figureField = (object: GeneratedObject, measure: Measure | undefined) => !measure ? "" : measure.kind === "limit" ? measure.field : measure.kind === "part" ? measure.of
  : [measure.actual, measure.expected].find(spot => spot.type === object.type)?.property ?? ""

function secretsOf(model: MemberModel, object: GeneratedObject, row: CellRow, rows: (type: string) => readonly CellRow[]) {
  const measure = measureOf(object)
  if (measure?.kind !== "pair") return []
  const far = joinedRow(row, measure, rows(measure.other))
  return !far ? [] : [measure.expected, measure.actual].flatMap(spot => {
    const held = spot.type === object.type ? row : far, field = model.objects.find(item => item.type === spot.type)?.fields.find(item => item.key === spot.property)
    return field ? [{ spot, held, field, hidden: !(spot.property in held.values) || !!held.revealable?.includes(spot.property), open: !!held.revealable?.includes(spot.property) }] : []
  })
}

type Typed = (type: string) => GeneratedObject | undefined

async function layersOf(model: MemberModel, object: GeneratedObject, row: CellRow, own: readonly CellRow[], next: GeneratedAction | undefined, turn: { kind: DetailTurn; step: string }, state: string, context: WorkContext, rows: (type: string) => readonly CellRow[], history: readonly HistoryRow[]): Promise<DetailLayers> {
  const typed: Typed = type => model.objects.find(item => item.type === type), locale = context.locale ?? "en"
  const targets = object.fields.flatMap(field => { const link = linkOf(object, field.key); return link && pageOf(model, link.target) ? [link.target] : [] })
  const wanted = [...new Set([...object.traces.map(trace => trace.type), ...targets, ...incomingOf(model, object).map(item => item.from.type)])].filter(type => type !== object.type && type.startsWith(object.domain + "."))
  const fetched = await Promise.all(wanted.map(async type => [type, await context.read(type).catch((): CellRow[] => [])] as const))
  const extra = new Map(fetched.map(([type, found]) => [type, translated(typed(type), named(typed(type), found, context.names, context.locale), context.locale)]))
  const held = (type: string) => type === object.type ? own : extra.get(type) ?? rows(type)
  const measure = measureOf(object), far = measure ? joinedRow(row, measure, held(measure.kind === "pair" ? measure.other : "")) : undefined
  const fieldOf = (type: string, property: string) => (type ? typed(type) : object)?.fields.find(field => field.key === property)
  const read = (type: string, property: string): Figure | null => {
    const from = !type || type === object.type ? row : far, field = fieldOf(type, property)
    return from && field ? figure(from.values[property], inner(field.type).kind, currencyIn(field, from.values), locale) : null
  }
  const secrets = secretsOf(model, object, row, held), locked = secrets.some(item => item.hidden)
  const label = (type: string, property: string) => fieldOf(type, property)?.label ?? ""
  const shown = detailFigure(locked ? undefined : measure, label, read, most => {
    const field = fieldOf("", measure!.kind === "limit" ? measure!.field : "")
    return field ? figure(most, inner(field.type).kind, currencyIn(field, row.values), locale) : null
  })
  const pair: DetailSecret[] = secrets.map(item => ({ id: item.spot.property, label: item.field.label, held: item.hidden }))
  const today = todayOf(context)
  const traced = traceEvents(row, object.traces, held, (id, from) => personName(id, from.values), today)
  const events = recordedEvents(traced, object.traces, history, statusKey(object) ?? "", state, stateWord(object, state), id => context.names?.get(id) ?? "")
  const trend = detailTrend(object, row, own, (item, field) => currencyIn(field, item.values), locale)
  const lead = object.detail.lead ? object.fields.find(field => field.key === object.detail.lead) : money_(object)
  const leadText = lead && !idle(model, object, lead, row) ? cellText(lead, row.values[lead.key], row.values, locale) : ""
  const opened = history.find(item => item.version === 1 && !item.source), maker = row.values[object.maker], start = object.path?.starts.length === 1 ? object.path.starts[0]! : ""
  const begun = opened && start && !events.some(event => event.to === start) ?
    [{ id: "", title: "", by: typeof maker === "string" && maker ? personName(maker, row.values) : "", who: typeof maker === "string" ? maker : "", at: opened.recordedAt, to: start, told: "" }] : []
  const steps = detailSteps(object, state, [...events, ...begun], value => stateWord(object, value), locale, toneOf(model, object, state) === "rose")
  const started = events.filter(event => event.at).map(event => ({ id: event.id, label: event.title, at: localDayOf(event.at) }))
  const settled = !movesOn(object, row), drawn = locked || ["pair", "part"].includes(shown.visual)
  const figured = drawn || (shown.visual === "limit" && !settled)
  const dates = figured || state && object.path && settled ? emptyFigures.dates : detailDates(started, deadlines(typed, object, row, held, locale), today, locale, spanOf(object, row, locale))
  const drawnKeys = new Set([...arabicKeys(object), ...retold(object), ...followed(model, object) ? ["to_stage"] : [], ...byName(object) ? [object.key[0]!] : [], ...dates.stops.map(stop => stop.id.replace(/^own:/, "")), lead?.key ?? "", statusKey(object), ...measure && figured ? measure.kind === "pair" ? pair.map(item => item.id) : measure.kind === "part" ? [measure.field, measure.of] : [measure.field] : []])
  const used = new Set([...drawnKeys, ...byName(object) ? [object.key[0]!] : [], ...object.traces.flatMap(trace => trace.type !== object.type || trace.join.length || !events.length || model.actions.find(action => action.id === trace.action)?.bindings.some(binding => binding.mode === "produce" && binding.objectType === object.type) ? [] : [trace.at, trace.by])])
  const dated = days(object, row, "own", locale)
  if (dated.some(day => day.at > today && !used.has(day.id.slice(4)))) for (const day of dated) if (day.at <= today) used.add(day.id.slice(4))
  const told = new Set(events.slice(0, detailLimits.events).map(event => event.by).filter(Boolean))
  if (!object.detail.facts.length) for (const field of object.fields) if (field.person && told.has(placeText(object, model.actions, field, row.values[field.key], row.values, locale))) used.add(field.key)
  const whole = measure?.kind === "part" && figured && !locked ? fieldOf("", measure.of) : undefined, wholeText = whole ? cellText(whole, row.values[whole.key], row.values, locale) : ""
  if (wholeText && !object.detail.facts.length) for (const field of object.fields) if (cellText(field, row.values[field.key], row.values, locale) === wholeText) used.add(field.key)
  if (events.length && !object.detail.facts.length) for (const key of object.detail.stamped) used.add(key)
  const copies = new Map<string, GeneratedField>()
  const source = (field: GeneratedField): FactSource | null => {
    const raw = row.values[field.key], icon = fieldIcon(field, object.detail.icons), base = { key: field.key, label: field.label, linkType: "", linkId: "", tone: "", ltr: false, icon }
    if (row.revealable?.includes(field.key)) return field.revealable ? { ...base, text: "", kind: "protected", icon: "lock" } : null
    const link = linkOf(object, field.key), target = link && typed(link.target), page = link ? pageOf(model, link.target) : ""
    if (link && target && page && typeof raw === "string" && raw) {
      const there = held(link.target).find(item => item.id === raw), text = there ? titleOf(target, there) : raw, face = there && faceOf(target, there, text)
      const copy = object.fields.find(other => other !== field && row.values[other.key] === text)
      if (copy) copies.set(copy.key, field)
      return { ...base, label: object.links.filter(other => other.target === link.target).length > 1 ? link.label : target.label, text, kind: "record", linkType: page, linkId: raw, icon: face?.icon ?? iconOf(model, target), ...face ? { face: face.face } : {} }
    }
    const named = object.links.find(other => other.name + "_code" === field.key), home = named && typed(named.target)
    const there = home && typeof raw === "string" && raw ? held(home.type).find(item => item.id === raw || home.key.length === 1 && item.values[home.key[0]!] === raw) : undefined
    if (home && there && pageOf(model, home.type)) return { ...base, text: titleOf(home, there, locale), kind: "record", linkType: pageOf(model, home.type), linkId: there.id, icon: iconOf(model, home) }
    const text = placeText(object, model.actions, field, raw, row.values, locale)
    if (!text || coded(text)) return null
    const kind = inner(field.type).kind
    return { ...base, text, kind: field.person ? "person" : "text", ...field.person ? { face: String(raw) } : {}, tone: toneNames[field.tones[String(raw)] ?? ""] ?? "", ltr: ["int", "decimal", "date", "instant", "quantity"].includes(kind) && /^en(-|$)/i.test(locale) || ["int", "decimal"].includes(kind) }
  }
  const reads = readsOf(object, next)
  const first = object.fields.filter(field => linkOf(object, field.key)).map(field => field.key), late = daysLate(object, row) ?? 0
  const choose = (skip: ReadonlySet<string>) => chosenFacts(object, row, [...late > 0 ? [object.detail.late!.done] : [], ...first, ...trend ? [trend.field] : [], ...reads], skip, titleOf(object, row), source)
  const fresh = choose(used), facts = fresh.length ? fresh : choose(drawnKeys)
  const incoming = linesOf(model, object, row, held, today, locale)
  const visual: DetailVisual = locked ? "locked" : figured ? shown.visual : dates.ready ? "dates" : incoming.lines.count ? "" : steps.length ? "steps" : ""
  const onward = onwardOf(model, object, row, held, context)
  const acts: { kind: DetailTurn; step: string } = turn.kind === "mine" || turn.kind === "decide" || !onward.length ? turn : { kind: "mine", step: onward[0]!.label }
  const last = state && settled && !acts.kind && !followed(model, object) ? events.find(event => event.to === state && event.by) : undefined
  const outcome = last ? stateWord(object, state) + (/^en(-|$)/i.test(locale) ? " by " : " · ") + last.by : ""
  const face = faceOf(object, row, titleOf(object, row, locale))
  return { icon: face?.icon ?? (goodsOf(object, row) || iconOf(model, object)), initials: face?.initials ?? "", face: face?.face ?? "", kind: object.type.endsWith(".Record") && object.label === "Record" || !unnamed(object, row.id) && row.id.toLowerCase().startsWith(object.label.toLowerCase()) ? "" : object.label, turn: acts.kind || (outcome ? "told" : settled && object.path && visual !== "dates" ? "done" : ""), step: outcome || acts.step, lead: leadText, leadLabel: lead?.label ?? "", leadField: lead?.key ?? "", figureField: figured && !locked ? figureField(object, measure) : "",
    ...figured && !locked ? shown : detailFigure(undefined, label, read, () => null), visual, secrets: pair, steps: visual === "steps" || !settled ? steps : [],
    dates,
    lines: incoming.lines,
    facts: [...incoming.trend ? [incoming.trend] : [], ...facts.map(({ key, text, kind, face, ...fact }) => ({ ...fact, id: key, explained: true, value: text, kind, ...kind === "person" ? { icon: "person" } : {}, initials: kind === "person" || ["person", "company"].includes(fact.icon) && kind === "record" ? recordInitials(text) : "", face: face ?? "",
      ...changeOf(trend?.field === key ? trend : null), late: key === object.detail.late?.done ? late : 0 }))].sort((a, b) => Number(b.notable || b.late > 0) - Number(a.notable || a.late > 0)).slice(0, detailLimits.facts),
    others: incoming.lines.count ? noLines : othersOf(model, object, row, own, held, today, locale),
    events: detailEvents(object.path && !object.path.starts.includes(state) && !events.some(event => event.to === state) ? [] : events, Date.parse(context.clock?.asOf ?? new Date().toISOString()), locale), onward }
}

function joinedRows(object: GeneratedObject, row: CellRow, held: (type: string) => readonly CellRow[]) {
  const seen = new Set<string>()
  return object.traces.flatMap(trace => {
    if (seen.has(trace.type) || !trace.join.length) return []
    seen.add(trace.type)
    return held(trace.type).filter(item => trace.join.every(({ own, other }) => row.values[own] && item.values[other] === row.values[own])).map(item => ({ type: trace.type, item }))
  })
}

function onwardOf(model: MemberModel, object: GeneratedObject, row: CellRow, held: (type: string) => readonly CellRow[], context: WorkContext): DetailOnward[] {
  const points = entryPoints(model)
  return joinedRows(object, row, held).flatMap(({ type, item }) => {
    const target = model.objects.find(entry => entry.type === type)!, page = pageOf(model, type)
    return !page ? [] : model.actions.filter(action => {
      const far = action.bindings.find(binding => binding.mode !== "produce" && binding.objectType === type), near = action.bindings.find(binding => binding.mode !== "produce" && binding.objectType === object.type)
      return !!far && points.some(point => point.action === action.id && point.object === type && point.scope === "record")
        && action.needs.some(need => need.binding === far.name && need.property === statusKey(target) && !need.not)
        && fits(action, { [far.name]: item.values, ...near ? { [near.name]: row.values } : {} })
        && barred(action, target, item, context) === null
    }).map(action => ({ id: action.id, label: action.label, page, record: item.id }))
  }).slice(0, detailLimits.primary)
}

const stageOf = (object: GeneratedObject, row: CellRow) => object.path ? String(row.values[object.path.property] ?? "") : ""
const finished = (object: GeneratedObject, state: string) => roundOf(object.path, state) === "resting" || !!object.lifecycle?.terminal.includes(state)
const movesOn = (object: GeneratedObject, row: CellRow) => !!object.path?.moves.some(move => move.from === stageOf(object, row))

const incomingOf = (model: MemberModel, object: GeneratedObject) => object.path || measureOf(object) ? [] : model.objects.flatMap(from =>
  from.type === object.type || from.domain !== object.domain || !pageOf(model, from.type) || object.traces.some(trace => trace.type === from.type) ? []
    : from.links.filter(link => link.target === object.type).slice(0, 1).map(link => ({ from, link: link.name })))

const noLines: DetailLines = { label: "", page: "", count: 0, open: -1, next: "", late: 0, ended: 0, items: [], more: [] }

const changeOf = (trend: DetailTrend | null) => {
  const { data, rise, from, notable } = trend ?? noTrend
  return { trend: data, rise, from, notable, late: 0 }
}

const isOpen = (object: GeneratedObject, row: CellRow, today: string) => movesOn(object, row) || days(object, row, "", "en").some(date => date.at > today)
const openLines = (model: MemberModel, object: GeneratedObject, row: CellRow, held: (type: string) => readonly CellRow[], today: string) => incomingOf(model, object).filter(({ from }) => from.path)
  .reduce((sum, { from, link }) => sum + held(from.type).filter(item => linkedIds(item, link).includes(row.id) && isOpen(from, item, today)).length, 0)
const idle = (model: MemberModel, object: GeneratedObject, field: GeneratedField | undefined, row: CellRow) => !!field && !!incomingOf(model, object).length && /^-?0+(\.0+)?$/.test(String(row.values[field.key] ?? ""))

function lineOf(model: MemberModel, from: GeneratedObject, item: CellRow, today: string, locale: string): DetailLine {
  const money = money_(from), status = statusKey(from)
  const state = stateOf(from, item), dates = days(from, item, item.id, locale).sort((a, b) => a.at < b.at ? -1 : a.at > b.at ? 1 : 0)
  const ahead = dates.filter(date => date.at > today)
  const told = ahead.length ? ahead.slice(0, 1) : dates.slice(-2), late = daysLate(from, item) ?? 0
  return { id: item.id, title: titleOf(from, item), code: [titleOf(from, item), item.values[from.title]].includes(item.id) || unnamed(from, item.id) ? "" : item.id, status: status && state ? stateWord(from, state) : "", tone: toneOf(model, from, state),
    note: (late > 0 ? told.filter(date => date.id === item.id + ":" + from.detail.late!.done) : told).map(date => date.label + " " + date.shown).join(" · "), late, amount: money ? cellText(money, item.values[money.key], item.values, locale) : "" }
}

function othersOf(model: MemberModel, object: GeneratedObject, row: CellRow, own: readonly CellRow[], held: (type: string) => readonly CellRow[], today: string, locale: string): DetailLines {
  if (!object.path) return noLines
  const dated = object.dated[0] ?? "", day = (item: CellRow) => String(item.values[dated] ?? "")
  for (const link of object.links) {
    const id = linkedIds(row, link.name)[0], target = model.objects.find(item => item.type === link.target), there = id && target ? held(link.target).find(item => item.id === id) : undefined
    if (!target || !there || !pageOf(model, link.target)) continue
    const rows = own.filter(item => item.id !== row.id && linkedIds(item, link.name)[0] === id)
      .sort((a, b) => Number(isOpen(object, b, today)) - Number(isOpen(object, a, today)) || (day(a) < day(b) ? 1 : day(a) > day(b) ? -1 : a.id < b.id ? -1 : 1))
    if (rows.length) return { ...noLines, label: object.plural + " · " + titleOf(target, there), page: pageOf(model, object.type), count: rows.length, items: rows.slice(0, detailLimits.others).map(item => lineOf(model, object, item, today, locale)),
      more: rows.slice(detailLimits.others, detailLimits.others + detailLimits.more).map(item => lineOf(model, object, item, today, locale)) }
  }
  return noLines
}

function linesOf(model: MemberModel, object: GeneratedObject, row: CellRow, held: (type: string) => readonly CellRow[], today: string, locale: string): { lines: DetailLines; trend: DetailFact | null } {
  const found = incomingOf(model, object).map(({ from, link }) => ({ from, rows: held(from.type).filter(item => linkedIds(item, link).includes(row.id)) })).find(item => item.rows.length)
  if (!found) return { lines: noLines, trend: null }
  const { from } = found, dated = from.dated[0] ?? from.fields.find(field => field.type.kind === "date" && !field.marking)?.key ?? "", day = (item: CellRow) => String(item.values[dated] ?? "")
  const open = (item: CellRow) => isOpen(from, item, today)
  const rows = [...found.rows].sort((a, b) => Number(open(b)) - Number(open(a)) || (day(a) < day(b) ? 1 : day(a) > day(b) ? -1 : a.id < b.id ? -1 : 1))
  const items = rows.slice(0, detailLimits.lines + detailLimits.more).map(item => lineOf(model, from, item, today, locale))
  const next = found.rows.flatMap(item => days(from, item, item.id, locale)).filter(date => date.at > today).sort((a, b) => a.at < b.at ? -1 : 1)[0]
  const ended = found.rows.map(item => ({ days: daysLate(from, item), at: String(item.values[from.detail.late?.done ?? ""] ?? "") })).filter((item): item is { days: number; at: string } => item.days !== null).sort((a, b) => a.at < b.at ? 1 : -1).slice(0, detailLimits.lines)
  const by = from.detail.trend?.by, newest = [...found.rows].sort((a, b) => day(a) < day(b) ? 1 : -1)[0]!
  const same = !!by && new Set(found.rows.map(item => item.values[by])).size === 1
  const trend = same ? detailTrend(from, newest, found.rows, (item, field) => currencyIn(field, item.values), locale) : null
  const field = from.fields.find(item => item.key === trend?.field)
  return { lines: { label: from.plural, page: pageOf(model, from.type), count: rows.length, open: from.path ? rows.filter(open).length : -1, next: next ? next.label + " " + next.shown : "", late: ended.filter(item => item.days > 0).length, ended: ended.length, items: items.slice(0, detailLimits.lines), more: items.slice(detailLimits.lines) },
    trend: trend && field ? { id: from.type + ":" + field.key, explained: false, label: field.label, value: cellText(field, newest.values[field.key], newest.values, locale), icon: fieldIcon(field, from.detail.icons), initials: "", face: "", kind: "text", tone: "", ltr: true, linkType: "", linkId: "", ...changeOf(trend) } : null }
}

const days = (object: GeneratedObject | undefined, row: CellRow, id: string, locale: string) => (object?.fields ?? []).flatMap(field => {
  const at = row.values[field.key]
  return inner(field.type).kind === "date" && !field.marking && !field.technical && typeof at === "string" && at ? [{ id: id + ":" + field.key, label: field.label, at, shown: localDate(at, locale) }] : []
})
const awaited = (object: GeneratedObject | undefined, row: CellRow, id: string, locale: string) => days(object, row, id, locale).filter(day => !object?.detail.stamped.includes(day.id.slice(id.length + 1)))

function spanOf(object: GeneratedObject, row: CellRow, locale: string) {
  const period = periodOf(object), held = period ? days(object, row, "own", locale) : []
  const start = held.find(day => day.id === "own:" + period!.start), end = held.find(day => day.id === "own:" + period!.end)
  return start && end && start.at <= end.at ? { start, end } : undefined
}

function demand(label: string, kind: string, locale: string) {
  const [verb = "", ...rest] = label.split(" "), own = kind.toLowerCase(), thing = rest.join(" ").toLowerCase()
  if (!/^en(-|$)/i.test(locale)) return label
  const asked = /^[A-Z][a-z]/.test(verb) ? verb.toLowerCase() : verb
  return asked + " " + (!thing || own === thing || own.startsWith(thing + " ") || own.endsWith(" " + thing) ? "this " + own : rest.join(" "))
}

function deadlines(typed: Typed, object: GeneratedObject, row: CellRow, held: (type: string) => readonly CellRow[], locale: string) {
  const own = awaited(object, row, "own", locale), known = new Set(own.map(day => day.at))
  return own.concat(joinedRows(object, row, held).flatMap(({ type, item }) => {
    const target = typed(type)
    return !target?.path || target.path.starts.includes(stageOf(target, item)) || movesOn(target, item) ? awaited(target, item, type + ":" + item.id, locale).map(day => ({ ...day, label: target!.label + " · " + day.label })) : []
  }).filter(day => !known.has(day.at)))
}

type Rows = ReadonlyMap<string, readonly CellRow[]>
export function approves(object: GeneratedObject, action: GeneratedAction) {
  const own = action.bindings.find(binding => binding.mode !== "produce" && binding.objectType === object.type)
  return !!own && [...action.separation, ...action.apart.map(place => place.property)].some(property => object.fields.some(field => field.key === property)) &&
    (!!transitionFor(object, action)?.from.length || action.needs.some(need => need.binding === own.name && !need.other))
}

export type OfferScope = { lookup: Lookup; rows: Rows; people: Readonly<Record<string, readonly { id: string; name: string }[]>>; currencies: readonly WorkFieldOption[]; context: Pick<WorkContext, "clock" | "locale" | "actor" | "roles"> }

export function currencyOptions(codes: readonly string[], rows: readonly CellRow[], locale = "en"): WorkFieldOption[] {
  const count = new Map<string, number>()
  for (const row of rows) for (const value of Object.values(row.values)) if (isCurrency(value) && codes.includes(value)) count.set(value, (count.get(value) ?? 0) + 1)
  const names = new Intl.DisplayNames([locale, "en"], { type: "currency" })
  return [...codes].sort((a, b) => (count.get(b) ?? 0) - (count.get(a) ?? 0) || a.localeCompare(b))
    .map(id => ({ id, label: id + " · " + names.of(id), unit: id }))
}

const scalarText = (value: unknown) => typeof value === "string" || typeof value === "number" || typeof value === "boolean" ? String(value) : ""

function choiceOptions(model: MemberModel, action: Pick<GeneratedAction, "input">, input: GeneratedInput, scope: OfferScope): WorkFieldOption[] | undefined {
  const { choice } = input
  if (inputKind(input) === "currency") return scope.currencies.length ? [...scope.currencies] : undefined
  const rows = choice && scope.rows.get(choice.type)
  if (!choice || !rows?.length || inputKind(input) !== "text") return undefined
  if (!choice.unique) return [...new Set(rows.map(row => scalarText(row.values[choice.property])).filter(Boolean))].sort((a, b) => a.localeCompare(b))
    .slice(0, optionLimit).map(id => ({ id, label: id }))
  const target = model.objects.find(item => item.type === choice.type)!
  const filled = action.input.filter(other => other !== input && other.choice?.type === choice.type && !other.choice.unique)
  return rows.filter(row => scalarText(row.values[choice.property])).slice(0, optionLimit).map(row => {
    const id = scalarText(row.values[choice.property]), title = titleOf(target, row)
    return { id, label: title === id ? id : title + " · " + id, fills: filled.map(other => ({ key: other.key, value: scalarText(row.values[other.choice!.property]) })) }
  })
}

function usedBefore(object: GeneratedObject, input: GeneratedInput, scope: OfferScope): WorkFieldOption[] | undefined {
  const field = object.fields.find(item => item.key === input.key)
  if (inputKind(input) !== "text" || input.person || input.supply || !field || field.marking || field.person || object.keys.flat().includes(field.key)) return undefined
  const values = (scope.rows.get(object.type) ?? []).map(row => scalarText(row.values[field.key])).filter(Boolean)
  const distinct = [...new Set(values)]
  return distinct.length > 1 && distinct.length * 2 <= values.length && distinct.length <= optionLimit
    ? distinct.sort((a, b) => a.localeCompare(b)).map(id => ({ id, label: id })) : undefined
}

const numbered = (model: MemberModel, binding: GeneratedBinding) => binding.mode === "produce" && !!model.objects.find(item => item.type === binding.objectType)?.numbered
const sentIds = (model: MemberModel, action: GeneratedAction) => action.bindings.filter(binding => !numbered(model, binding)).map(binding => binding.name)

const columnRank = (column: WorkColumn, chosen: boolean) => column.left ? 5 : chosen || /^(sku|item|product)/.test(column.key) ? 0 : { text: 1, enum: 1, bool: 1, date: 2, int: 3 }[column.kind as "text"] ?? 4

function rowColumns(model: MemberModel, input: GeneratedInput, scope: OfferScope): WorkColumn[] {
  const shape = rowType(input.type), object = model.objects.find(item => item.type === input.rows?.type)
  return Object.entries(shape?.members ?? {}).filter(([key]) => !input.rows || !Object.hasOwn(input.rows.same, key)).map(([key, type]): WorkColumn => {
    const field = object?.fields.find(item => item.key === key), worked = input.rows?.worked[key], choice = input.rows?.choices[key], kind = inner(type).kind
    const base = { key, label: shape!.single ? input.label : field?.label ?? humanize(key), type, person: "" as const, values: field?.values ?? {}, from: null, supply: "" as const, entry: "", follow: null, money: null, choice: choice ? { ...choice, unique: true } : null, guarded: false }
    const known = object && !choice ? usedBefore(object, base, scope) : undefined
    const picked = kind === "enum" ? enumOf(type).map(id => ({ id, label: base.values[id] ?? humanize(id) }))
      : choice ? choiceOptions(model, { input: [base] }, base, scope) : kind === "currency" ? [...scope.currencies] : known
    return { key, label: base.label, kind: kind as WorkColumn["kind"], required: true, code: known ? "known" : "", type: JSON.stringify(type), money: !!field?.money, left: worked?.left ?? "", right: worked?.right ?? "",
      options: (picked ?? []).map(({ id, label }) => ({ id, label })) }
  }).sort((a, b) => columnRank(a, !!input.rows?.choices[a.key]) - columnRank(b, !!input.rows?.choices[b.key]))
}

const enumOf = (type: CoreType) => { const own = inner(type); return own.kind === "enum" ? own.values : [] }

const tracedRows = 2000

function priorCell(column: WorkColumn, value: unknown) {
  const text = scalarText(value).replace(/[\t\n]+/g, " ")
  return text && column.kind === "decimal" ? String(readValue(JSON.parse(column.type) as IrType, text, column.label)) : text
}

async function ownLines(object: GeneratedObject, row: CellRow, scope: OfferScope, commits: Commits, held: readonly CellRow[]): Promise<CellRow[] | undefined> {
  const { input, total } = object.lines!, rows = input.rows!
  let lines = held.filter(item => linkedIds(item, rows.link).includes(row.id))
  if (!lines.length) {
    if (!total || held.length > tracedRows) return undefined
    const touching = async (type: string, items: readonly CellRow[], among: ReadonlySet<number>) => {
      const at = await inLanes(items, async item => (await commits(type, item)).some(commit => among.has(commit)))
      return items.filter((_, index) => at[index])
    }
    lines = await touching(rows.type, held, new Set(await commits(object.type, row)))
    const stated = row.values[total.property]
    if (stated === null) return undefined
    if (stated === undefined || lines.some(item => !Object.hasOwn(item.values, rows.summed))) {
      const others = (scope.rows.get(object.type) ?? []).filter(item => item.id !== row.id)
      if (!lines.length || others.length > tracedRows) return undefined
      if ((await touching(object.type, others, new Set((await inLanes(lines, item => commits(rows.type, item))).flat()))).length) return undefined
    } else if (rowsTotal(lines.map(item => item.values) as JsonValue, rows.summed, total.type) !== rowsTotal([{ [rows.summed]: String(stated) }], rows.summed, total.type)) return undefined
  }
  return [...lines].sort((a, b) => Number(a.values.position ?? 0) - Number(b.values.position ?? 0))
}

async function itemView(model: MemberModel, object: GeneratedObject, row: CellRow, scope: OfferScope, commits: Commits, held: readonly CellRow[]): Promise<ItemView> {
  const { input, total, shared } = object.lines!, columns = shared ? rowColumns(model, input, scope) : []
  const field = total ? object.fields.find(item => item.key === total.property) : undefined, currency = field?.money && !field.money.via ? row.values[field.money.currency] : undefined
  const empty = { label: model.objects.find(item => item.type === input.rows!.type)?.plural ?? input.label, columns: shownColumns(columns, input.rows!.summed), lines: [], total: "", totalLabel: field?.label ?? "", changed: false }
  if (!shared) return { ...empty, state: "unshared" }
  const lines = await ownLines(object, row, scope, commits, held)
  if (!lines) return { ...empty, state: "failed" }
  const unit = isCurrency(currency) ? currency : "", stated = field && row.values[field.key]
  const open = !!stated && lines.every(item => Object.hasOwn(item.values, input.rows!.summed))
  return { ...empty, state: "ready", lines: shownLines(columns, lines, unit), total: open ? amountIn(String(stated), unit) : "" }
}

async function rowsBefore(columns: readonly WorkColumn[], object: GeneratedObject, row: CellRow, scope: OfferScope, commits: Commits) {
  const lines = await ownLines(object, row, scope, commits, scope.rows.get(object.lines!.input.rows!.type) ?? [])
  if (!lines) return undefined
  const entered = columns.filter(column => !column.left)
  if (lines.some(item => entered.some(column => !Object.hasOwn(item.values, column.key)))) return undefined
  return lines.map(item => entered.map(column => priorCell(column, item.values[column.key])).join("\t")).join("\n")
}

async function inLanes<T, R>(items: readonly T[], run: (item: T) => Promise<R>) {
  const done: R[] = []
  let next = 0
  await Promise.all(Array.from({ length: 8 }, async () => { for (let at = next++; at < items.length; at = next++) done[at] = await run(items[at]!) }))
  return done
}

function inputRank(action: GeneratedAction, input: GeneratedInput) {
  if (input.choice?.unique) return 0
  if (action.input.some(other => other.money?.input === input.key)) return 2
  if (input.choice) return 1
  if (input.money) return 3
  return { enum: 4, bool: 4, date: 5, instant: 5, text: 6 }[inputKind(input) as "enum"] ?? 7
}

function orderedInputs(action: GeneratedAction) {
  return action.input.map((input, at) => ({ input, at, rank: inputRank(action, input) })).sort((a, b) => a.rank - b.rank || a.at - b.at).map(item => item.input)
}

const routine = new Set(["id", "code", "label", "reference", "revision", "created_by", "updated_by", "updated_at"])

const slug = (binding: string) => binding.toLowerCase().replace(/[^a-z0-9]+/g, "-").slice(0, 60)

const markedInput = (model: MemberModel, action: GeneratedAction, input: GeneratedInput) => {
  const marked = (type: string | undefined, property: string) => !!model.objects.find(object => object.type === type)?.fields.find(field => field.key === property)?.marking
  return (!!input.from && marked(input.from.type, input.from.property)) || action.bindings.some(binding => marked(binding.objectType, input.key)) ||
    action.saved.some(item => item.input === input.key && marked(action.bindings.find(binding => binding.name === item.binding)?.objectType, item.property))
}

const startsOf = (model: MemberModel, type: string, from: string, roles: readonly string[]): Omit<FieldStart, "key">[] =>
  entryPoints(model).filter(point => point.object === type && point.scope === "list" && point.action !== from).flatMap(point => {
    const start = model.actions.find(action => action.id === point.action)!
    const own = start.bindings.filter(binding => binding.mode !== "produce")
    return own.length && own.every(binding => vouches(start, binding.name)) && start.roles.some(role => roles.includes(role)) ? [{ page: point.page, step: offerId(start), label: start.label }] : []
  }).slice(0, 1)

export function actionOffer(model: MemberModel, object: GeneratedObject, declared: GeneratedAction, row: CellRow | undefined, scope: OfferScope): Offer {
  const { lookup, people } = scope
  const own = row ? declared.bindings.find(binding => binding.mode !== "produce" && binding.objectType === object.type) : undefined
  const labelOf = (binding: GeneratedBinding) => binding.label ?? model.objects.find(item => item.type === binding.objectType)?.label ?? humanize(binding.name)
  const automatic = (input: GeneratedInput) => !!input.supply && input.supply !== "source" &&
    !(input.follow && input.follow.binding === own?.name && blank(row!.values[input.follow.property]))
  const action: GeneratedAction = { ...declared, input: declared.input.map(input => {
    const source = input.money?.input ? declared.input.find(other => other.key === input.money!.input) : undefined
    return source?.supply === "exact" && source.follow && automatic(source)
      ? { ...input, money: { input: "", binding: source.follow.binding, property: source.follow.property } } : input
  }) }
  const held = (binding: string, answers: Readonly<Record<string, string>>) => binding === own?.name ? row!.values
    : lookup.get(action.bindings.find(item => item.name === binding)?.objectType ?? "")?.find(option => option.id === answers[refKey(binding)])?.values
  const auto = action.input.filter(automatic)
  const fixedCurrency = (input: GeneratedInput) => input.money?.code ?? (input.money && !input.money.input && input.money.binding === own?.name ? row!.values[input.money.property] : undefined)
  const currencyFor = (input: GeneratedInput, answers: Readonly<Record<string, string>>) => {
    if (!input.money) return undefined
    const code = input.money.code ?? (input.money.input ? answers[input.money.input]?.trim().toUpperCase() : held(input.money.binding, answers)?.[input.money.property])
    return isCurrency(code) && (!scope.currencies.length || scope.currencies.some(option => option.id === code)) ? code : undefined
  }
  const fields: WorkFormField[] = [], listed = action.input.filter(input => input.rows)
  const bound = action.bindings.filter(binding => binding !== own && binding.mode !== "produce")
  const settled: Record<string, Readonly<Record<string, unknown>>> = own ? { [own.name]: row!.values } : {}
  const fitting = (binding: GeneratedBinding) => (lookup.get(binding.objectType) ?? []).filter(option => fits(action, { ...settled, [binding.name]: option.values }) && owned(action, binding.name, option.values, scope.context.actor))
  const named = action.bindings.flatMap(binding => {
    const type = binding.mode === "produce" ? model.objects.find(item => item.type === binding.objectType) : undefined
    const part = type?.key.length === 1 && action.parts.find(item => item.binding === binding.name && item.property === type.key[0])
    const follow = part && auto.find(input => input.key === part.input)?.follow
    return type && follow ? [{ ...follow, held: new Set((scope.rows.get(type.type) ?? []).map(item => item.values[type.key[0]!])) }] : []
  })
  const usableFor = (binding: GeneratedBinding) => fitting(binding).filter(option => !named.some(item => item.binding === binding.name && !blank(option.values[item.property]) && item.held.has(option.values[item.property])))
  if (row) for (let round = 0; round < bound.length; round++) for (const binding of bound) {
    const left = settled[binding.name] ? [] : usableFor(binding)
    if (left.length === 1) settled[binding.name] = left[0]!.values
  }
  const tied = (binding: GeneratedBinding) => !!own && action.needs.some(need => !need.not && need.other && (need.binding === binding.name && need.other.binding === own.name || need.binding === own.name && need.other.binding === binding.name))
  for (const binding of action.bindings) {
    if (binding === own || binding.mode === "produce") continue
    const priced = action.input.find(input => input.money?.binding === binding.name)?.money?.property
    const usable = usableFor(binding), refused = usable.length ? "" : action.mine.find(place => place.binding === binding.name)?.refusal
    const why = refused ? action.refusals.find(item => item.code === refused || item.code.endsWith("." + refused) || refused.endsWith("." + item.code))?.message : ""
    const spent = !usable.length && fitting(binding).length > 0
    fields.push({ ...referenceField(refKey(binding.name), labelOf(binding), usable.map(({ id, label, values }) =>
      ({ id, label, ...priced && isCurrency(values[priced]) ? { unit: values[priced] } : {} })), usable.length === 1 ? usable[0]!.id : ""), ...why ? { hint: why } : {},
      ...usable.length === 1 && (tied(binding) || action.mine.some(place => place.binding === binding.name)) ? { code: "own" } : spent ? { code: "none-left" } : usable.every(({ id }) => coded(id)) || [opaque, byName].some(told => told(model.objects.find(item => item.type === binding.objectType))) ? { code: "opaque" } : {} })
  }
  const adds = bound.filter(binding => !vouches(action, binding.name) && !tied(binding)).flatMap(binding =>
    startsOf(model, binding.objectType, action.id, scope.context.roles).map(start => ({ key: refKey(binding.name), ...start })))
  for (const input of orderedInputs(action)) {
    if (auto.includes(input)) continue
    if (rowType(input.type)) {
      const columns = rowColumns(model, input, scope), total = action.input.find(other => other.supply === "total" && other.key === input.rows?.total), fixed = total && fixedCurrency(total)
      fields.push({ key: input.key, label: input.label, kind: "rows", required: input.type.kind !== "option", value: "", columns, ...row ? { code: "replaces" } : {}, most: rowType(input.type)!.most,
        ...total ? { summed: input.rows!.summed, detail: total.label } : {}, ...isCurrency(fixed) ? { unit: fixed } : total?.money ? { unitFrom: total.money.input || refKey(total.money.binding) } : {} })
      continue
    }
    const prior = row && !(input.type.kind === "text" && /(^|_)reason$/.test(input.key)) && Object.hasOwn(row.values, input.key) && object.fields.some(f => f.key === input.key &&
      JSON.stringify(inner(f.type)) === JSON.stringify(inner(input.type))) ? row.values[input.key] : undefined
    const required = input.type.kind !== "option", kept = scalarText(prior)
    const members = memberOptions(people, input)
    const picked = members ?? choiceOptions(model, action, input, scope) ?? usedBefore(object, input, scope)
    if (picked) {
      const known = !members && inputKind(input) === "text"
      fields.push({ ...referenceField(input.key, input.label, picked, known || picked.some(option => option.id === kept) ? kept : ""), required,
        ...members ? { code: members.length ? "person" : "no-person" } : known ? { code: "known" } : inputKind(input) === "currency" ? { code: "currency" } : {} })
      continue
    }
    if (input.supply === "source") {
      fields.push({ key: input.key, label: input.label, kind: "text", required, value: "", code: "source" })
      continue
    }
    const type = inner(input.type), fixed = fixedCurrency(input)
    const minor = input.money && type.kind === "int"
    const field = formField(input.key, input.type, { label: input.label, ...input.person ? { code: "account" } : {},
      ...type.kind === "enum" ? { choices: type.values.map(id => ({ id, label: input.values[id] ?? humanize(id), ...isCurrency(id) ? { unit: id } : {} })) } : {},
      ...kept ? { value: minor ? majorUnits(kept, String(fixed)) : kept } : {} })
    fields.push(!input.money ? field : { ...field, kind: "money", ...isCurrency(fixed) ? { unit: fixed } : { unitFrom: input.money.input || refKey(input.money.binding) } })
  }
  if (row) for (const field of fields) {
    const kept = action.saved.find(item => item.binding === own?.name && item.input === field.key)
    const from = kept && object.fields.find(item => item.key === kept.property)
    if (from && inner(from.type).kind !== "bool") field.now = cellText(from, row.values[from.key], asTyped(row.values), scope.context.locale)
  }
  for (const field of fields) if (action.input.some(input => input.key === field.key && markedInput(model, action, input))) field.guarded = true
  for (const field of fields) if (field.required && !field.value && field.options?.length === 1 && field.code !== "known") field.value = field.options[0]!.id
  for (const field of fields) if (action.input.some(input => input.key === field.key && input.guarded)) field.guarded = true
  const transition = transitionFor(object, action)
  const produced = action.bindings.filter(b => b.mode === "produce" && b.objectType !== stepLog(model, object)?.type).map(labelOf)
  const step = action.moves.find(item => item.binding === own?.name), move = transition ? undefined : step
  const consumed = action.bindings.filter(b => b.mode === "consume" && !(b.name === own?.name && row && step)).map(labelOf)
  const outcomes: WorkOutcome[] = [
    ...transition && row ? [{ kind: "moves" as const, value: stateWord(object, transition.to), detail: "" }] : [],
    ...move ? [{ kind: "moves" as const, value: object.fields.find(field => field.key === move.property)?.values[move.to] ?? stageLabel(move.to), detail: "" }] : [],
    ...produced.length ? [{ kind: "records" as const, value: phrase(produced, scope.context.locale), detail: "" }] : [],
    ...consumed.length ? [{ kind: "uses" as const, value: phrase(consumed, scope.context.locale, "the"), detail: "" }] : [],
    ...action.timers.map(timer => ({ kind: "starts" as const, value: humanize(timer.id), detail: timer.daily ? "day-start" : wait(timer.after) })),
  ]
  if (!outcomes.length) outcomes.push({ kind: row ? "updates" : "change", value: "", detail: "" })
  const barred = row ? returnBarred(model, object, action, row, scope.context.actor) : ""
  if (barred) outcomes.push({ kind: "return", value: barred, detail: "" })

  const typed = (inputs: readonly GeneratedInput[], answers: Readonly<Record<string, string>>) => formInput(inputs.map(input => {
    const members = memberOptions(people, input) ?? (inputKind(input) === "currency" && scope.currencies.length ? scope.currencies : undefined), currency = currencyFor(input, answers)
    if (input.supply === "source" && !auto.includes(input) && input.type.kind !== "option") throw fieldError("enter", input.label, "source")
    if (input.money && !currency && answers[input.key]) {
      const from = action.input.find(other => other.key === input.money!.input)
      const binding = action.bindings.find(item => item.name === input.money!.binding)
      if (from || (binding && binding !== own)) throw fieldError("choose", from?.label ?? labelOf(binding!))
    }
    if (rowType(input.type)) return { key: input.key, type: input.type, label: input.label, read: (raw: string, label: string) => {
      const fixed = Object.fromEntries(Object.entries(input.rows?.same ?? {}).map(([key, tie]) => {
        const value = scalarText("input" in tie ? answers[tie.input] : held(tie.binding, answers)?.[tie.property]).trim()
        if (!value) throw fieldError("choose", "input" in tie ? action.input.find(other => other.key === tie.input)?.label ?? humanize(tie.input) : labelOf(action.bindings.find(item => item.name === tie.binding)!))
        return [key, value]
      }))
      return readRows(rowColumns(model, input, scope), raw, label, rowType(input.type)!.most, fixed, rowType(input.type)!.single)
    } }
    return { key: input.key, type: input.type, label: input.label, ...members ? { options: members } : {}, ...currency && inputKind(input) === "int" ? { currency } : {} }
  }), answers)
  const entered = action.input.filter(input => !auto.includes(input))
  const checkRefs = (answers: Readonly<Record<string, string>>) => {
    for (const binding of action.bindings) if (binding !== own && binding.mode !== "produce" && !held(binding.name, answers)) throw fieldError("choose", labelOf(binding))
  }
  const keyFor = async (binding: string, except: string, answers: Readonly<Record<string, string>>, input: Readonly<Record<string, unknown>>, attempt: string) => {
    const target = model.objects.find(item => item.type === action.bindings.find(b => b.name === binding)?.objectType)
    const valueOf = (part: KeyPart) => part.from ? held(part.from.binding, answers)?.[part.from.property] : part.input === except ? undefined : input[part.input]
    const parts = (target?.keys ?? []).map(keys => keys.map(key => action.parts.find(part => part.binding === binding && part.property === key)))
      .filter(keys => keys.every(part => part && !blank(valueOf(part)))).map(keys => keys.map(part => String(valueOf(part!))))
    return slug(binding) + "-" + (await digest(parts[0] ?? [action.id, row?.id ?? "", attempt])).slice(0, 40)
  }
  const typedKeys = (answers: Readonly<Record<string, string>>, input: Command["input"]): TypedKey[] => action.bindings.filter(binding => binding.mode === "produce").flatMap(binding =>
    (model.objects.find(item => item.type === binding.objectType)?.keys ?? []).flatMap(keys => {
      const parts = keys.map(key => action.parts.find(part => part.binding === binding.name && part.property === key))
      const where = parts.flatMap(part => {
        const value = part && (part.from ? held(part.from.binding, answers)?.[part.from.property] : input[part.input])
        return part && (typeof value === "string" && value.trim() || typeof value === "number") ? [{ property: part.property, value }] : []
      })
      const field = entered.findLast(item => ["text", "int"].includes(inner(item.type).kind) && !item.person && !item.choice && parts.some(part => part?.input === item.key))
      return field && where.length === keys.length ? [{ type: binding.objectType, field: field.key, where }] : []
    }))
  const supply = async (answers: Record<string, string>, attempt: string) => {
    checkRefs(answers)
    const input: Record<string, unknown> = typed(entered, answers)
    const found: Record<string, string> = {}
    const put = (key: string, value: unknown) => { found[key] = String(value); input[key] = value }
    for (const item of auto) {
      const base = item.follow && held(item.follow.binding, answers)?.[item.follow.property]
      const type = inner(item.type)
      if (item.supply === "exact") {
        if (blank(base) || typeof base === "object") throw fieldError("choose", labelOf(action.bindings.find(b => b.name === item.follow!.binding)!))
        put(item.key, base)
      } else if (item.supply === "total") {
        const from = action.input.find(other => other.rows?.total === item.key)!
        put(item.key, workedOut(() => readValue(type, String(rowsTotal(input[from.key] as JsonValue, from.rows!.summed, item.type)), item.label)))
      } else if (item.supply === "entry") put(item.key, item.entry)
      else if (item.supply === "now") put(item.key, scope.context.clock?.asOf ?? new Date().toISOString())
      else if (item.supply === "version") put(item.key, Math.max(typeof base === "number" ? base + (item.follow!.above ? 1 : 0) : 0, type.kind === "int" ? Number(type.lo ?? 1) : 1))
    }
    for (const item of auto) if (item.supply === "identity") {
      const part = action.parts.find(entry => entry.input === item.key)
      put(item.key, await keyFor(part?.binding ?? action.bindings[0]!.name, item.key, answers, input, attempt))
    }
    const facts = Object.entries(input).sort(([a], [b]) => a < b ? -1 : 1)
    for (const item of auto) if (item.supply === "digest") put(item.key, await digest([action.id, facts]))
    return found
  }
  const shownMoney = (input: GeneratedInput, answers: Readonly<Record<string, string>>) => {
    const currency = currencyFor(input, answers), value = answers[input.key]
    if (!currency || !value) return ""
    const minor = formInput([{ key: input.key, type: { kind: "int" }, label: input.label, currency }], answers)[input.key]
    return typeof minor === "number" ? money(minor, currency) : ""
  }
  const shownValue = (input: GeneratedInput, answers: Readonly<Record<string, string>>, value: unknown) => {
    const kind = inputKind(input)
    if (blank(value)) return ""
    if (rowType(input.type)) {
      const total = action.input.find(other => other.key === input.rows?.total)
      return rowLines(rowColumns(model, input, scope), answers[input.key] ?? "", total && currencyFor(total, answers) || "")
    }
    if (input.money && auto.includes(input) && typeof value === "number" && currencyFor(input, answers)) return money(value, currencyFor(input, answers)!)
    if (input.money) return shownMoney(input, answers)
    return kind === "date" ? localDate(String(value), scope.context.locale) : kind === "instant" ? localInstant(String(value), scope.context.locale) : kind === "int" || kind === "decimal" ? formatNumber(String(value)) : input.supply === "entry" ? input.values[String(value)] ?? humanize(String(value)) : ""
  }
  const amountText = (input: GeneratedInput, value: bigint | string, answers: Readonly<Record<string, string>>) => {
    const currency = currencyFor(input, answers), minor = !currency ? undefined : typeof value === "string" ? minorUnits(value, currency) : value
    return !input.money ? formatNumber(String(value)) : minor === undefined ? "" : money(minor, currency!)
  }
  const apart = (text: string) => text && scope.context.locale?.startsWith("ar") && !/^[\u2066\u2067]/.test(text) ? "\u2068" + text + "\u2069" : text
  const limit = (code: string, answers: Readonly<Record<string, string>>, input: Command["input"]): FoundLimit | undefined => {
    const written = !!action.refusals.find(item => item.code === code)?.message
    const changed = action.input.filter(item => row && Object.hasOwn(row.values, item.key) && row.values[item.key] !== input[item.key]).map(item => item.key)
    const preferred = [...changed, ...action.input.filter(item => !item.money).map(item => item.key)]
    const range = (key: string) => {
      const type = action.input.find(item => item.key === key)?.type
      if (type?.kind === "decimal") {
        const scale = type.scale, edge = (value: unknown, open: bigint) => { const own = exactOf(value); return own && own.scale <= scale ? own.steps * 10n ** BigInt(scale - own.scale) : open }
        return { lo: edge(type.lo, -(10n ** 18n)), hi: edge(type.hi, 10n ** 18n), scale }
      }
      return type?.kind === "int" ? { lo: BigInt(type.lo ?? Number.MIN_SAFE_INTEGER), hi: BigInt(type.hi ?? Number.MAX_SAFE_INTEGER) } : undefined
    }
    for (const rule of action.limits) {
      const broken = rule.code === code ? brokenLimit(rule, input, binding => held(binding, answers), preferred, range) : null
      if (!broken) continue
      const place = rule.held && "binding" in rule.value ? { type: action.bindings.find(item => item.name === (rule.value as { binding: string }).binding)?.objectType, property: rule.value.property } : rule.field
      const target = place && model.objects.find(item => item.type === place.type)
      const field = target?.fields.find(item => item.key === place!.property)
      const own = "input" in rule.value ? action.input.find(item => item.key === (rule.value as { input: string }).input) : undefined
      const values = { ...row?.values, ...input }
      const show = (value: bigint | string) => typeof value === "string" && /^\d{4}-\d\d-\d\d$/.test(value) ? localDate(value, scope.context.locale) : own ? amountText(own, value, answers)
        : field && (!field.money || currencyIn(field, values)) ? cellText(field, String(value), asTyped(values), scope.context.locale) : ""
      const name = own?.label ?? field?.label ?? "", value = show(broken.value), bound = show(broken.bound)
      if (!name || !value || !bound) continue
      if (rule.held) {
        const way = step && model.actions.find(item => item.id !== action.id && item.moves.some(other => other.property === step.property && other.from === step.from && other.to !== step.to && item.bindings.some(binding => binding.name === other.binding && binding.objectType === object.type)))
        return { kind: broken.kind + "-held", name, value: apart(value), bound: apart(bound), field: way?.label ?? "", pass: "", own: false, written }
      }
      const other = broken.pass && action.input.find(item => item.key === broken.pass!.input)
      const pass = other ? amountText(other, broken.pass!.value, answers) : ""
      return { kind: broken.kind + (pass ? broken.pass!.most ? "-most" : "-least" : ""), name, value: apart(value), bound: apart(bound), field: pass ? other!.label : "", pass: apart(pass), own: !!own, written }
    }
    return undefined
  }
  const fixes = (code: string, answers: Readonly<Record<string, string>>, input: Command["input"]) => {
    const broken = action.limits.find(rule => rule.code === code && brokenLimit(rule, input, binding => held(binding, answers), [], () => undefined))
    const used = broken ? [...leaves(broken.value), ...leaves(broken.bound)] : undefined
    const read = used ? [{ inputs: used.flatMap(leaf => "input" in leaf ? [leaf.input] : []), bindings: used.flatMap(leaf => "binding" in leaf ? [leaf.binding] : []) }] : (action.reads ?? []).filter(rule => rule.code === code)
    const keys = new Set(read.flatMap(rule => [...rule.bindings.map(refKey), ...rule.inputs.map(key => {
      const copied = auto.find(item => item.key === key)
      return copied ? copied.follow ? refKey(copied.follow.binding) : "" : key
    })]))
    return [...new Set(fields.filter(field => keys.has(field.key) && field.code !== "source" && !(field.options && field.options.length < 2)).map(field => field.label))]
  }
  const changes = (input: Command["input"]) => {
    const found: ChangeText[] = [], calculated: string[] = [], seen = new Set<string>()
    if (row) for (const item of action.saved) {
      const field = item.binding === own?.name ? object.fields.find(entry => entry.key === item.property) : undefined
      if (!field || field.technical || routine.has(field.key) || (item.input && seen.has(item.input))) continue
      if (item.input) seen.add(item.input)
      if (item.calculated) { calculated.push(field.label); continue }
      const values = { ...row.values, ...input }, next = item.input ? input[item.input] : item.value
      const word = (value: unknown, all: Record<string, unknown>) => field.key === object.lifecycle?.property ? stateWord(object, String(value ?? "")) : placeText(object, model.actions, field, value, all, scope.context.locale)
      const before = word(row.values[field.key], row.values), after = word(next, values)
      if (before !== after) found.push({ key: item.input, label: field.label, before: apart(before), after: apart(after) })
    }
    return { changes: found, calculated }
  }
  const lines = row && !listed.length ? object.lines : undefined
  const itemised = !!lines && auto.some(input => input.supply === "exact" && input.follow?.binding === own?.name && lines.markers.includes(input.follow!.property))
  const machine = (input: GeneratedInput) => ["version", "digest"].includes(input.supply) || input.supply === "exact" &&
    !!model.objects.find(item => item.type === declared.bindings.find(binding => binding.name === input.follow!.binding)?.objectType)?.counters.includes(input.follow!.property)
  const made = row ? undefined : action.bindings.filter(binding => binding.mode === "produce").find(binding => homeOf(model, binding.objectType))
  const landing = made && { page: homeOf(model, made.objectType), binding: made.name }
  const writes = (made ?? own)?.name
  const told = (answers: Readonly<Record<string, string>>, input: Command["input"]) => {
    const target = made ? model.objects.find(entry => entry.type === made.objectType)! : object
    const written = made ? action.input.flatMap(item => item.from?.type === target.type && input[item.key] !== undefined ? [[item.from.property, input[item.key]]] : []) : []
    const values: Record<string, unknown> = { ...row?.values, ...Object.fromEntries(written) }
    const paid = action.input.find(item => item.money && !markedInput(model, action, item)), main = money_(target), own = main?.marking ? undefined : main
    const worked = !!own && (paid?.from?.type === target.type && paid.from.property !== own.key || action.saved.some(entry => entry.binding === writes && entry.property === own.key && entry.calculated))
    const amount = worked ? "" : paid ? shownMoney(paid, answers) || shownValue(paid, answers, input[paid.key]) : own ? cellText(own, values[own.key], values, scope.context.locale) : ""
    const title = made || !row ? cellText(target.fields.find(field => field.key === target.title), values[target.title], values, scope.context.locale) : titleOf(target, row)
    const chosen = action.input.find(item => item.choice?.unique && item.from?.type === target.type)?.from?.property
    const named = target.fields.find(field => field.key === chosen && field.key !== target.title && scalarText(values[field.key])) ?? target.fields.find(field => (byName(target) ? /(_ref|reference|number)$/ : /(_ref|_code|reference|number)$/).test(field.key) && inner(field.type).kind !== "enum" && field.key !== target.title && !field.technical && !field.marking && scalarText(values[field.key]) && !coded(scalarText(values[field.key])))
    const reference = row && row.values[target.title] === row.id ? "" : row && !unnamed(target, row.id) ? row.id : named ? scalarText(values[named.key]) : ""
    return [amount, reference === title ? "" : reference, title]
  }
  const produces = action.bindings.find(binding => binding.mode === "produce")?.name
  return {
    action: action.id, id: offerId(action), label: action.label, consequence: "", outcomes, fields, limit, fixes, ...row ? { changes } : {},
    ...(row ? !transition && !action.moves.some(move => move.binding === own?.name && !move.back) && !settles(object, action) && !approves(object, action) && action.id !== object.primary : !!object.primary && object.primary !== action.id) ? { optional: true } : {},
    ...object.primary === action.id ? { primary: true } : {},
    effects: action.effects, effectSummary: action.effectSummary,
    command: () => { throw Error("Enter the action fields") },
    ...!row && action.bindings.some(binding => numbered(model, binding)) ? { numbered: true } : {},
    ...own && !action.writes.includes(own.name) ? { elsewhere: true } : {},
    ...produces ? { typedKeys } : {},
    ...landing ? { lands: landing } : {}, ...produces ? { fresh: produces } : {}, told,
    ...adds.length ? { adds } : {},
    ...itemised ? { items: { type: lines!.input.rows!.type, view: (commits, rows) => itemView(model, object, row!, scope, commits, rows ?? scope.rows.get(lines!.input.rows!.type) ?? []) } } : {},
    ...row && listed.length ? { recall: async (commits: Commits) => Object.fromEntries(await Promise.all(listed.map(async input =>
      [input.key, object.lines?.input.rows!.type === input.rows!.type ? await rowsBefore(rowColumns(model, input, scope), object, row, scope, commits) : undefined]))) } : {},
    ...auto.length ? { supply } : {},
    review: answers => {
      const input = typed(action.input.map(item => auto.includes(item) ? { ...item, money: null } : item), answers)
      const show = (item: GeneratedInput) => signedText(shownValue(item, answers, input[item.key]), scope.context.locale ?? "en")
      return { checked: entered.flatMap(item => show(item) ? [{ key: item.key, value: show(item) }] : []),
        filled: auto.map(item => ({ key: item.key, label: item.label, shown: show(item) || answers[item.key]!, value: answers[item.key]!, stated: item.supply === "entry", silent: machine(item) })) }
    },
    commandFields: async (answers, attempt) => {
      checkRefs(answers)
      const input = typed(action.input.map(item => auto.includes(item) ? { ...item, money: null } : item), answers)
      const ids: Record<string, string> = {}
      for (const binding of action.bindings) {
        if (numbered(model, binding)) continue
        if (binding === own) { ids[binding.name] = row!.id; continue }
        if (binding.mode !== "produce") { ids[binding.name] = answers[refKey(binding.name)]!; continue }
        const target = model.objects.find(item => item.type === binding.objectType)
        const named = target?.key.length === 1 && action.input.some(item => item.key === target.key[0]) ? input[target.key[0]!] : undefined
        const id = named === undefined ? await keyFor(binding.name, "", answers, input, attempt) : String(named).trim()
        if (!/^[A-Za-z0-9][A-Za-z0-9._:-]{0,119}$/.test(id)) throw fieldError("enter", "", "reference")
        ids[binding.name] = id
      }
      return { action: action.id, ids, input: input as Command["input"] }
    },
  }
}

function fits(action: GeneratedAction, held: Readonly<Record<string, Readonly<Record<string, unknown>>>>) {
  return action.needs.every(({ binding, property, other, value, not, any }) => {
    const left = held[binding]?.[property], right = other ? held[other.binding]?.[other.property] : value
    if (any) return left === undefined || any.includes(String(left))
    return left === undefined || right === undefined || (left === right) !== not
  })
}

function opening(action: GeneratedAction, binding: string, values: Readonly<Record<string, unknown>>, context: WorkContext) {
  const today = businessDay(action.timezone, new Date(context.clock?.asOf ?? Date.now()))
  return action.opens.reduce((latest, place) => {
    const day = place.binding === binding ? values[place.property] : ""
    const first = typeof day !== "string" || !/^\d{4}-\d{2}-\d{2}$/.test(day) ? "" : place.after ? new Date(Date.parse(day) + 86_400_000).toISOString().slice(0, 10) : day
    return first > today && first > latest ? first : latest
  }, "")
}

const samePerson = (value: unknown, actor: string) => value === actor || value === actor.replace(/^user:/, "")

const owned = (action: GeneratedAction, binding: string, values: Readonly<Record<string, unknown>>, actor: string) =>
  action.mine.every(place => place.binding !== binding || values[place.property] === undefined || samePerson(values[place.property], actor))

function barred(action: GeneratedAction, object: GeneratedObject, row: CellRow, context: WorkContext): string | null {
  const own = action.bindings.find(binding => binding.mode !== "produce" && binding.objectType === object.type), mine = (property: string) => samePerson(row.values[property], context.actor)
  const places = action.apart.filter(place => place.binding === own?.name && mine(place.property))
  if (!places.length && !action.separation.some(mine)) return null
  return places.flatMap(place => action.refusals.find(refusal => place.code && refusal.code === place.code)?.message || [])[0] ?? ""
}

type Dated = { start: string; end: string; action: GeneratedAction | null; startKey: string; endKey: string }

function datedOf(object: GeneratedObject, actions: readonly GeneratedAction[]): Dated | null {
  const period = periodOf(object)
  const plain = object.fields.filter(field => !field.marking && !field.technical && !object.detail.stamped.includes(field.key))
  const days = plain.filter(field => inner(field.type).kind === "date"), places = days.length ? days : plain.filter(field => inner(field.type).kind === "instant")
  const asks = (action: GeneratedAction, property: string) => action.input.find(input => inner(input.type).kind === "date" && input.from?.type === object.type && input.from.property === property)?.key ?? ""
  const changing = actions.filter(action => action.bindings.some(binding => binding.mode !== "produce" && binding.objectType === object.type))
  const start = period?.start ?? (places.findLast(field => changing.some(action => asks(action, field.key))) ?? places.at(-1))?.key
  if (!start) return null
  const end = period?.end ?? "", action = changing.find(action => asks(action, start) && (!end || asks(action, end))) ?? changing.find(action => asks(action, start)) ?? null
  return { start, end, action, startKey: action ? asks(action, start) : "", endKey: action && end ? asks(action, end) : "" }
}

function whenOf(dated: Dated, object: GeneratedObject, row: CellRow, offers: readonly Offer[], context: WorkContext): RecordDates {
  const text = (key: string) => key && typeof row.values[key] === "string" ? row.values[key] : ""
  const { action } = dated, offer = action && offers.find(offer => offer.action === action.id)
  return { start: text(dated.start), end: text(dated.end), change: !action ? null : { step: offerId(action), startKey: dated.startKey, endKey: dated.endKey,
    available: !!offer, reason: offer ? "" : refusedMove(barred(action, object, row, context)) } }
}

const todayOf = (context: WorkContext) => localDayOf(context.clock?.asOf ?? new Date().toISOString())

function listText(field: GeneratedField | undefined, row: CellRow, value: unknown, today: string, locale?: string) {
  return field && inner(field.type).kind === "date" && typeof value === "string" && value.slice(0, 5) === today.slice(0, 5) ? localShortDate(value, locale) : cellText(field, value, row.values, locale)
}

function asideOf(object: GeneratedObject, row: CellRow, amount: string | undefined, today: string, locale?: string) {
  const status = statusKey(object)
  for (const key of object.columns.filter(name => !arabicKeys(object).includes(name))) {
    const field = object.fields.find(entry => entry.key === key)
    const text = [object.title, status, amount, ...byName(object) ? [object.key[0]] : []].includes(key) ? "" : listText(field, row, row.values[key], today, locale)
    if (text && !field?.money && (!field || inner(field.type).kind !== "bool") && text !== row.id && !coded(text)) return text
  }
  return ""
}

function apartRank(object: GeneratedObject, field: GeneratedField) {
  const kind = inner(field.type).kind
  return linkOf(object, field.key) ? 4 : field.person ? 2 : kind === "text" ? 3 : ["enum", "date", "instant", "bool"].includes(kind) ? 2 : ["int", "decimal", "quantity"].includes(kind) ? 1 : 0
}

export function toldApart(object: GeneratedObject, items: readonly WorkItem[], rows: readonly CellRow[], known: ReadonlyMap<string, readonly CellRow[]>, typed: (type: string) => GeneratedObject | undefined, today: string, locale = "en"): WorkItem[] {
  const held = new Map(rows.map(row => [row.id, row])), alike = new Map<string, WorkItem[]>()
  for (const entry of items) { const same = JSON.stringify([entry.title, entry.status, entry.amount]); alike.set(same, [...alike.get(same) ?? [], entry]) }
  const groups = [...alike.values()].filter(group => group.length > 1)
  if (!groups.length) return [...items]
  const lead = money_(object)?.key, skip = new Set([object.title, statusKey(object), lead, ...object.detail.stamped])
  const facts = object.fields.filter(field => !field.marking && !field.technical && !skip.has(field.key) && apartRank(object, field)).map((field, at) => {
    const target = linkOf(object, field.key), told = new Map<string, string>()
    for (const group of groups) for (const { id, title } of group) {
      const row = held.get(id), raw = row?.values[field.key]
      if (!row || blank(raw)) continue
      const there = target && known.get(target.target)?.find(other => other.id === raw), own = target && typed(target.target)
      const text = target ? there && own ? titleOf(own, there) : "" : listText(field, row, raw, today, locale)
      if (!text || text.length > 40 || text === id || text === title || coded(text)) continue
      told.set(id, ["text", "enum"].includes(inner(field.type).kind) || field.person || target ? text : field.label + " " + text)
    }
    const split = groups.reduce((sum, group) => sum + new Set(group.map(({ id }) => told.get(id) ?? "")).size - 1, 0)
    return { told, split, order: [-apartRank(object, field), object.columns.includes(field.key) ? 0 : 1, -split, at] }
  }).filter(fact => fact.split)
  const best = facts.sort((a, b) => a.order.map((value, at) => value - b.order[at]!).find(Boolean) ?? 0)[0]
  return !best ? [...items] : items.map(entry => best.told.has(entry.id) ? { ...entry, apart: best.told.get(entry.id)! } : entry)
}

function turnOf(object: GeneratedObject, actions: readonly GeneratedAction[], state: string, tasks: readonly Offer[], told: boolean, later: string): { kind: DetailTurn; step: string } {
  if (roundOf(object.path, state) === "resting") return { kind: "done", step: "" }
  if (!tasks.length && later) return { kind: "later", step: later }
  if (!tasks.length) {
    const outcomes = outcomesOf(object), path = object.path
    const others = !!path && !finished(object, state) && path.moves.some(move => move.from === state && movesForward(path, outcomes, state, move.to))
    return { kind: told || others ? "other" : "", step: "" }
  }
  const choice = tasks.some(offer => actions.some(action => action.id === offer.action && (settles(object, action) || tasks.length > 1 && approves(object, action))))
  return { kind: choice || tasks.length > 1 && !!object.path && !object.path.starts.includes(state) ? "decide" : "mine", step: (tasks.find(offer => offer.primary) ?? tasks[0]!).label }
}

const goodsKeys = new Set(["product", "product_name", "item", "item_name"])

function goodsOf(object: GeneratedObject, row: CellRow) {
  const field = object.fields.find(entry => goodsKeys.has(entry.key) && !entry.marking), value = field ? row.values[field.key] : ""
  return typeof value === "string" && value && field && !linkOf(object, field.key) ? goodsIcon(value) : ""
}

const endsOnly = (action: GeneratedAction) => !action.input.length && !action.separation.length && !action.apart.length &&
  action.bindings.every(binding => binding.mode !== "produce") && action.saved.length === 1

function outcomesOf(object: GeneratedObject): Record<string, string> {
  const tones = object.fields.find(field => field.key === statusKey(object))?.tones ?? {}
  return { ...Object.fromEntries(Object.entries(tones).flatMap(([state, tone]) => tone === "critical" ? [[state, "cancelled"]] : [])), ...object.lifecycle?.endings }
}

function advances(object: GeneratedObject, action: GeneratedAction, state: string): boolean {
  const outcomes = outcomesOf(object), path = object.path
  if (outcomes[state] || object.lifecycle?.terminal.includes(state) || !approves(object, action) && finished(object, state)) return false
  const own = action.bindings.find(binding => binding.mode !== "produce" && binding.objectType === object.type)?.name
  const fixed = transitionFor(object, action)?.to, targets = [...action.moves.filter(move => move.binding === own && move.property === statusKey(object) && move.from === state).map(move => move.to), ...fixed ? [fixed] : []]
  const standing = object.standing.includes(state), settled = standing && !!path && roundOf(path, state) === "resting"
  const aimed = action.saved.flatMap(item => item.binding === own && item.property === statusKey(object) && typeof item.value === "string" ? [item.value] : [])
  if (!targets.length && path && aimed.length && roundOf(path, state) && aimed.every(to => !onMainPath(path, to))) return false
  if (setAside(object, state)) return false
  if (!targets.length || !path) return !standing && targets.every(to => outcomes[to] !== "cancelled")
  if (!goalTold(outcomes) && standing && endsOnly(action)) return false
  return targets.some(to => outcomes[to] !== "cancelled" && (!settled && approves(object, action) && onMainPath(path, to) || movesForward(path, outcomes, state, to)))
}

function item(model: MemberModel, given: GeneratedObject, row: CellRow, actions: GeneratedAction[], lookup: Lookup,
  context: WorkContext, people: People, shared: Pick<OfferScope, "rows" | "currencies"> & { own: readonly CellRow[]; veiled: boolean; dated: Dated | null }): WorkItem {
  const object = worded(given, row)
  const state = stateOf(object, row)
  const offers: Offer[] = []
  const waiting: { action: GeneratedAction; why: string }[] = [], later: string[] = []
  for (const action of actions) {
    const transition = transitionFor(object, action)
    if (transition && transition.from.length && !transition.from.includes(state)) continue
    const own = action.bindings.find(binding => binding.mode !== "produce" && binding.objectType === object.type)
    if (own && !(fits(action, { [own.name]: row.values }) && owned(action, own.name, row.values, context.actor))) continue
    const why = barred(action, object, row, context)
    if (why !== null) {
      waiting.push({ action, why })
      continue
    }
    const first = own ? opening(action, own.name, row.values, context) : ""
    if (first) {
      if (advances(object, action, state)) later.push(first)
      continue
    }
    const offer = actionOffer(model, object, action, row, { ...shared, lookup, people: people[action.id] ?? {}, context })
    offers.push(offer)
  }
  const open = offers.filter(offer => !offer.optional)
  const forward = open.filter(offer => advances(object, actions.find(action => action.id === offer.action)!, state))
  for (const offer of open) if (!forward.includes(offer)) {
    delete offer.primary
    if (!forward.length) offer.optional = true
  }
  const tasks = forward.length ? open : []
  if (forward.length && !forward.some(offer => offer.primary)) {
    const onward = walked(object.path, state), to = onward[onward.indexOf(state) + 1]
    const ahead = forward.filter(offer => actions.some(action => action.id === offer.action && (transitionFor(object, action)?.to === to || action.moves.some(move => move.to === to && action.bindings.some(binding => binding.name === move.binding && binding.objectType === object.type)))))
    if (to && ahead.length === 1) ahead[0]!.primary = true
    else if (forward.length === 1) forward[0]!.primary = true
  }
  const told = waiting.find(item => advances(object, item.action, state)) ?? (tasks.length || roundOf(object.path, state) === "resting" ? undefined : waiting[0])
  const attention = forward.length > 0
  const amountField = money_(object)
  const amount = amountField && !idle(model, object, amountField, row) ? cellText(amountField, row.values[amountField.key], row.values, context.locale) : "", worth = worthOf(amountField, row.values)
  const facts: Fact[] = object.fields.filter(field => field.key !== object.title && !arabicKeys(object).includes(field.key)).map(field => ({
    id: field.key, label: field.label, ...field.technical ? { technical: true } : {},
    value: row.revealable?.includes(field.key) ? "Protected" : field.marking && !(field.key in row.values) ? "Not shared with you"
      : placeText(object, model.actions, field, row.values[field.key], row.values, context.locale) || "—",
  }))
  const reveals = (row.revealable ?? []).flatMap(property => {
    const field = object.fields.find(item => item.key === property)
    return field?.revealable ? [{ label: "Reveal " + field.label.toLowerCase(), subject: field.label, objectType: object.type, id: row.id, version: row.version, property }] : []
  })
  const rowsOf = (type: string) => type === object.type ? shared.own : shared.rows.get(type) ?? []
  for (const { spot, held, field, open } of secretsOf(model, object, row, rowsOf)) if (open && spot.type !== object.type)
    reveals.push({ label: "Reveal " + field.label.toLowerCase(), subject: field.label, objectType: spot.type, id: held.id, version: held.version, property: spot.property })
  const lifecycle = lifecycleOf(model, object, row, state, actions, offers, context)
  const steps = stepped(model, object, row, context.locale)
  const headed = new Set([...arabicKeys(object), ...retold(object), ...steps.steps ? ["revision"] : [], ...state ? [statusKey(object)] : [], ...amount ? [amountField!.key] : [],
    ...byName(object) ? [] : object.fields.filter(field => row.values[field.key] === row.id && !field.technical).map(field => field.key)])
  return {
    id: row.id, version: row.version, title: titleOf(object, row, context.locale), amount, amountLabel: amount ? amountField!.label : "", ...worth ? { worth } : {}, coded: shared.veiled || row.values[object.title] === row.id, code: [...byName(object) ? [object.key[0]!] : [], ...arabicOf(object).flatMap(pair => pair.key === object.title ? [pair.key, pair.arabic] : [])].map(key => scalarText(row.values[key])).join(" "),
    status: state ? stateWord(object, state) : "", tone: toneOf(model, object, state), owner: "",
    reason: tasks.length ? tasks.map(offer => offer.label).join(" · ") : "", ...told ? { waiting: demand(told.action.label, object.label, context.locale ?? "en"), waitingWhy: told.why } : {}, ...!tasks.length && later.length ? { later: localDate(later.sort()[0]!, context.locale) } : {},
    attention, open: openLines(model, object, row, rowsOf, todayOf(context)), contributions: state ? { ["state:" + state]: "" } : {}, facts, reveals,
    groups: groupsOf(model, object, row, lookup, headed, context.locale), ...lifecycle ? { lifecycle: { ...lifecycle, transitions: lifecycle.transitions.filter(move => !told || move.id !== offerId(told.action)) } } : {}, related: relatedOf(model, object, row, lookup),
    lane: state, moves: lifecycle?.transitions ?? [], aside: asideOf(object, row, amountField?.key, todayOf(context), context.locale), icon: goodsOf(object, row) || iconOf(model, object), ...faceOf(object, row, titleOf(object, row, context.locale)), ...followed(model, object) ? doneBy(object, row) : {},
    ...shared.dated ? { when: whenOf(shared.dated, object, row, offers, context) } : {},
    layers: (history = []) => layersOf(model, object, row, shared.own, actions.find(action => action.id === (tasks.find(offer => offer.primary) ?? tasks[0] ?? offers[0])?.action), turnOf(object, actions, state, tasks, !!told, later.length ? localDate(later.sort()[0]!, context.locale) : ""), state, context, rowsOf, history),
    activity: object.type, stamps: stamped(model, object, row, todayOf(context), context.locale), ...steps, ...amount ? { amountField: amountField!.key } : {}, ...state ? { stateField: object.lifecycle?.property ?? "status" } : {}, guarded: object.fields.some(field => !!field.marking), fieldNames: Object.fromEntries(object.fields.filter(field => !field.technical).map(field => [field.key, field.label])), history: [], offers,
  }
}

const untypable = (action: GeneratedAction) => action.input.some(({ type, rows }) => structured(type) && !(rows ? rowType(type) : rowType(type)?.single))

export function generatedAdapter(model: MemberModel, object: GeneratedObject): WorkAdapter & { bind: (command: Command, scope: WorkScope) => WorkBinding } {
  const points = entryPoints(model).filter(point => point.object === object.type)
  const recordActions = model.actions.filter(action => points.some(p => p.action === action.id && p.scope === "record"))
  const listActions = model.actions.filter(action => points.some(p => p.action === action.id && p.scope === "list"))
  const used = [...recordActions, ...listActions]
  const referenced = [...new Set(used.flatMap(action => action.bindings.filter(b => b.mode !== "produce" && b.objectType !== object.type)
    .map(b => b.objectType)))].filter(type => model.objects.some(entry => entry.type === type))
  const types = [...new Set([...referenced, ...used.flatMap(action => action.input.flatMap(input => [...input.choice ? [input.choice.type] : [], ...input.rows ? [input.rows.type, ...Object.values(input.rows.choices).map(({ type }) => type)] : []])),
    ...object.lines?.shared && recordActions.length ? [object.lines.input.rows!.type, ...Object.values(object.lines.input.rows!.choices).map(({ type }) => type)] : [],
    ...object.fields.flatMap(field => field.money?.via ? [field.money.via.type] : []), ...object.measures.flatMap(measure => measure.kind === "pair" ? [measure.other] : []), ...incomingOf(model, object).map(({ from }) => from.type)])].filter(type => type !== object.type)
  const bindingOf = (action: string, scope: WorkScope): WorkBinding => {
    const generated = used.find(item => item.id === action)
    if (!generated) throw Error("Unknown action or target")
    return { action, scope, after: scope === "record" ? "record" : "queue", roles: generated.roles,
      ids: sentIds(model, generated), inputs: [] }
  }
  return {
    id: generatedPageId(object.type), priced: !!money_(object)?.money, namespace: object.domain, roles: [...new Set(used.flatMap(action => action.roles))],
    reads: referenced, actions: used.map(action => action.id), stepNames: used.map(action => ({ id: offerId(action), label: action.label, done: doneText(action.label, /^\p{Script=Arabic}/u.test(action.label) ? "ar" : "en", object.label) })),
    refusalMessage: code => {
      const refusal = used.flatMap(action => action.refusals).find(item => item.code === code)
      if (!refusal || refusal.message) return refusal?.message
      const rule = code.slice(code.lastIndexOf(".") + 1)
      return rule === "independent_step" ? "A different person must take this step." : fieldLabel(rule) + "."
    },
    bind(command, scope) {
      const binding = bindingOf(command.action, scope)
      if (Object.keys(command.ids).sort().join() !== [...binding.ids].sort().join()) throw Error("The action targets do not match the installed model.")
      return binding
    },
    async load(context) {
      const asking = used.filter(action => action.input.some(input => input.person === "member")).map(async action => [action.id, await context.people?.(action.id)] as const)
      const members = Promise.all(asking)
      members.catch(() => {})
      const [plain, ...rest] = await Promise.all([context.read(object.type), ...types.map(type =>
        referenced.includes(type) && type.startsWith(object.domain + ".") ? context.read(type) : context.read(type).catch((): CellRow[] => []))])
      const typed = (type: string) => model.objects.find(entry => entry.type === type)
      const read = translated(object, named(object, plain, context.names, context.locale), context.locale)
      const others = rest.map((rows, index) => translated(typed(types[index]!), named(typed(types[index]!), rows, context.names, context.locale), context.locale))
      const known = new Map<string, readonly CellRow[]>(types.map((type, index) => [type, others[index]!]))
      known.set(object.type, read)
      const priced = object.fields.flatMap(field => field.money?.via ? [{ ...field.money.via, currency: field.money.currency }] : [])
        .filter((via, at, all) => all.findIndex(other => other.type === via.type && other.currency === via.currency) === at)
        .map(via => ({ ...via, codes: new Map((known.get(via.type) ?? []).map(row => [row.values[via.key], row.values[via.currency]])) }))
      const rows = !priced.length ? read : read.map(row => ({ ...row, values: { ...row.values,
        ...Object.fromEntries(priced.map(via => [via.type + "." + via.currency, via.codes.get(row.values[via.field])])) } }))
      const lookup: Lookup = new Map(referenced.map(type => {
        const target = model.objects.find(item => item.type === type)!
        const offered = known.get(type)!.slice(0, optionLimit), titles = new Map<string, number>()
        for (const row of offered) titles.set(titleOf(target, row, context.locale), (titles.get(titleOf(target, row, context.locale)) ?? 0) + 1)
        return [type, offered.map(row => ({ id: row.id, values: row.values, label: pickLabel(target, row, titles, context.locale ?? "en") }))]
      }))
      lookup.set(object.type, rows.slice(0, optionLimit).map(row => ({ id: row.id, values: row.values, label: titleOf(object, row) })))
      const shared = { rows: known, currencies: currencyOptions(model.currencies, [...known.values()].flat(), context.locale) }
      const byId = new Map(rows.map(row => [row.id, row.values]))
      const people: People = {}
      for (const [id, found] of await members) if (found) people[id] = found
      const dated = datedOf(object, recordActions)
      const veiled = rows.some(row => unnamed(object, row.id))
      const items = rows.map(row => item(model, object, row, recordActions.filter(action => !untypable(action)), lookup, context, people, { ...shared, own: rows, veiled, dated }))
      const sort = object.sort ?? filledSort(object.dated, rows)
      const ongoing = new Set(object.path ? rows.filter(row => isOpen(object, row, todayOf(context))).map(row => row.id) : [])
      items.sort((a, b) => Number(b.attention) - Number(a.attention) || Number(ongoing.has(b.id)) - Number(ongoing.has(a.id)) || (sort
        ? compareValues(byId.get(a.id)![sort.field], byId.get(b.id)![sort.field], sort.descending)
        : a.title.localeCompare(b.title, undefined, { numeric: true })) || a.id.localeCompare(b.id))
      const seen = new Set(rows.map(row => stateOf(object, row)).filter(Boolean)), all = object.lifecycle?.states ?? [...new Set([...declaredStates(object), ...seen])], states = object.lifecycle ? all : all.filter(state => seen.has(state))
      const counted = all.map(state => ({ id: "state:" + state, label: stateWord(object, state),
        value: formatNumber(items.filter(entry => entry.contributions["state:" + state] !== undefined).length) }))
      const metrics = states.length < 2 ? [] : counted.filter(metric => states.some(state => metric.id === "state:" + state))
      const quiet = !object.fields.some(field => field.key === statusKey(object) && !field.marking) ? [] : counted.filter(metric => !metrics.includes(metric))
      const offers = listActions.filter(action => !untypable(action)).map(action => actionOffer(model, object, action, undefined, { ...shared, lookup, people: people[action.id] ?? {}, context }))
      const fields = object.columns.flatMap(key => object.fields.filter(field => field.key === key).map(field => surfaceField(model, object, field)))
      const shown = new Map(items.map(entry => [entry.id, entry]))
      const table = { columns: tableColumns(fields), rows: tableRows(fields, rows.map(row => {
        const { masked, withheld } = hiddenOf(object, row)
        const values = surfaceValues(object, row, model.actions)
        for (const key of masked) values[key] = "Protected"
        for (const key of withheld) values[key] = "Not shared"
        return { id: row.id, values, tone: shown.get(row.id)!.tone, status: shown.get(row.id)!.status }
      }), "", false, statusKey(object), context.locale) }
      return { rows: toldApart(object, items, rows, known, typed, todayOf(context), context.locale), records: plain, metrics, quiet, uses: usesOf(object, recordActions), offers, table, ...emptyList(rows.length > 0, offers.length > 0),
        ...object.lifecycle?.states.length ? { lanes: lifecycleStates(object.lifecycle.states.map(id => ({ id, label: stateWord(object, id) })),
          object.lifecycle.initial[0] ?? "", object.lifecycle.terminal, "") } : {},
        shape: objectShape(object, action => used.some(item => item.id === object.domain + "." + action)) }
    },
  }
}

const blank = (value: unknown) => value === undefined || value === null || value === ""

export function filledSort(dated: readonly string[], rows: readonly { values: Record<string, unknown> }[]) {
  const field = dated.find(key => rows.filter(row => !blank(row.values[key])).length * 2 > rows.length)
  return field ? { field, descending: true } : null
}

function compareValues(a: unknown, b: unknown, descending: boolean) {
  if (blank(a) || blank(b)) return Number(blank(a)) - Number(blank(b))
  return ordered(a, b) * (descending ? -1 : 1)
}

function ordered(a: unknown, b: unknown) {
  if (typeof a === "number" && typeof b === "number") return a - b
  return String(a ?? "").localeCompare(String(b ?? ""), undefined, { numeric: true })
}

const sameWork = (offers: readonly Offer[], action: string) => offers.filter(offer => offer.action === action && !offer.recovery)

function completed(own: readonly Offer[], generated: readonly Offer[], english: boolean): Offer[] {
  const adopted = own.map((offer): Offer => {
    const model = generated.find(item => item.action === offer.action)
    if (!model || offer.recovery || sameWork(own, offer.action).length !== 1) return { ...offer }
    if (offer.field) return { ...model, id: offer.id, primary: offer.primary ?? false, optional: offer.optional ?? false }
    return english ? { ...offer } : { ...offer, label: model.label, consequence: "", ...model.outcomes ? { outcomes: model.outcomes } : {} }
  })
  return [...adopted, ...generated.filter(offer => !sameWork(own, offer.action).length).map(offer => ({ ...offer, primary: false, optional: true }))]
}

const offeredMoves = (moves: readonly RecordTransition[], offers: readonly Offer[]) => moves.flatMap(move => {
  const steps = offers.filter(offer => !offer.recovery && stepId(offer.action) === move.id)
  return steps.length ? steps.map(({ id, label }) => ({ ...move, id, label })) : [move]
})

const laneOf = (row: WorkItem | undefined, offers: readonly Offer[]) => row?.lane === undefined ? {} : { lane: row.lane, moves: offeredMoves(row.moves ?? [], offers), ...row.aside ? { aside: row.aside } : {} }

function sameStatus(lines: readonly TableRow[], rows: readonly WorkItem[]): TableRow[] {
  const known = new Map(rows.map(row => [row.id, row]))
  const order = [...new Set(rows.map(row => row.status))].sort((a, b) => a.localeCompare(b, undefined, { numeric: true }))
  return lines.map(line => {
    const row = known.get(line.id)
    return row ? { ...line, status: row.status, tone: row.tone,
      cells: line.cells.map(cell => cell.status ? { ...cell, value: row.status, rank: order.indexOf(row.status) } : cell) } : line
  })
}

const apartIn = (object: GeneratedObject, items: readonly WorkItem[], extra: WorkList, context: WorkContext) =>
  toldApart(object, items, translated(object, named(object, extra.records ?? [], context.names, context.locale), context.locale), new Map(), () => undefined, todayOf(context), context.locale)

export function completeDesk(model: MemberModel, page: WorkPage, adapter: WorkAdapter): { page: WorkPage; adapter: WorkAdapter } {
  const object = model.objects.find(item => item.type === page.source)
  if (!object) return { page, adapter }
  const generated = generatedAdapter(model, object)
  const bindings = bindingsFor(model, generated, object.type)
  return {
    page: { ...page, bindings: [...page.bindings, ...bindings] },
    adapter: { ...adapter, reads: [...adapter.reads ?? [], ...generated.reads ?? []], actions: [...new Set([...adapter.actions, ...generated.actions])],
      stepNames: [...adapter.stepNames ?? [], ...generated.stepNames ?? []],
      refusalMessage: async (code, language) => await adapter.refusalMessage?.(code, language) ?? await generated.refusalMessage?.(code, language),
      async load(context) {
        const reads = new Map<string, Promise<CellRow[]>>()
        const shared: WorkContext = { ...context, read: type => {
          const held = reads.get(type) ?? context.read(type)
          reads.set(type, held)
          return held
        } }
        const [list, extra] = await Promise.all([adapter.load(shared), generated.load(shared).catch(() => null)])
        if (!extra) return list
        const english = /^en(-|$)/i.test(context.locale ?? "en")
        const bound = (offers: readonly Offer[], scope: WorkScope) => offers.map(offer => ({ ...offer, bind: (command: Command) => generated.bind(command, scope) }))
        const known = new Set(list.rows.map(row => row.id)), rows = new Map(extra.rows.map(row => [row.id, row]))
        return { ...list, ...extra.shape && !list.shape ? { shape: extra.shape } : {}, ...extra.lanes && !list.lanes ? { lanes: extra.lanes } : {}, ...extra.table && !list.table ? { table: { columns: extra.table.columns, rows: sameStatus(extra.table.rows, list.rows) } } : {}, offers: completed(list.offers, bound(extra.offers, "setup"), english),
          rows: apartIn(object, [...list.rows.map(row => {
            const same = rows.get(row.id), offers = completed(row.offers, bound(same?.offers ?? [], "record"), english)
            return { ...row, ...laneOf(same, offers), offers }
          }),
            ...extra.rows.filter(row => !known.has(row.id) && row.offers.length).map(row => ({ ...row, attention: false, contributions: {},
              offers: completed([], bound(row.offers, "record"), english) }))], extra, context) }
      } },
  }
}

const detailKeys = ["layers", "activity", "guarded", "fieldNames", "groups", "related", "coded"] as const

export function detailedDesk(model: MemberModel, page: WorkPage, adapter: WorkAdapter): WorkAdapter {
  const object = model.objects.find(item => item.type === page.source)
  if (!adapter.detailed || !object) return adapter
  const generated = generatedAdapter(model, object)
  return { ...adapter, async load(context) {
    const reads = new Map<string, Promise<CellRow[]>>()
    const { people: _, ...reader } = context
    const shared: WorkContext = { ...reader, read: type => {
      const held = reads.get(type) ?? context.read(type)
      reads.set(type, held)
      return held
    } }
    const [list, extra] = await Promise.all([adapter.load(shared), generated.load(shared).catch(() => null)])
    if (!extra) return list
    const rows = new Map(extra.rows.map(row => [row.id, row]))
    return { ...list, rows: apartIn(object, list.rows.map(row => {
      const same = rows.get(row.id)
      if (!same?.layers) return row
      const detail: Partial<WorkItem> = Object.fromEntries(detailKeys.filter(key => same[key] !== undefined).map(key => [key, same[key]]))
      return { ...row, ...detail, highlights: [], progress: [] }
    }), extra, context) }
  } }
}

function bindingsFor(model: MemberModel, adapter: ReturnType<typeof generatedAdapter>, type: string): WorkBinding[] {
  const points = entryPoints(model)
  return adapter.actions.map(action => adapter.bind({ action, input: {},
    ids: Object.fromEntries(sentIds(model, model.actions.find(item => item.id === action)!).map(name => [name, "x"])) },
    points.find(point => point.action === action && point.object === type)!.scope === "record" ? "record" : "setup"))
}

const icons = ["purchasing", "package", "document", "people", "chart", "calendar", "collections", "review", "timer", "book", "requests", "mapper", "mail", "list", "activity", "history"]
const markedIcons = new WeakMap<MemberModel, Map<string, string>>()

export function iconOf(model: MemberModel, object: GeneratedObject) {
  const known = markedIcons.get(model) ?? distinctIcons(model, shownTypes(model))
  markedIcons.set(model, known)
  return known.get(object.type) || object.icon || object.sign || "document"
}

const shownTypes = (model: MemberModel) => model.domains.flatMap(domain => domain.objects).filter(type => !model.objects.find(object => object.type === type)!.desk)

function distinctIcons(model: MemberModel, types: readonly string[], reserved: readonly string[] = []) {
  const chosen = new Map<string, string>(), used = new Set<string>()
  const place = (type: string, icon: string) => type.slice(0, type.indexOf(".")) + ":" + icon, taken = (type: string, icon: string) => reserved.includes(icon) || used.has(place(type, icon))
  const put = (type: string, icon: string) => { chosen.set(type, icon); used.add(place(type, icon)) }
  const icon = (type: string) => model.objects.find(object => object.type === type)!.icon
  const sorted = [...types].sort()
  for (const type of sorted) if (icon(type)) put(type, icon(type))
  for (const type of sorted) {
    const natural = model.objects.find(object => object.type === type)!.sign
    if (!chosen.has(type) && natural && !taken(type, natural)) put(type, natural)
  }
  for (const type of sorted) if (!chosen.has(type)) {
    const start = [...type].reduce((sum, letter) => (sum * 31 + letter.codePointAt(0)!) % 65521, 7) % icons.length
    const order = [...icons.slice(start), ...icons.slice(0, start)]
    put(type, order.find(name => !taken(type, name)) ?? order[0]!)
  }
  return chosen
}


export function logged(model: MemberModel, type: string) {
  const object = model.objects.find(item => item.type === type)!
  if (object.group) return false
  const steps = model.actions.filter(action => action.bindings.some(binding => binding.objectType === type))
  return object.sign === "history" || steps.length > 0 && steps.every(action => action.bindings.every(binding => binding.objectType !== type || binding.mode === "produce") && action.bindings.some(binding => binding.objectType !== type))
}

export function openFilters(model: MemberModel, type: string): ReadonlySet<string> {
  const object = model.objects.find(item => item.type === type), status = object?.fields.find(field => field.key === statusKey(object))
  const states = !object || !status || status.marking ? [] : object.lifecycle?.states ?? declaredStates(object)
  return new Set(["all", "attention", ...states.map(state => "state:" + state)])
}

function pageParts(model: MemberModel, object: GeneratedObject): { adapter: WorkAdapter; bindings: WorkBinding[]; problem: string } {
  try {
    const adapter = generatedAdapter(model, object)
    return { adapter, bindings: bindingsFor(model, adapter, object.type), problem: "" }
  } catch (cause) {
    const problem = cause instanceof Error ? cause.message : String(cause)
    return { bindings: [], problem, adapter: { id: generatedPageId(object.type), namespace: object.domain, roles: [], reads: [], actions: [],
      load: () => Promise.reject(Error("This page does not fit the published rules: " + problem, { cause })) } }
  }
}

export const shownApps = (model: MemberModel) => [...new Set(generatedPages(model).map(({ app }) => model.apps.find(item => item.id === app.app)?.label ?? app.space))]

export function generatedPages(model: MemberModel, used: readonly string[] = []) {
  const shown = model.domains.flatMap(domain => [...domain.objects.filter(type => !logged(model, type)), ...domain.objects.filter(type => logged(model, type))].map(type => ({ domain, type })))
  markedIcons.set(model, distinctIcons(model, shownTypes(model), used))
  return shown.flatMap(({ domain, type }) => {
    const object = model.objects.find(item => item.type === type)!, accent = object.tint
    if (object.desk) return []
    const { adapter, bindings, problem } = pageParts(model, object)
    const page: WorkPage = { id: adapter.id, title: object.plural, accent, source: type, size: 24, definition,
      bindings }
    const app = { id: adapter.id, title: object.plural, accent, space: object.group || domain.label, app: model.apps.find(app => app.objects.includes(type))?.id ?? domain.id, icon: iconOf(model, object),
      tasks: !model.decisions.some(decision => decision.plan.object === type) && model.actions.some(action => action.bindings.some(binding => binding.mode !== "produce" && binding.objectType === type) &&
        (action.moves.some(move => !move.back) || !!transitionFor(object, action) || object.primary === action.id)),
      initialFilter: object.lifecycle && adapter.actions.length ? "attention" : "all", approves: model.actions.some(action => approves(object, action)) }
    return [{ adapter, page, app, problem }]
  })
}
