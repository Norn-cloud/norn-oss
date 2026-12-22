import { installedCatalog } from "./installed-views.ts"
import { traceEvents } from "./generated-detail.ts"
import type { GeneratedAction, GeneratedObject, MemberModel } from "./generated-model.ts"
import { readHistory, type History } from "./record-history.ts"
import { formatNumber, humanize, localDate, localDayOf, localInstant, wallTime } from "./record-model.ts"
import { displayText } from "./record-surface.ts"
import { flatRef, known, noRef, originLimit, section, shown, unavailableOrigin, valueRef, type Known, type OriginChange, type OriginInput, type OriginSource,
  noCap, type OriginStep, type OriginUse, type ValueOrigin, type ValueRef } from "./value-origin.ts"
import { appSteps, type VersionStep } from "./record-versions.ts"
import { limitLines } from "./value-limit.ts"
import { addsUp, followsRule, leaves, unchanged } from "./rule-limits.ts"
import { cellText } from "./work-generated.ts"
import { currencyDigits, isCurrency, moneyTotals, type CellRow, type Fact, type WorkAdapter, type WorkItem, type WorkList } from "./work-items.ts"
import { openWork, type Send } from "./work-session.ts"

type Work = Awaited<ReturnType<typeof openWork>>
type FieldRef = Extract<ValueRef, { kind: "field" }>
type CountRef = Extract<ValueRef, { kind: "count" }>
type Scope = { work: Work; list: WorkList; object: GeneratedObject | undefined; locale: string }

const amountPart = "@amount", statePart = "@status"

export function sumShown(texts: readonly string[]): string | undefined {
  const sums = new Map<string, number>()
  for (const text of texts.flatMap(item => item.split(" · "))) {
    const parts = /^(\$|[A-Z]{3}\u00a0)([\d,]+)(?:\.(\d+))?$/.exec(text)
    if (!parts) return undefined
    const currency = parts[1] === "$" ? "USD" : parts[1]!.slice(0, 3)
    if (!isCurrency(currency) || (parts[3] ?? "").length !== currencyDigits(currency)) return undefined
    const total = (sums.get(currency) ?? 0) + Number(parts[2]!.replaceAll(",", "") + (parts[3] ?? ""))
    if (!Number.isSafeInteger(total)) return undefined
    sums.set(currency, total)
  }
  return sums.size ? moneyTotals(sums) : undefined
}

const plain = (text: string): Known => text === "" || text === "—" ? known("empty") : shown(text)

const named = (object: GeneratedObject | undefined, field: string) => object?.fields.find(entry => entry.key === field)?.label ?? humanize(field)
const listed = (items: readonly string[]) => items.join(", ")

const clockTime = (iso: string, locale: string) => localInstant(wallTime(iso).replace(/(?:Z|\+00:00)$/, ""), locale)

function coversTime(history: History, row: History["versions"][number], at: number) {
  const before = history.versions[history.versions.indexOf(row) + 1]
  return at <= row.logicalTime && (!before || at > before.logicalTime)
}

export function dayChanges(history: History, fields: readonly string[] | undefined, object: GeneratedObject | undefined, onDay: (day: string) => string, until = ""): OriginChange[] {
  return (history.days ?? []).flatMap((entry): OriginChange[] => {
    const own = entry.fields.filter(key => !fields || fields.includes(key))
    if (!own.length || (until && entry.day > until)) return []
    return [{ id: entry.day, version: 0, commit: 0, at: onDay(entry.day), first: false, fields: fields?.length === 1 ? "" : listed(own.map(key => named(object, key))),
      who: known("unavailable"), act: known("unavailable"), why: known("unavailable"), before: known("unavailable"), after: known("unavailable") }]
  })
}

export function fieldChanges(history: History, version: number, fields: readonly string[] | undefined, value: Known, object: GeneratedObject | undefined,
  at: (ms: number) => string, limit = Infinity, steps: readonly RecordedStep[] = [], stage = false): OriginChange[] {
  const own = history.versions.filter(row => row.commit <= limit && (!fields || row.version === 1 || row.fields.some(key => fields.includes(key))))
  const stepOf = (row: History["versions"][number] | undefined) => row && steps.find(entry => entry.version === row.version && coversTime(history, row, entry.at))
  const noted = (step: RecordedStep | undefined) => fields?.length !== 1 || step?.recorded[fields[0]!] === undefined ? known("unavailable") : plain(step.recorded[fields[0]!]!)
  return own.map((row, index) => {
    const step = stepOf(row)
    return {
      id: "v" + row.version, version: row.version, commit: row.commit, at: at(row.logicalTime), first: row.version === 1,
      fields: fields?.length !== 1 && row.version > 1 ? listed(row.fields.filter(key => !fields || fields.includes(key)).map(key => named(object, key))) : "",
      who: step?.who ? shown(step.who) : known("unavailable"), act: step ? shown(step.label) : known("unavailable"), why: known("unavailable"),
      before: row.version === 1 ? known("empty") : stage && step?.from ? shown(step.from) : noted(stepOf(own[index + 1])),
      after: fields && index === 0 && history.versions[0]?.version === version ? value : stage && step ? shown(step.to) : noted(step),
    }
  })
}

type RecordedStep = VersionStep & { who: string; action: string }

const nameOf = (work: Work, id: unknown) => typeof id !== "string" ? "" :
  work.context.names?.get(id) ?? work.context.assignees?.find(person => person.id === id)?.name ?? ""

function designOf(work: Work) {
  const app = work.active.designs.find(entry => entry.id === work.page.id)
  return app?.kind === "records" ? app : undefined
}

function loggedBy(work: Work, key: unknown) {
  const found = work.active.model?.actions.filter(action => action.logs === key && action.id.startsWith(work.adapter.namespace + ".")) ?? []
  return found.length === 1 ? found[0] : undefined
}

async function recordSteps(work: Work, item: WorkItem, row: CellRow | undefined, history: History | undefined) {
  const made = designOf(work)?.history && typeof row?.values.reference === "string" && Number.isSafeInteger(row.values.revision)
  const own = item.steps ?? (made ? { reference: row!.values.reference as string, revision: Number(row!.values.revision) } : undefined)
  if (!own || !history || history.days) return []
  const { reference, revision } = own, names = work.context.names ?? new Map<string, string>()
  const events = await work.timeline(reference).catch(() => undefined)
  return (events?.rows ?? []).flatMap(event => appSteps([event], reference, revision, item.version, names, own)
    .map((step): RecordedStep => {
      const key = work.adapter.namespace + "." + event.values.step_key, action = work.active.model?.actions.find(entry => entry.id === key) ?? loggedBy(work, event.values.step_key)
      return { ...step, label: action?.label ?? step.label, action: action?.id ?? (work.adapter.actions.includes(key) ? key : ""), who: nameOf(work, event.values.actor_id) || (made ? step.by : "") }
    }))
}

export function sourceConcealed(history: History, fields: readonly string[]): boolean {
  return fields.some(field => history.versions.find(entry => entry.fields.includes(field))?.hidden === true)
}

function sourcesOf(history: History, fields: readonly string[], object: GeneratedObject | undefined, at: (ms: number) => string): OriginSource[] {
  return fields.flatMap(field => {
    const row = history.versions.find(entry => entry.fields.includes(field)), rule = row?.report?.rules.get(field)
    return row?.report && rule ? [{ id: field, field: fields.length > 1 ? named(object, field) : "", system: row.report.system, record: row.report.record, version: row.report.version,
      fields: listed(rule.sourceFields), rule: rule.transform, at: shown(at(row.logicalTime)) }] : []
  })
}

function actionUse(object: GeneratedObject, action: GeneratedAction, field: string): OriginUse["how"] | "" {
  const own = new Set(action.bindings.filter(binding => binding.objectType === object.type).map(binding => binding.name))
  if (!own.size) return ""
  const at = (place: { binding: string; property: string } | null | undefined) => !!place && own.has(place.binding) && place.property === field
  if (action.needs.some(need => at(need) || at(need.other)) || action.separation.includes(field) ||
      action.limits.some(limit => [...leaves(limit.value), ...leaves(limit.bound)].some(leaf => "binding" in leaf && at(leaf))) ||
      (object.lifecycle?.property === field && object.lifecycle.transitions.some(move => action.id.endsWith("." + move.action)))) return "checks"
  if (action.parts.some(part => at(part.from)) || action.input.some(input => at(input.follow) || at(input.money) ||
      (input.choice?.type === object.type && input.choice.property === field)) ||
      action.saved.some(item => !unchanged(item) && item.sum && leaves(item.sum).some(leaf => "binding" in leaf && at(leaf)))) return "reads"
  return action.saved.some(item => at(item) && !unchanged(item)) ? "changes" : ""
}

export function modelUses(model: MemberModel, object: GeneratedObject, field: string): OriginUse[] {
  const fields = object.fields.filter(entry => entry.money && !entry.money.via && entry.money.currency === field)
    .map((entry): OriginUse => ({ id: "field-" + entry.key, kind: "field", label: entry.label, how: "currency" }))
  const order = ["checks", "reads", "changes"]
  const actions = model.actions.flatMap((action): OriginUse[] => {
    const how = actionUse(object, action, field)
    return how ? [{ id: "action-" + action.id, kind: "action", label: action.label, how }] : []
  }).sort((a, b) => order.indexOf(a.how) - order.indexOf(b.how))
  return [...fields, ...actions]
}

async function viewUses(work: Work, type: string, field: string): Promise<OriginUse[]> {
  const response = await work.request("/v1/definitions", {})
  if (!response.ok) throw Error("Definitions unavailable")
  const { views } = installedCatalog(await response.text(), work.active.org, work.active.env)
  return [...views.values()].filter(view => view.from === type).flatMap((view): OriginUse[] => {
    const kinds = view.columns.filter(column => column.source.field === field).map(column => column.source.kind)
    return kinds.length ? [{ id: "view-" + view.id, kind: "view", label: view.title, how: kinds.includes("field") ? "shows" : "adds" }] : []
  })
}

async function recordChanges(work: Work, type: string, item: WorkItem): Promise<{ history?: History; state: "not-recorded" | "unavailable" }> {
  try {
    const response = await work.request("/v1/objects/" + encodeURIComponent(type) + "/" + encodeURIComponent(item.id) + "/lineage", {})
    if (response.ok) return { history: readHistory(JSON.parse(await response.text()), type, item.id, item.version), state: "unavailable" }
    return { state: response.status === 403 || response.status === 404 ? "not-recorded" : "unavailable" }
  } catch { return { state: "unavailable" } }
}

type Held = { label: string; value: Known; stored: string | undefined; terms: { how: "difference" | "product" | "sum"; fields: readonly string[] } | undefined }

const ruleKinds = { add: "sum", sub: "difference", mul: "product" } as const
const ruleSigns = { sum: " + ", difference: " − ", product: " × " } as const

function savedRule(object: GeneratedObject | undefined, row: CellRow | undefined, field: string, locale: string): Held["terms"] {
  const rule = object?.fields.find(entry => entry.key === field)?.rule
  if (!rule || !row || !followsRule(rule, field, row.values) || [rule.left, rule.right].some(key => rawValue(object, row, key, locale).state !== "shown")) return undefined
  return { how: ruleKinds[rule.op], fields: [rule.left, rule.right] }
}

function rawValue(object: GeneratedObject | undefined, row: CellRow | undefined, field: string, locale: string): Known {
  const declared = object?.fields.find(entry => entry.key === field)
  if (!declared || !row) return known("unavailable")
  if (row.revealable?.includes(field) || (declared.marking && !(field in row.values))) return known("hidden")
  return plain(cellText(declared, row.values[field], row.values, locale))
}

const partName = (item: WorkItem, object: GeneratedObject | undefined, field: string) =>
  item.facts.find(fact => fact.from?.how === "same" && fact.from.fields[0] === field)?.label ?? named(object, field)

function heldValue(object: GeneratedObject | undefined, item: WorkItem, row: CellRow | undefined, field: string, locale: string): Held | undefined {
  const declared = object?.fields.find(entry => entry.key === field)
  if (field === amountPart) return { label: item.amountLabel ?? "", value: plain(item.amount), stored: undefined, terms: undefined }
  if (field === statePart || (!object && field === item.stateField)) return { label: "", value: plain(item.status), stored: field === statePart ? undefined : field, terms: undefined }
  const fact = item.facts.find((entry, index) => (entry.id ?? String(index)) === field) ?? item.highlights?.find(entry => entry.id === field) ??
    (object ? undefined : item.facts.find(entry => entry.from?.how === "same" && entry.from.fields[0] === field))
  const from = fact && "from" in fact ? fact.from : undefined
  const stored = item.activity && declared ? field : from?.how === "same" ? from.fields[0] : !fact && declared ? field : undefined
  const raw = stored === undefined ? undefined : rawValue(object, row, stored, locale)
  if (raw?.state === "hidden") return { label: fact?.label ?? named(object, field), value: raw, stored, terms: undefined }
  if (fact) return { label: fact.label, value: plain(fact.value), stored, terms: from?.how === "minus" ? { how: "difference", fields: from.fields } : undefined }
  if (declared && raw) return { label: partName(item, object, field), value: object?.title === field && item.activity ? plain(item.title) : raw, stored, terms: undefined }
  return undefined
}

type Running = { steps: OriginStep[]; inputs: OriginInput[] | undefined; recorded: readonly RecordedStep[] }

const idsIn = (raw: unknown) => (Array.isArray(raw) ? raw : [raw]).map(value => value && typeof value === "object" ? (value as Record<string, unknown>).id : value)

async function runningTotal(work: Work, object: GeneratedObject | undefined, row: CellRow | undefined, field: string, history: History | undefined, locale: string): Promise<Running | undefined> {
  const model = work.active.model, rule = row && model ? object?.fields.find(entry => entry.key === field)?.added : undefined
  const parts = rule && model!.objects.find(entry => entry.type === rule.type), amount = parts?.fields.find(entry => entry.key === rule!.property && !entry.marking)
  if (!rule || !parts || !amount) return undefined
  const by = model!.actions.find(action => action.id === rule.action)
  const steps: OriginStep[] = [{ id: "add", label: "", text: parts.plural }, { id: "amount", label: "", text: amount.label }, ...by ? [{ id: "by" as const, label: "", text: by.label }] : []]
  const links = parts.links.filter(link => link.target === object!.type), page = work.active.pages.find(entry => entry.source === parts.type)?.id ?? ""
  if (links.length !== 1 || !rule.when) return { steps, inputs: undefined, recorded: [] }
  const [{ name }] = links as [typeof links[number]]
  const found = (await work.context.read(parts.type).catch((): CellRow[] => [])).filter(({ values }) => idsIn(values[name] ?? values[name + "_ref"]).includes(row!.id) && values[rule.when!.property] === rule.when!.is)
  if (work.incomplete || !addsUp(row!.values[field], found.map(({ values }) => values[rule.property]))) return { steps, inputs: undefined, recorded: [] }
  const events = by && history ? await Promise.all(found.slice(0, 12).flatMap(({ values }) => typeof values.reference === "string" ?
    [work.timeline(values.reference).then(entry => entry.rows, (): CellRow[] => [])] : [])) : []
  const recorded = events.flat().flatMap(({ values }): RecordedStep[] => {
    const at = typeof values.occurred_at === "string" ? Date.parse(values.occurred_at) : NaN, version = history!.versions.find(entry => coversTime(history!, entry, at))?.version
    return version === undefined || by!.id !== work.adapter.namespace + "." + values.step_key ? [] :
      [{ version, at, label: by!.label, action: by!.id, who: nameOf(work, values.actor_id), by: "", from: "", to: "", stage: "", recorded: {} }]
  })
  const clear = recorded.filter(step => recorded.filter(other => other.version === step.version).length === 1)
  return { steps, recorded: clear, inputs: found.slice(0, originLimit + 1).map((entry): OriginInput => {
    const title = String(entry.values[parts.title] ?? entry.id)
    return { id: entry.id, label: title, detail: title === entry.id ? "" : entry.id, value: rawValue(parts, entry, rule.property, locale),
      ref: page ? flatRef({ kind: "field", source: page, type: "", id: entry.id, field: rule.property, asOf: null }) : noRef }
  }) }
}

async function madeIn(work: Work, object: GeneratedObject | undefined, row: CellRow | undefined, field: string | undefined, locale: string) {
  const once = object?.fields.find(entry => entry.key === field)?.once, trace = object?.traces.find(entry => entry.action === once)
  if (!once || !row) return undefined
  if (!trace?.join.length) return { label: trace?.label ?? work.active.model?.actions.find(entry => entry.id === once)?.label ?? "", done: false, who: "", at: "" }
  const by = work.active.model?.objects.find(entry => entry.type === trace.type)?.fields.find(entry => entry.key === trace.by)
  const rows = await work.context.read(trace.type).catch((): CellRow[] => [])
  const found = traceEvents(row, [trace], () => rows, (id, from) => nameOf(work, id) || (by ? cellText(by, id, from.values, locale) : ""), localDayOf(work.context.clock?.asOf ?? new Date().toISOString()))
  const event = found.length === 1 ? found[0] : undefined
  return { label: trace.label, done: !!event, who: event?.by ?? "", at: !event?.at ? "" : event.at.includes("T") ? clockTime(event.at, locale) : localDate(event.at, locale) }
}

async function fieldOrigin({ work, list, object, locale }: Scope, ref: FieldRef): Promise<ValueOrigin> {
  const item = list.rows.find(row => row.id === ref.id)
  if (!item) return unavailableOrigin()
  const field = ref.field === amountPart ? item.amountField ?? ref.field : ref.field === statePart ? item.stateField ?? ref.field : ref.field
  const type = object?.type ?? work.page.source
  const row = (list.records ?? await work.context.read(type)).find(entry => entry.id === ref.id)
  const held = heldValue(object, item, row, field, locale)
  if (!held) return unavailableOrigin()
  const { stored } = held
  const at = (ms: number) => clockTime(new Date(ms).toISOString(), locale)
  const hidden = held.value.state === "hidden"
  const { history, state } = hidden ? { history: undefined, state: "not-recorded" as const } : await recordChanges(work, type, item)
  const limit = ref.asOf?.commit ?? Infinity
  const watched = stored === undefined ? held.terms?.fields : [stored]
  const touches = (entry: History["versions"][number]) => !watched || watched.some(key => entry.fields.includes(key))
  const settled = !!history && history.versions[0]?.version === item.version
  const later = !!history?.versions.some(entry => entry.commit > limit && touches(entry))
  const value = ref.asOf && !hidden && (!settled || later) ? known("unavailable") : held.value
  const days = history ? dayChanges(history, watched, object, day => displayText("date", day, [], locale), ref.asOf?.at.slice(0, 10)) : []
  const upTo = history && { ...history, versions: history.versions.filter(entry => entry.commit <= limit) }
  const sources = upTo && watched ? sourcesOf(upTo, watched, object, at) : []
  const concealed = !!upTo && !!watched && sourceConcealed(upTo, watched)
  const from = stored === undefined ? undefined : sources[0]
  const terms = held.terms ?? (stored === undefined || hidden || from || ref.asOf ? undefined : savedRule(object, row, stored, locale))
  const running = terms || stored === undefined || hidden || from || ref.asOf ? undefined : await runningTotal(work, object, row, stored, history, locale)
  const steps = running?.recorded.length ? running.recorded : await recordSteps(work, item, row, history)
  const changes = history ? [...fieldChanges(history, later ? -1 : item.version, watched, value, object, at, limit, steps, stored === "stage"), ...days] : []
  const rule: OriginStep[] = running ? running.steps : from ? [...from.fields ? [{ id: "fields" as const, label: "", text: from.fields }] : [], ...from.rule ? [{ id: "rule" as const, label: "", text: from.rule }] : []]
    : terms ? [{ id: "rule", label: "", text: terms.fields.map(key => partName(item, object, key)).join(ruleSigns[terms.how]) }] : []
  const inputs = running?.inputs?.slice(0, originLimit) ?? (terms && !ref.asOf ? terms.fields : []).map((key): OriginInput => ({ id: key, label: partName(item, object, key), detail: "", value: rawValue(object, row, key, locale),
    ref: flatRef({ kind: "field", source: ref.source, type: "", id: ref.id, field: key, asOf: ref.asOf }) }))
  const uses = object && stored !== undefined && work.active.model ? modelUses(work.active.model, object, stored) : []
  const parts = stored === undefined ? [] : item.facts.flatMap((fact): OriginUse[] => fact.from?.how === "minus" && fact.from.fields.includes(stored) ?
    [{ id: "fact-" + fact.id, kind: "field", label: fact.label, how: "calculates" }] : [])
  const worked = !object || !row || stored === undefined ? [] : object.fields.flatMap((entry): OriginUse[] => {
    const found = entry.key === stored || entry.technical ? undefined : savedRule(object, row, entry.key, locale)
    return found?.fields.includes(stored) && !parts.some(part => part.id === "fact-" + entry.key) ? [{ id: "rule-" + entry.key, kind: "field", label: partName(item, object, entry.key), how: "calculates" }] : []
  })
  const views = stored === undefined ? [] : await viewUses(work, type, stored).catch(() => undefined)
  const used = [...parts, ...worked, ...uses, ...views ?? []]
  const latest = watched && history?.versions.find(entry => entry.commit <= limit && touches(entry))
  const act = latest && steps.find(step => step.version === latest.version && coversTime(history!, latest, step.at))
  const declared = object?.fields.find(entry => entry.key === stored)
  const checked = act?.action ? work.active.model?.valueLimits?.find(entry => entry.object === type && entry.field === stored && entry.action === act.action) : undefined
  const limits = latest && !from && !hidden && value.state === "shown" ? limitLines(checked, latest.logicalTime, most => cellText(declared, most, row?.values ?? {}, locale), at) : []
  const cap = latest && !from && !hidden && value.state === "shown" ? work.active.model?.actions.find(entry => entry.id === act?.action)?.capped?.find(entry => entry.type === type && entry.field === stored) : undefined
  const capName = work.active.model?.objects.find(entry => entry.type === cap?.by)?.label ?? ""
  const entered = stored !== undefined && !hidden && !from && !concealed && !terms && !running && !ref.asOf &&
    (object?.fields.find(entry => entry.key === stored)?.entered ?? (!object && !!designOf(work)?.model.fields.some(entry => entry.key === stored)))
  const plainly = !!watched && value.state === "shown" && !hidden && !from && !terms && !running && !ref.asOf && (entered || !changes.length)
  const failed = !history && state === "unavailable"
  const first = !history || latest?.version === 1 || (!!act?.action && act.action === declared?.once)
  const made = plainly && !concealed && !failed && !act?.who && first ? await madeIn(work, object, row, stored, locale) : undefined
  const who = act?.who || made?.who || "", label = act?.label ?? made?.label ?? ""
  const typed: OriginStep[] = [...who ? [{ id: "who" as const, label: "", text: who }] : [], ...label ? [{ id: act || made?.done ? "step" as const : "filled" as const, label: "", text: label }] : []]
  const moved = !!act?.label && !hidden && !from && !concealed && !ref.asOf && stored !== undefined && stored === item.stateField
  const mover: OriginStep[] = moved ? [{ id: "step", label: "", text: act.label }, ...act.who ? [{ id: "doer" as const, label: "", text: act.who }] : []] : []
  const learnedAt = latest ? shown(at(latest.logicalTime)) : days[0] ? shown(days[0].at) : made?.at ? shown(made.at) : known(history ? "not-recorded" : state)
  return {
    available: true, label: held.label, subject: item.title, value, trueAt: known(hidden ? "hidden" : "not-recorded"),
    learnedAt,
    method: hidden ? { state: "hidden", kind: "stored", name: "", version: "", steps: [] }
      : { state: watched ? "shown" : "not-recorded", kind: moved ? "step" : from ? "copied" : terms ? terms.how : running ? running.inputs ? "total" : "running" : stored === undefined ? "calculated" : entered ? "entered" : "stored", name: "", version: "", steps: moved ? mover : plainly || (entered && act) ? typed : rule },
    unseen: !plainly || failed ? "" : entered ? who ? "" : "who" : label || changes.length ? "" : "how",
    limits, asked: /\.request_/.test(act?.action ?? ""), capped: cap ? { applies: true, name: /^en(-|$)/i.test(locale) ? capName.replace(/^[A-Z](?=[a-z])/, first => first.toLowerCase()) : capName, page: work.active.pages.find(entry => entry.source === cap.by)?.id ?? "" } : noCap,
    inputs: section(hidden ? "hidden" : inputs.length ? "shown" : watched && !terms ? "empty" : "not-recorded", inputs, (running?.inputs?.length ?? 0) > originLimit),
    sources: !history ? section(state) : section(sources.length ? "shown" : "not-recorded", sources),
    changes: !history ? section(state) : section(changes.length ? "shown" : "not-recorded", changes, history.truncated),
    uses: hidden ? section("hidden") : section(used.length ? "shown" : stored === undefined ? "not-recorded" : views ? "empty" : "unavailable", used.slice(0, originLimit), used.length > originLimit),
    record: { type: work.active.pages.some(page => page.id === ref.source) ? ref.source : "", id: item.id },
    technical: hidden ? [] : [{ id: "type", text: type }, { id: "record", text: item.id }, ...(watched ?? []).map(key => ({ id: "field" as const, text: key })),
      ...act?.action ? [{ id: "action" as const, text: act.action }] : [],
      ...latest ? [{ id: "version" as const, text: String(latest.version) }, { id: "commit" as const, text: String(latest.commit) },
        { id: "time" as const, text: new Date(latest.logicalTime).toISOString().slice(0, 19).replace("T", " ") + " UTC" }] : [],
      ...limits.flatMap(line => line.place === "later" || !line.release ? [] : [{ id: line.place === "now" ? "limit-now" as const : "limit-then" as const, text: String(line.release) }])],
  }
}

function partField(item: WorkItem, metric: string, value: string): string {
  const facts: Fact[] = [...item.facts, ...item.highlights ?? []].filter(entry => entry.value === value)
  const same = facts.find(entry => entry.id === metric)?.id
  const ids = [...new Set(facts.flatMap(entry => entry.id ?? []))]
  return same ?? (ids.length === 1 ? ids[0]! : item.amount === value ? amountPart : "")
}

function countOrigin({ work, list, object }: Scope, ref: CountRef): ValueOrigin {
  const metric = list.metrics.find(entry => entry.id === ref.metric)
  if (!metric) return unavailableOrigin()
  const partial = work.incomplete
  const rows = list.rows.filter(row => Object.hasOwn(row.contributions, ref.metric))
  const parts = rows.map(row => row.contributions[ref.metric]!)
  const counted = metric.value === formatNumber(rows.length) && !parts.some(Boolean)
  const added = !counted && sumShown(parts) === metric.value
  const proven = !partial && !ref.asOf && (counted || added)
  const state = ref.metric.startsWith("state:")
  const property = object?.lifecycle?.property ?? list.rows.find(row => row.stateField)?.stateField ?? "status"
  const steps: OriginStep[] = !proven ? [] : [{ id: added ? "add" : "from", label: "", text: object?.plural ?? work.page.title },
    { id: added ? "amount" : "is", label: state ? named(object, property) : "", text: metric.label }]
  const inputs = proven ? rows.slice(0, originLimit).map((row, index): OriginInput => {
    const amount = parts[index]!
    const field = amount ? partField(row, ref.metric, amount) : statePart
    return { id: row.id, label: row.title, detail: row.coded ? "" : row.id, value: plain(amount || row.status),
      ref: field ? flatRef({ kind: "field", source: ref.source, type: "", id: row.id, field, asOf: ref.asOf }) : noRef }
  }) : []
  return {
    available: true, label: metric.label, subject: work.page.title, value: partial || ref.asOf ? known("unavailable") : shown(metric.value),
    trueAt: proven ? { state: "shown", text: "" } : known("unavailable"), learnedAt: known("not-recorded"),
    method: { state: proven ? "shown" : "not-recorded", kind: added ? "total" : "count", name: "", version: "", steps },
    unseen: "", limits: [], asked: false, capped: noCap,
    inputs: section(proven ? inputs.length ? "shown" : "empty" : "unavailable", inputs, proven && rows.length > originLimit),
    sources: section("not-recorded"), changes: section("not-recorded"), uses: section("not-recorded"), record: { type: "", id: "" },
    technical: [{ id: "type", text: work.page.source }, { id: "field", text: ref.metric }],
  }
}

export async function workOrigin(send: Send, adapters: readonly WorkAdapter[], pin: string, raw: unknown, locale = "en"): Promise<ValueOrigin> {
  const ref = valueRef(raw)
  if (ref.kind !== "field" && ref.kind !== "count") return unavailableOrigin()
  const work = await openWork(send, adapters, ref.source, pin, { detail: ref.kind === "field" ? ref.id : "", locale, settled: true })
  const list = await work.adapter.load(work.context)
  const object = work.active.model?.objects.find(entry => entry.type === work.page.source)
  const scope = { work, list, object, locale }
  const origin = ref.kind === "count" ? countOrigin(scope, ref) : await fieldOrigin(scope, ref)
  await work.check()
  return origin
}

