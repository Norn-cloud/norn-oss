import { entryPoints, generatedPageId, type CoreType, type GeneratedAction, type GeneratedField, type GeneratedInput, type GeneratedObject, type MemberModel } from "./generated-model.ts"
import { formatDate, formatInstant, formatNumber, humanize } from "./record-model.ts"
import { fieldError, formField, formInput, referenceField } from "./work-form.ts"
import { fieldGroups, lifecycleStates, tableColumns, tableRows, type RecordLifecycle, type RelatedGroup, type SurfaceField,
  type SurfaceLink } from "./record-surface.ts"
import { isCurrency, minorUnits, money, type CellRow, type Command, type Fact, type Offer, type Tone, type WorkAdapter,
  type WorkContext, type WorkFormField, type WorkItem, type WorkOutcome } from "./work-items.ts"
import type { WorkBinding, WorkPage, WorkScope } from "./work-pages.ts"

const accents = ["indigo", "emerald", "amber", "violet"] as const
const definition = "0".repeat(64)
const optionLimit = 200
const inner = (type: CoreType): CoreType => type.kind === "option" ? type.inner : type
const wait = (after: string) => after.replace(/^P(T?)/, "").toLowerCase()

const personName = (value: string) => value.replace(/^user:/, "")
const stateWord = (object: GeneratedObject, state: string) => object.lifecycle?.labels[state] ??
  object.fields.find(field => field.key === (object.lifecycle?.property ?? "status"))?.values[state] ?? humanize(state)

export function cellText(field: GeneratedField | undefined, value: unknown, values: Record<string, unknown>) {
  if (value === undefined || value === null || value === "") return ""
  const type: CoreType = field ? inner(field.type) : { kind: "text" }
  const currency = typeof values.currency === "string" && isCurrency(values.currency) ? values.currency : ""
  if (type.kind === "bool") return value === true ? "Yes" : value === false ? "No" : String(value)
  if ((type.kind === "int" || type.kind === "decimal") && currency && field && /_minor$/.test(field.key)) {
    const minor = typeof value === "number" ? value : minorUnits(value, currency)
    return minor === undefined ? String(value) : money(minor, currency)
  }
  if (type.kind === "int" || type.kind === "decimal") return formatNumber(typeof value === "number" ? value : String(value))
  if (type.kind === "quantity" && value && typeof value === "object") {
    const amount = (value as Record<string, unknown>).amount
    const unit = type.unit?.code ?? ""
    return formatNumber(String(amount)) + (unit ? " " + unit : "")
  }
  if (type.kind === "date" && typeof value === "string") return formatDate(value)
  if (type.kind === "instant" && typeof value === "string") return formatInstant(value)
  if (type.kind === "enum" && typeof value === "string") return field?.values[value] ?? humanize(value)
  if (field?.person && typeof value === "string") return personName(value)
  if (Array.isArray(value)) return value.length === 1 ? "1 item" : value.length + " items"
  if (typeof value === "object") return Object.keys(value as object).length + " values"
  return String(value)
}

function titleOf(object: GeneratedObject, row: CellRow) {
  const keys = object.key.length > 1 && object.key.includes(object.title) ? [object.title, ...object.key.filter(key => key !== object.title)] : [object.title]
  const parts = keys.map(key => cellText(object.fields.find(item => item.key === key), row.values[key], row.values)).filter(Boolean)
  return parts.join(" · ") || row.id
}

function stateOf(object: GeneratedObject, row: CellRow) {
  const property = object.lifecycle?.property ?? (object.fields.some(f => f.key === "status" && inner(f.type).kind === "enum") ? "status" : "")
  const value = property ? row.values[property] : undefined
  return typeof value === "string" ? value : ""
}

function toneOf(object: GeneratedObject, state: string, attention: boolean): Tone {
  if (attention) return "amber"
  const hint = object.fields.find(field => field.key === (object.lifecycle?.property ?? "status"))?.tones[state]
  if (hint === "positive") return "emerald"
  if (hint === "critical") return "rose"
  if (hint === "warning") return "amber"
  if (object.lifecycle?.terminal.includes(state)) return "emerald"
  return state ? "indigo" : "neutral"
}

const toneNames: Record<string, string> = { positive: "emerald", critical: "rose", warning: "amber", info: "indigo" }
const offerId = (action: GeneratedAction) => action.id.replace(/\./g, "-")

function pageOf(model: MemberModel, type: string) {
  const target = model.objects.find(object => object.type === type)
  return target && !target.desk && model.domains.some(domain => domain.objects.includes(type)) ? generatedPageId(type) : ""
}

const linkOf = (object: GeneratedObject, key: string) => object.links.find(link => link.name === key || link.name + "_ref" === key)

function surfaceField(model: MemberModel, object: GeneratedObject, field: GeneratedField): SurfaceField {
  const type = inner(field.type)
  const link = linkOf(object, field.key)
  const kind = link && pageOf(model, link.target) && type.kind === "text" ? "reference"
    : type.kind === "currency" || type.kind === "duration" ? "text"
    : /_minor$/.test(field.key) && (type.kind === "int" || type.kind === "decimal") && object.fields.some(f => f.key === "currency") ? "money"
    : type.kind === "list" || type.kind === "record" || type.kind === "json-ext" ? "json" : type.kind
  return { key: field.key, label: field.label, kind, ...type.kind === "enum" ? { options: type.values.map(id =>
    ({ id, label: field.values[id] ?? humanize(id), ...toneNames[field.tones[id] ?? ""] ? { tone: toneNames[field.tones[id]!] } : {} })) } : {} }
}

function surfaceValues(object: GeneratedObject, row: CellRow) {
  const values: Record<string, unknown> = { ...row.values }
  const currency = typeof row.values.currency === "string" && isCurrency(row.values.currency) ? row.values.currency : ""
  for (const field of object.fields) {
    const raw = row.values[field.key], type = inner(field.type)
    if (field.person && typeof raw === "string") values[field.key] = personName(raw)
    else if (currency && /_minor$/.test(field.key) && typeof raw === "number") values[field.key] = { currency, minor: raw }
    else if (type.kind === "quantity" && raw && typeof raw === "object") values[field.key] = { amount: (raw as Record<string, unknown>).amount, unit: type.unit?.code ?? "" }
  }
  return values
}

const flatLimit = 16

function hiddenOf(object: GeneratedObject, row: CellRow) {
  const masked = row.revealable ?? []
  return { masked, withheld: object.fields.filter(f => f.marking && !(f.key in row.values) && !masked.includes(f.key)).map(f => f.key) }
}

const detailOrder = ["amounts", "dates", "references", "people", "other", "identity"] as const

function groupsOf(model: MemberModel, object: GeneratedObject, row: CellRow, lookup: Lookup, headed: ReadonlySet<string>) {
  const fields = object.fields.filter(field => field.key !== object.title && !headed.has(field.key)).map(field => surfaceField(model, object, field))
  const links: Record<string, SurfaceLink> = {}
  for (const field of fields) {
    const link = field.kind === "reference" ? linkOf(object, field.key) : undefined
    const id = row.values[field.key]
    const label = link && lookup.get(link.target)?.find(option => option.id === id)?.label
    if (link && typeof id === "string") links[field.key] = { type: pageOf(model, link.target), ...label ? { label } : {} }
  }
  const { masked, withheld } = hiddenOf(object, row)
  const groups = fieldGroups(fields, surfaceValues(object, row), masked, withheld, links)
  const place = (code: string) => detailOrder.indexOf(code as typeof detailOrder[number])
  if (fields.length > flatLimit) return groups.map((group, at) => ({ group, at, code: group.code || group.id.replace(/-\d+$/, "") }))
    .sort((a, b) => place(a.code) - place(b.code) || a.at - b.at).map(item => item.group)
  const values = groups.map(group => ({ ...group, code: group.code || group.id.replace(/-\d+$/, "") }))
    .sort((a, b) => place(a.code) - place(b.code)).flatMap(group => group.values)
  return values.length ? [{ id: "details", label: "", code: "", values: [...values.filter(value => value.state !== "empty"), ...values.filter(value => value.state === "empty")] }] : []
}

function relatedOf(model: MemberModel, object: GeneratedObject, row: CellRow, lookup: Lookup): RelatedGroup[] {
  return object.links.flatMap(link => {
    if (object.fields.some(field => linkOf(object, field.key) === link && field.key !== object.title)) return []
    const raw = row.values[link.name] ?? row.values[link.name + "_ref"]
    const ids = (Array.isArray(raw) ? raw : [raw]).flatMap((value): string[] => {
      const id = value && typeof value === "object" ? (value as Record<string, unknown>).id : value
      return typeof id === "string" && id ? [id] : []
    })
    const page = pageOf(model, link.target)
    if (!ids.length || !page) return []
    const target = model.objects.find(item => item.type === link.target)!
    return [{ id: link.name, label: link.label, items: [...new Set(ids)].slice(0, 20).map(id =>
      ({ type: page, id, title: lookup.get(link.target)?.find(option => option.id === id)?.label ?? id, detail: target.label })) }]
  })
}

function lifecycleOf(model: MemberModel, object: GeneratedObject, state: string, actions: GeneratedAction[], offers: Offer[]): RecordLifecycle | undefined {
  const cycle = object.lifecycle
  const offered = actions.filter(action => offers.some(offer => offer.action === action.id))
  const transitions = !cycle || cycle.terminal.includes(state) ? [] : cycle.transitions.filter(t => !t.from.length || t.from.includes(state)).map(t => {
    const action = actions.find(item => transitionFor(object, item) === t)
    const open = !!action && offered.includes(action)
    return { id: action ? offerId(action) : "transition-" + t.action, label: action?.label ?? humanize(t.action), from: stateWord(object, state), to: stateWord(object, t.to),
      available: open, reason: open ? "" : action ? "separation" : "role" }
  })
  const timers = offered.flatMap(action => action.timers.map(timer => ({ id: offerId(action) + "-" + timer.id, label: humanize(timer.id),
    due: action.label, after: wait(timer.after), detail: timer.daily ? "day-start" : "" })))
  const consumers = model.actions.filter(action => action.bindings.some(b => b.mode === "consume" && b.objectType === object.type)).map(action => action.label)
  const claims = object.consumption ? [{ id: "consumption", label: "", mode: "single-use" as const, detail: consumers.join(", ") }] : []
  const states = cycle?.states.length ? lifecycleStates(cycle.states.map(id => ({ id, label: stateWord(object, id) })), cycle.initial[0] ?? "", cycle.terminal, state) : []
  return states.length + transitions.length + timers.length + claims.length ? { states, transitions, timers, claims } : undefined
}

function money_(object: GeneratedObject) {
  const shown = object.fields.filter(field => !field.marking && ["int", "decimal"].includes(inner(field.type).kind))
  return [/^amount(_minor)?$/, /^(total|balance)(_|$)/, /amount|total|balance|price|_minor$/]
    .flatMap(pattern => shown.find(field => pattern.test(field.key)) ?? [])[0]
}

type People = Record<string, Record<string, readonly { id: string; name: string }[]>>
type Lookup = Map<string, { id: string; label: string }[]>

function transitionFor(object: GeneratedObject, action: GeneratedAction) {
  const name = action.id.slice(action.id.indexOf(".") + 1)
  return object.lifecycle?.transitions.find(item => item.action === name)
}

function produceId(action: GeneratedAction, model: MemberModel, binding: string) {
  const target = model.objects.find(object => object.type === action.bindings.find(b => b.name === binding)?.objectType)
  return target && target.key.length === 1 && action.input.some(field => field.key === target.key[0]) ? target.key[0]! : ""
}

const refKey = (binding: string) => "x_ref_" + binding
const newKey = (binding: string) => "x_new_" + binding

const memberOptions = (people: Readonly<Record<string, readonly { id: string; name: string }[]>>, input: GeneratedInput) =>
  input.person === "member" && Object.hasOwn(people, input.key) ? people[input.key]!.map(({ id, name }, _, all) =>
    ({ id, label: all.some(other => other.id !== id && other.name === name) ? name + " · " + personName(id) : name })) : undefined

export function actionOffer(model: MemberModel, object: GeneratedObject, action: GeneratedAction, row: CellRow | undefined,
  lookup: Lookup, people: Readonly<Record<string, readonly { id: string; name: string }[]>> = {}): Offer {
  const own = row ? action.bindings.find(binding => binding.mode !== "produce" && binding.objectType === object.type) : undefined
  const fields: WorkFormField[] = []
  for (const binding of action.bindings) {
    if (binding === own) continue
    const target = model.objects.find(item => item.type === binding.objectType)
    const label = target?.label ?? humanize(binding.name)
    if (binding.mode === "produce") {
      if (!produceId(action, model, binding.name)) fields.push(formField(newKey(binding.name), { kind: "text", maxBytes: 120 }, { label, code: "new-ref" }))
    } else fields.push(referenceField(refKey(binding.name), label, lookup.get(binding.objectType) ?? []))
  }
  for (const input of action.input) {
    const prior = row && Object.hasOwn(row.values, input.key) && object.fields.some(f => f.key === input.key &&
      JSON.stringify(inner(f.type)) === JSON.stringify(inner(input.type))) ? row.values[input.key] : undefined
    const members = memberOptions(people, input)
    if (members) {
      fields.push({ ...referenceField(input.key, input.label, members, members.some(person => person.id === prior) ? String(prior) : ""),
        required: input.type.kind !== "option", code: members.length ? "person" : "no-person" })
      continue
    }
    const options = inner(input.type)
    fields.push(formField(input.key, input.type, { label: input.label, ...input.person ? { code: "account" }
      : options.kind === "int" && /_minor$/.test(input.key) ? { code: "minor" } : {},
      ...options.kind === "enum" ? { choices: options.values.map(id => ({ id, label: input.values[id] ?? humanize(id) })) } : {},
      ...(prior === undefined || prior === null || typeof prior === "object" ? {} : { value: String(prior) }) }))
  }
  const transition = transitionFor(object, action)
  const consumed = action.bindings.filter(b => b.mode === "consume").map(b => model.objects.find(o => o.type === b.objectType)?.label ?? b.name)
  const produced = action.bindings.filter(b => b.mode === "produce").map(b => model.objects.find(o => o.type === b.objectType)?.label ?? b.name)
  const outcomes: WorkOutcome[] = [
    ...transition && row ? [{ kind: "moves" as const, value: stateWord(object, transition.to), detail: "" }] : [],
    ...produced.length ? [{ kind: "records" as const, value: produced.join(", "), detail: "" }] : [],
    ...consumed.length ? [{ kind: "uses" as const, value: consumed.join(", "), detail: "" }] : [],
    ...action.timers.map(timer => ({ kind: "starts" as const, value: humanize(timer.id), detail: timer.daily ? "day-start" : wait(timer.after) })),
  ]
  if (!outcomes.length) outcomes.push({ kind: row ? "updates" : "change", value: "", detail: "" })
  const commandFields = (answers: Record<string, string>): Command => {
    const ids: Record<string, string> = {}
    for (const binding of action.bindings) {
      if (binding === own && row) ids[binding.name] = row.id
      else if (binding.mode === "produce") {
        const key = produceId(action, model, binding.name)
        const id = (key ? answers[key] : answers[newKey(binding.name)])?.trim() ?? ""
        if (!/^[A-Za-z0-9][A-Za-z0-9._:-]{0,119}$/.test(id)) throw fieldError("enter", "", "reference")
        ids[binding.name] = id
      } else {
        const id = answers[refKey(binding.name)] ?? ""
        if (!(lookup.get(binding.objectType) ?? []).some(option => option.id === id))
          throw fieldError("choose", model.objects.find(o => o.type === binding.objectType)?.label ?? binding.name)
        ids[binding.name] = id
      }
    }
    const values = Object.fromEntries(action.input.map(field => [field.key, answers[field.key] ?? ""]))
    return { action: action.id, ids, input: formInput(action.input.map(input => {
      const options = memberOptions(people, input)
      return options ? { ...input, options } : input
    }), values) as Command["input"] }
  }
  return {
    action: action.id, id: offerId(action), label: action.label, consequence: "", outcomes, fields,
    ...(row ? !transition && action.id !== object.primary : !!object.primary && object.primary !== action.id) ? { optional: true } : {},
    ...object.primary === action.id ? { primary: true } : {},
    effects: action.effects, effectSummary: action.effectSummary,
    command: () => { throw Error("Enter the action fields") },
    commandFields,
  }
}

function separated(action: GeneratedAction, row: CellRow, context: WorkContext) {
  return action.separation.some(property => row.values[property] === context.actor || row.values[property] === context.actor.replace(/^user:/, ""))
}

function item(model: MemberModel, object: GeneratedObject, row: CellRow, actions: GeneratedAction[], lookup: Lookup,
  context: WorkContext, people: People): WorkItem {
  const state = stateOf(object, row)
  const offers: Offer[] = []
  const waiting: string[] = []
  for (const action of actions) {
    const transition = transitionFor(object, action)
    if (transition && transition.from.length && !transition.from.includes(state)) continue
    if (separated(action, row, context)) {
      waiting.push(action.label)
      continue
    }
    offers.push(actionOffer(model, object, action, row, lookup, people[action.id]))
  }
  const tasks = offers.filter(offer => !offer.optional)
  const attention = tasks.length > 0
  const amountField = money_(object)
  const amount = amountField ? cellText(amountField, row.values[amountField.key], row.values) : ""
  const facts: Fact[] = object.fields.filter(field => field.key !== object.title).map(field => ({
    id: field.key, label: field.label,
    value: row.revealable?.includes(field.key) ? "Protected" : field.marking && !(field.key in row.values) ? "Not shared with you"
      : cellText(field, row.values[field.key], row.values) || "—",
  }))
  const reveals = (row.revealable ?? []).flatMap(property => {
    const field = object.fields.find(item => item.key === property)
    return field?.revealable ? [{ label: "Reveal " + field.label.toLowerCase(), subject: field.label, objectType: object.type, id: row.id, version: row.version, property }] : []
  })
  const lifecycle = lifecycleOf(model, object, state, actions, offers)
  const headed = new Set([...state ? [object.lifecycle?.property ?? "status"] : [], ...amount ? [amountField!.key] : [],
    ...object.fields.filter(field => row.values[field.key] === row.id).map(field => field.key)])
  return {
    id: row.id, version: row.version, title: titleOf(object, row), amount, amountLabel: amount ? amountField!.label : "",
    status: state ? stateWord(object, state) : "", tone: toneOf(object, state, attention), owner: "",
    reason: tasks.length ? tasks.map(offer => offer.label).join(" · ") : "", ...!tasks.length && waiting.length ? { waiting: waiting[0] } : {},
    attention, contributions: state ? { ["state:" + state]: "" } : {}, facts, reveals,
    groups: groupsOf(model, object, row, lookup, headed), ...lifecycle ? { lifecycle } : {}, related: relatedOf(model, object, row, lookup),
    activity: object.type, fieldNames: Object.fromEntries(object.fields.map(field => [field.key, field.label])), history: [], offers,
  }
}

export function generatedAdapter(model: MemberModel, object: GeneratedObject): WorkAdapter & { bind: (command: Command, scope: WorkScope) => WorkBinding } {
  const points = entryPoints(model).filter(point => point.object === object.type)
  const recordActions = model.actions.filter(action => points.some(p => p.action === action.id && p.scope === "record"))
  const listActions = model.actions.filter(action => points.some(p => p.action === action.id && p.scope === "list"))
  const used = [...recordActions, ...listActions]
  const referenced = [...new Set(used.flatMap(action => action.bindings.filter(b => b.mode !== "produce" && b.objectType !== object.type)
    .map(b => b.objectType)))].filter(type => type.startsWith(object.domain + "."))
  const bindingOf = (action: string, scope: WorkScope): WorkBinding => {
    const generated = used.find(item => item.id === action)
    if (!generated) throw Error("Unknown action or target")
    return { action, scope, after: scope === "record" ? "record" : "queue", roles: generated.roles,
      ids: generated.bindings.map(binding => binding.name), inputs: [] }
  }
  return {
    id: generatedPageId(object.type), namespace: object.domain, roles: [...new Set(used.flatMap(action => action.roles))],
    actions: used.map(action => action.id),
    refusalMessage: code => used.flatMap(action => action.refusals).find(refusal => refusal.code === code)?.message || undefined,
    bind(command, scope) {
      const binding = bindingOf(command.action, scope)
      if (Object.keys(command.ids).sort().join() !== [...binding.ids].sort().join()) throw Error("The action targets do not match the installed model.")
      return binding
    },
    async load(context) {
      const [rows, ...others] = await Promise.all([context.read(object.type), ...referenced.map(type => context.read(type))])
      const lookup: Lookup = new Map(referenced.map((type, index) => {
        const target = model.objects.find(item => item.type === type)!
        return [type, others[index]!.slice(0, optionLimit).map(row => ({ id: row.id, label: titleOf(target, row) + (titleOf(target, row) === row.id ? "" : " · " + row.id) }))]
      }))
      lookup.set(object.type, rows.slice(0, optionLimit).map(row => ({ id: row.id, label: titleOf(object, row) })))
      const byId = new Map(rows.map(row => [row.id, row.values]))
      const people: People = {}
      if (context.people) for (const action of used) if (action.input.some(input => input.person === "member")) {
        const found = await context.people(action.id)
        if (found) people[action.id] = found
      }
      const items = rows.map(row => item(model, object, row, recordActions, lookup, context, people))
      const sort = object.sort ?? filledSort(object.dated, rows)
      items.sort((a, b) => Number(b.attention) - Number(a.attention) || (sort
        ? compareValues(byId.get(a.id)![sort.field], byId.get(b.id)![sort.field], sort.descending)
        : a.title.localeCompare(b.title, undefined, { numeric: true })) || a.id.localeCompare(b.id))
      const states = object.lifecycle?.states ?? [...new Set(rows.map(row => stateOf(object, row)).filter(Boolean))]
      const metrics = states.length < 2 ? [] : states.map(state => ({ id: "state:" + state, label: stateWord(object, state),
        value: formatNumber(items.filter(entry => entry.contributions["state:" + state] !== undefined).length) }))
      const offers = listActions.map(action => actionOffer(model, object, action, undefined, lookup, people[action.id]))
      const fields = object.columns.flatMap(key => object.fields.filter(field => field.key === key).map(field => surfaceField(model, object, field)))
      const shown = new Map(items.map(entry => [entry.id, entry]))
      const table = { columns: tableColumns(fields), rows: tableRows(fields, rows.map(row => {
        const { masked, withheld } = hiddenOf(object, row)
        const values = surfaceValues(object, row)
        for (const key of masked) values[key] = "Protected"
        for (const key of withheld) values[key] = "Not shared"
        return { id: row.id, values, tone: shown.get(row.id)!.tone, status: shown.get(row.id)!.status }
      }), "", false, object.lifecycle?.property ?? "status") }
      const emptyCode = rows.length ? "attention" as const : offers.length ? "first" as const : "none" as const
      return { rows: items, records: rows, metrics, offers, table, emptyCode,
        empty: { attention: "Nothing needs your attention here.", first: "No records yet. Record the first one.", none: "No records yet." }[emptyCode] }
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

export function generatedPages(model: MemberModel) {
  const shown = model.domains.flatMap((domain, index) => domain.objects.map(type => ({ domain, type, accent: accents[index % accents.length]! })))
  return shown.flatMap(({ domain, type, accent }) => {
    const object = model.objects.find(item => item.type === type)!
    if (object.desk) return []
    const adapter = generatedAdapter(model, object)
    const bindings = adapter.actions.map(action => {
      const point = entryPoints(model).find(p => p.action === action && p.object === type)!
      return adapter.bind({ action, ids: Object.fromEntries(model.actions.find(a => a.id === action)!.bindings.map(b => [b.name, "x"])), input: {} },
        point.scope === "record" ? "record" : "setup")
    })
    const page: WorkPage = { id: adapter.id, title: object.plural, accent, source: type, size: 24, definition,
      bindings: bindings.length ? bindings : [] }
    const app = { id: adapter.id, title: object.plural, accent, space: object.group || domain.label, icon: object.icon || (object.lifecycle ? "activity" : "list"),
      initialFilter: object.lifecycle && adapter.actions.length ? "attention" : "all" }
    return [{ adapter, page, app }]
  })
}
