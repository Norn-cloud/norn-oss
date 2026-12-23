import { AssignSpecSchema, projectAssign, readableAssigns, type GeneratedAssign } from "./assign-model.ts"
import { BudgetSpecSchema, projectBudget, readableBudgets, type GeneratedBudget } from "./budget-model.ts"
import * as Schema from "effect/Schema"
import { workTints, type WorkPage } from "./studio-boundary.ts"
import { isCurrency, type WorkEffect } from "./work-items.ts"
import { appMarks, type AppMark } from "./navigation.ts"
import { markedApps } from "./app-marks.ts"
import { labelWords, pickText, sameLanguage, wordLocales, type Words } from "./generated-labels.ts"
import { personEvidence } from "./generated-people.ts"
import { inputEvidence, type ActionEvidence, type InputEvidence, type Mine, type Need, type Opening, type ApartPlace, type Place, type RuleReads, type Written } from "./generated-inputs.ts"
import { lateOf, madeOf, makerOf, measuresOf, pathOf, stampedIn, spotsIn, standingOf, tracesOf, trendOf, type Measure, type Path, type Trace } from "./generated-measures.ts"
import { detailLimits, signOf, type DetailSpec } from "./generated-detail.ts"
import { rowType, type RowSource } from "./item-rows.ts"
import type { ValueLimit } from "./value-limit.ts"
import { addedRule, fieldRule, leaves, unchanged, type AddedRule, type FieldRule, type RuleLimit, type SavedValue } from "./rule-limits.ts"

export type CoreType = import("./work-form.ts").IrType

export type FieldMoney = { currency: string; via: { field: string; type: string; key: string } | null }
export type InputSupply = "" | "identity" | "version" | "digest" | "now" | "exact" | "source" | "entry" | "total" | "spot"
export type InputMoney = { input: string; binding: string; property: string; code?: string }
export type InputChoice = { type: string; property: string; unique: boolean }
export type KeyPart = { binding: string; property: string; input: string; from: Place | null }

export type GeneratedField = {
  key: string
  label: string
  entryLabel: string
  type: CoreType
  marking: string
  revealable: boolean
  tones: Record<string, string>
  values: Record<string, string>
  person: boolean
  technical: boolean
  money: FieldMoney | null
  hours?: true | undefined
  entered?: true
  once?: string
  rule?: FieldRule
  added?: AddedRule
}

export type GeneratedLink = { name: string; label: string; target: string; many: boolean }
export type GeneratedTransition = { action: string; from: string[]; to: string }
export type GeneratedLifecycle = { property: string; states: string[]; initial: string[]; terminal: string[]; endings: Readonly<Record<string, string>>; transitions: GeneratedTransition[]
  labels: Record<string, string> }

export type GeneratedObject = {
  type: string
  domain: string
  label: string
  plural: string
  fields: GeneratedField[]
  key: string[]
  keys: string[][]
  title: string
  columns: string[]
  sort: { field: string; descending: boolean } | null
  dated: string[]
  primary: string
  icon: string
  sign: string
  desk: string
  group: string
  tint: WorkPage["accent"]
  consumption: string
  entry: { field: string; value: string } | null
  lifecycle: GeneratedLifecycle | null
  links: GeneratedLink[]
  measures: Measure[]
  path: Path | null
  standing: string[]
  traces: Trace[]
  lines?: OwnLines
  counters: string[]
  maker: string
  detail: DetailSpec
  numbered?: true
}

export type GeneratedBinding = { name: string; mode: "pin" | "consume" | "produce"; objectType: string; label?: string }
export type GeneratedInput = { key: string; label: string; type: CoreType; person: "" | "member" | "account"; values: Record<string, string>
  from: { type: string; property: string } | null; supply: InputSupply; entry: string; follow: (Place & { above: boolean; by?: string }) | null; money: InputMoney | null; choice: InputChoice | null; guarded: boolean; rows?: RowSource }
export type OwnLines = { input: GeneratedInput; total: { property: string; type: CoreType } | null; markers: string[]; shared: boolean }
export type GeneratedTimer = { id: string; action: string; after: string; daily: boolean }

export type GeneratedAction = {
  id: string
  domain: string
  label: string
  bindings: GeneratedBinding[]
  input: GeneratedInput[]
  parts: KeyPart[]
  needs: Need[]
  writes: string[]
  refusals: { code: string; message: string }[]
  limits: RuleLimit[]
  reads?: RuleReads[]
  capped?: { type: string; field: string; by: string }[]
  saved: SavedValue[]
  logs?: string
  moves: { binding: string; property: string; from: string; to: string; back: boolean }[]
  effects: WorkEffect[]
  effectSummary: string
  timers: GeneratedTimer[]
  separation: string[]
  apart: ApartPlace[]
  mine: Mine[]
  opens: Opening[]
  timezone: string
  roles: string[]
  desk: string
}

export type GeneratedDomain = { id: string; label: string; objects: string[] }

export type GeneratedDecision = {
  id: string; label: string; domain: string; view: string; count: string; period: string; population: string
  plan: { object: string; period: string; date: string; units: string; most: string }
  action: string; input: string; binding: string; canApply: boolean
  rates: { object: string; perUnit: string; unitCost: string; changeCost: string; currency: string }
  horizon: number; history: number
}

export type GeneratedApp = { id: string; domain: string; label: string; icon: AppMark | ""; space: string; objects: string[] }
export type GeneratedSpace = { id: string; label: string; icon: string }

export type MemberModel = {
  format: "norn-member-model/1"
  revision: string
  domains: GeneratedDomain[]
  apps: GeneratedApp[]
  spaces: GeneratedSpace[]
  objects: GeneratedObject[]
  actions: GeneratedAction[]
  currencies: string[]
  locales: string[]
  decisions: GeneratedDecision[]
  budgets: GeneratedBudget[]
  schedules: GeneratedAssign[]
  valueLimits?: ValueLimit[]
}

export type MemberLabels = { format: "norn-member-labels/1"; revision: string; area: string; locale: string; labels: Record<string, string> }

const Name = Schema.String.check(Schema.isPattern(/^[a-z][a-z0-9_]{0,63}\.[A-Za-z][A-Za-z0-9_]{0,63}$/))
const Label = Schema.String.check(Schema.isMinLength(1), Schema.isMaxLength(120))
const Locale = Schema.String.check(Schema.isPattern(/^[a-z]{2,3}(-[A-Za-z0-9]{2,8})*$/))
const iconWords: readonly string[] = ["activity", "book", "calendar", "chart", "collections", "document", "gauge", "globe", "history", "layers", "list", "lock", "mail", "mapper", "money", "package", "people", "purchasing", "receipt", "requests", "review", "spaces", "tag", "timer"]
const fieldIconWords: readonly string[] = ["activity", "book", "branch", "calendar", "checkmark", "compose", "document", "globe", "link", "mail", "money", "package", "people", "person", "quantity", "spaces", "tag", "timer"]
const Mark = Schema.Literals(appMarks)
const Text = Schema.Union([Label, Schema.Record(Locale, Label)])
const Field = Schema.String.check(Schema.isPattern(/^[a-z][a-z0-9_]{0,63}$/))
const AppName = Schema.String.check(Schema.isPattern(/^[a-z][a-z0-9_]{0,63}(\.[a-z0-9][a-z0-9_]{0,63})?$/))

export const AppletSpecSchema = Schema.Struct({
  format: Schema.Literal("norn-applet/1"),
  spaces: Schema.optionalKey(Schema.Array(Schema.Struct({ id: Field, label: Text, icon: Schema.optionalKey(Label), apps: Schema.optionalKey(Schema.Array(AppName).check(Schema.isMaxLength(64))) }))
    .check(Schema.isMinLength(1), Schema.isMaxLength(8))),
  space: Schema.optionalKey(Field),
  domain: Schema.optionalKey(Schema.Struct({ id: Field, label: Text, icon: Schema.optionalKey(Mark) })),
  groups: Schema.optionalKey(Schema.Array(Schema.Struct({ id: Schema.optionalKey(Field), label: Text, icon: Schema.optionalKey(Mark), space: Schema.optionalKey(Field),
    objects: Schema.Array(Name).check(Schema.isMinLength(1)) }))
    .check(Schema.isMaxLength(24))),
  objects: Schema.optionalKey(Schema.Record(Name, Schema.Struct({
    label: Schema.optionalKey(Text),
    plural: Schema.optionalKey(Text),
    columns: Schema.optionalKey(Schema.Array(Field).check(Schema.isMaxLength(8))),
    sort: Schema.optionalKey(Schema.Struct({ field: Field, descending: Schema.optionalKey(Schema.Boolean) })),
    primary: Schema.optionalKey(Name),
    icon: Schema.optionalKey(Label),
    detail: Schema.optionalKey(Schema.Struct({
      lead: Schema.optionalKey(Field),
      visual: Schema.optionalKey(Schema.Literals(["none", "limit", "part", "pair"])),
      facts: Schema.optionalKey(Schema.Array(Field).check(Schema.isMinLength(1), Schema.isMaxLength(detailLimits.named))),
      icons: Schema.optionalKey(Schema.Record(Field, Label)),
      trend: Schema.optionalKey(Schema.Struct({ field: Field, by: Field })),
    })),
    hidden: Schema.optionalKey(Schema.Boolean),
    hours: Schema.optionalKey(Schema.Record(Field, Text)),
    technical: Schema.optionalKey(Schema.Array(Field).check(Schema.isMaxLength(64))),
    supplied: Schema.optionalKey(Schema.Record(Field, Schema.Literals(["identity", "version", "digest", "now"]))),
    entry: Schema.optionalKey(Schema.Struct({ field: Field, value: Label, labels: Schema.optionalKey(Schema.Record(Field, Text)) })),
    desk: Schema.optionalKey(Schema.String.check(Schema.isPattern(/^[a-z][a-z0-9-]{0,39}$/))),
  }))),
  roles: Schema.optionalKey(Schema.Record(Field, Text)),
  actions: Schema.optionalKey(Schema.Record(Name, Schema.Struct({ label: Schema.optionalKey(Text), inputs: Schema.optionalKey(Schema.Record(Field, Text)) }))),
  decisions: Schema.optionalKey(Schema.Array(Schema.Struct({
    id: Schema.String.check(Schema.isPattern(/^[a-z][a-z0-9-]{0,37}$/)),
    label: Text, view: Name, count: Field, period: Field,
    plan: Schema.Struct({ object: Name, period: Field, date: Field, units: Field, most: Field }),
    action: Name, input: Field,
    rates: Schema.Struct({ object: Name, perUnit: Field, unitCost: Field, changeCost: Field, currency: Field }),
    horizon: Schema.Int.check(Schema.isBetween({ minimum: 1, maximum: 14 })),
    history: Schema.Int.check(Schema.isBetween({ minimum: 5, maximum: 8 })),
  })).check(Schema.isMaxLength(8))),
  budgets: Schema.optionalKey(Schema.Array(BudgetSpecSchema).check(Schema.isMaxLength(8))),
  schedules: Schema.optionalKey(Schema.Array(AssignSpecSchema).check(Schema.isMaxLength(8))),
})
export type AppletSpec = typeof AppletSpecSchema.Type

const dict = (value: unknown): value is Record<string, unknown> => !!value && typeof value === "object" && !Array.isArray(value)
const text = (value: unknown) => typeof value === "string" ? value : ""
const strings = (value: unknown) => Array.isArray(value) ? value.filter((item): item is string => typeof item === "string") : []
const v2 = (artifact: Record<string, unknown>) => {
  const payload = dict(artifact.payload) ? artifact.payload : {}
  const extensions = dict(payload.extensions) ? payload.extensions : {}
  const ext = extensions["norn.v2/1.0.0"]
  return { payload, ext: dict(ext) ? ext : {} }
}
const local = (id: string) => id.slice(id.indexOf(".") + 1)

const wordFixes: Record<string, string> = { ref: "reference", refs: "references", qty: "quantity", id: "ID", ids: "IDs" }

export function fieldLabel(key: string) {
  const words = key.split("_").filter(Boolean)
  if (words.length > 1 && ["minor", "id", "principal"].includes(words.at(-1)!)) words.pop()
  const phrase = words.map(word => wordFixes[word] ?? word).join(" ")
  return phrase.replace(/^./, c => c.toUpperCase())
}

export function typeLabel(name: string) {
  const words = local(name).replace(/([a-z0-9])([A-Z])/g, "$1 $2").replace(/([A-Z])([A-Z][a-z])/g, "$1 $2").split(" ")
  return words.map((word, index) => index && !/^[A-Z]{2,}$/.test(word) ? word.toLowerCase() : word).join(" ")
}

export function pluralLabel(label: string) {
  if (/(s|x|z|ch|sh)$/i.test(label)) return label + "es"
  if (/[^aeiou]y$/i.test(label)) return label.slice(0, -1) + "ies"
  return label + "s"
}

export function domainLabel(namespace: string) {
  return fieldLabel(namespace)
}

const dated = (type: CoreType) => ["date", "instant"].includes((type.kind === "option" ? type.inner : type).kind)

function startFirst<T extends { key: string; type: CoreType }>(list: readonly T[], orders: readonly { first: string; last: string }[]): T[] {
  return orders.reduce((all, order) => {
    const from = all.findIndex(item => item.key === order.first), to = all.findIndex(item => item.key === order.last)
    if (to < 0 || from < to || !dated(all[from]!.type) || !dated(all[to]!.type)) return all
    const rest = all.filter((_, at) => at !== from)
    return [...rest.slice(0, to), all[from]!, ...rest.slice(to)]
  }, [...list])
}

function spans(keys: readonly string[]) {
  const ends: Record<string, string[]> = { start: ["end"], starts: ["ends"], started: ["ended"], from: ["to", "until"], opens: ["closes"], opened: ["closed"] }
  return keys.flatMap(first => first.split("_").flatMap((part, at, parts) => (Object.hasOwn(ends, part) ? ends[part]! : []).flatMap(end => {
    const last = parts.with(at, end).join("_")
    return keys.includes(last) ? [{ first, last }] : []
  })))
}

export const vouches = (action: Pick<GeneratedAction, "mine" | "writes">, binding: string) => !action.writes.includes(binding) && action.mine.some(place => place.binding === binding)

const titleKeys = ["display_name", "name", "title", "label", "customer", "subject", "description"]

function titleField(fields: GeneratedField[], keys: string[][], hint: string) {
  const key = keys[0] ?? []
  if (hint && fields.some(field => field.key === hint)) return hint
  const textual = fields.filter(field => field.type.kind === "text" && !field.marking && !field.technical)
  return titleKeys.find(name => textual.some(field => field.key === name)) ?? key.find(name => textual.some(field => field.key === name)) ??
    textual.find(field => /(_ref|_code|reference|code)$/.test(field.key))?.key ?? textual[0]?.key ??
    fields.find(field => field.type.kind === "date" && !field.marking && keys.some(parts => parts.length === 1 && parts[0] === field.key))?.key ?? ""
}

function datedColumns(fields: GeneratedField[], columns: string[]) {
  const kinds = (key: string) => {
    const field = fields.find(item => item.key === key)
    return !field || field.marking ? [] : [field.type.kind, field.type.kind === "option" ? field.type.inner.kind : ""]
  }
  const dated = columns.filter(key => kinds(key).some(kind => kind === "date" || kind === "instant"))
  return [...dated.filter(key => kinds(key)[0] !== "option"), ...dated.filter(key => kinds(key)[0] === "option")]
}

function defaultColumns(fields: GeneratedField[], title: string, lifecycle: GeneratedLifecycle | null, hinted: string[], completed: boolean) {
  const known = new Set(fields.map(field => field.key))
  const chosen = hinted.filter(name => known.has(name))
  const status = lifecycle?.property ?? fields.find(field => field.key === "status" && field.type.kind === "enum")?.key ?? ""
  if (chosen.length) return (completed && known.has(status) && !chosen.includes(status) ? [chosen[0]!, status, ...chosen.slice(1)] : chosen).slice(0, 6)
  const visible = fields.filter(field => !field.marking && !field.technical && field.key !== title && field.key !== status &&
    !/_(by|digest|version)$|^(id|definition_version|revision)$/.test(field.key))
  const signed = (key: string) => known.has(key.replace(/_(at|on|date)$/, "_by")) && /_(at|on|date)$/.test(key)
  const rank = (field: GeneratedField) => /^(amount|total|balance)(_minor)?$/.test(field.key) ? 0
    : /amount|total|balance|price|quantity|_minor$/.test(field.key) ? 0.5
    : ["date", "instant"].includes(field.type.kind) ? signed(field.key) ? 1.5 : 1 : field.type.kind === "enum" ? 2 : /_ref$|_code$/.test(field.key) ? 3 : 4
  return [title, status, ...visible.sort((a, b) => rank(a) - rank(b)).map(field => field.key)]
    .filter(Boolean).slice(0, 5)
}

type Policy = { grants: Map<string, Set<string>>; reads: Map<string, Set<string>>; reveals: Map<string, Set<string>>; separation: Map<string, string[]> }

function readPolicies(artifacts: Record<string, unknown>[], actionAccess: Map<string, string>) {
  const policy: Policy = { grants: new Map(), reads: new Map(), reveals: new Map(), separation: new Map() }
  const add = (map: Map<string, Set<string>>, key: string, roles: string[]) => {
    const current = map.get(key) ?? new Set<string>()
    for (const role of roles) current.add(role)
    map.set(key, current)
  }
  const ruled = new Map<string, Set<string>>()
  for (const artifact of artifacts) {
    if (artifact.kind !== "policy") continue
    const { payload, ext } = v2(artifact)
    const access = dict(ext.access) ? ext.access : {}
    const id = text(access.policyId) || text(payload.policyId)
    const everyone = strings(access.roles)
    if (everyone.length) for (const [action, owner] of actionAccess) if (owner === id) add(policy.grants, action, everyone)
    if (dict(access.grants)) for (const [role, actions] of Object.entries(access.grants)) for (const action of strings(actions)) add(policy.grants, action, [role])
    if (dict(access.reveal)) for (const [role, markings] of Object.entries(access.reveal)) for (const marking of strings(markings)) add(policy.reveals, marking, [role])
    for (const rule of Array.isArray(payload.rules) ? payload.rules : []) {
      if (!dict(rule)) continue
      const roles = (Array.isArray(rule.allOf) ? rule.allOf : []).flatMap(term => dict(term) && dict(term.role) ? strings(term.role.anyOf) : [])
      const resource = text(rule.resourceType)
      for (const action of strings(rule.actions)) {
        if (action === "norn.read" && resource) add(policy.reads, resource, roles)
        else if (action !== "norn.reveal" && action.includes(".")) {
          add(ruled, action, roles)
          const checks = (Array.isArray(rule.allOf) ? rule.allOf : []).flatMap(term => dict(term) && dict(term.resource) &&
            term.resource.op === "ne" && dict(term.resource.value) && term.resource.value.principalAttribute === "subject_id"
            ? [text(term.resource.name)] : [])
          if (checks.length) policy.separation.set(action, checks.filter(Boolean))
        }
      }
    }
  }
  for (const artifact of artifacts) if (artifact.kind === "policy") {
    const { payload } = v2(artifact)
    for (const duty of Array.isArray(payload.separationOfDuties) ? payload.separationOfDuties : [])
      if (dict(duty) && duty.kind === "independentActor" && text(duty.action))
        policy.separation.set(text(duty.action), [...new Set([...policy.separation.get(text(duty.action)) ?? [], ...strings(duty.actorFields)])])
  }
  for (const [action, roles] of ruled) policy.grants.set(action, roles)
  return policy
}

function lifecycleOf(payload: Record<string, unknown>, ext: Record<string, unknown>): GeneratedLifecycle | null {
  const canonical = dict(payload.objectType) && Array.isArray(payload.objectType.lifecycles) ? payload.objectType.lifecycles[0] : undefined
  const declared = dict(ext.lifecycle) ? ext.lifecycle : undefined
  if (!dict(canonical) && !declared) return null
  const transitions = dict(canonical) && Array.isArray(canonical.transitions) ? canonical.transitions.flatMap(item =>
    dict(item) && text(item.id) && text(item.to) ? [{ action: text(item.id), from: strings(item.from), to: text(item.to) }] : []) : []
  const initial = dict(canonical) ? strings(canonical.initial) : declared && text(declared.initial) ? [text(declared.initial)] : []
  const states = [...new Set([...strings(declared?.states), ...initial, ...transitions.flatMap(t => [...t.from, t.to])])]
  return { property: dict(canonical) ? text(canonical.property) || "status" : "status", states, initial,
    terminal: dict(canonical) ? strings(canonical.terminal) : [], endings: Object.fromEntries((dict(canonical) && Array.isArray(canonical.endings) ? canonical.endings : []).flatMap(item => dict(item) && text(item.state) ? [[text(item.state), text(item.outcome)]] : [])), transitions, labels: {} }
}

export function freshLines(bindings: readonly Pick<GeneratedBinding, "name" | "mode" | "objectType">[], sources: readonly Pick<RowSource, "type" | "binding">[]): ReadonlySet<string> {
  const added = new Set(bindings.filter(binding => binding.mode === "produce").map(binding => binding.name))
  const kept = new Set([...bindings.filter(binding => binding.mode !== "produce").map(binding => binding.objectType), ...sources.filter(source => !added.has(source.binding)).map(source => source.type)])
  return new Set(sources.map(source => source.type).filter(type => !kept.has(type)))
}

function effectsOf(payload: Record<string, unknown>, action: Record<string, unknown>, fresh: ReadonlySet<string>) {
  const effects = new Set<WorkEffect>()
  const declared = dict(payload.uiEffects) ? payload.uiEffects : dict(action.uiEffects) ? action.uiEffects : {}
  const listed = (value: unknown) => Array.isArray(value) ? value : []
  if (listed(action.commands).length || listed(payload.commands).length) { effects.add("external"); effects.add("async") }
  if (declared.destructive === true || [...listed(payload.writes), ...listed(action.writes)].some(write => dict(write) && write.change === "deleted" && !fresh.has(text(write.entityKind))))
    effects.add("destructive")
  if (declared.irreversible === true) effects.add("irreversible")
  const money = strings(declared.money)
  if (money.length) effects.add("money")
  return { effects: [...effects].sort(), effectSummary: "" }
}

function timersOf(action: Record<string, unknown>): GeneratedTimer[] {
  return (Array.isArray(action.timers) ? action.timers : []).flatMap(timer => {
    if (!dict(timer) || !text(timer.id)) return []
    const after = text(timer.after)
    return [{ id: text(timer.id), action: text(timer.action), after, daily: !after && dict(timer.at) }]
  })
}

export const enumValues = (type: CoreType): string[] => type.kind === "option" ? enumValues(type.inner) : type.kind === "enum" ? type.values : []

type Grouped = { id: string; domain: string; label?: typeof Text.Type; icon: AppMark | ""; space: string; objects: readonly string[] }

function groupedApps(item: AppletSpec): Grouped[] {
  const groups = item.groups ?? []
  return groups.map((group, at) => {
    const domain = item.domain?.id ?? group.objects[0]!.split(".")[0]!
    return { id: group.id ? domain + "." + group.id : groups.length === 1 ? domain : domain + "." + (at + 1), domain, label: group.label,
      icon: group.icon ?? "", space: group.space ?? item.space ?? "", objects: group.objects }
  })
}

export const firstSpace = { id: "work", label: "Work", icon: "spaces" }

export function appPlaces(spec: readonly AppletSpec[], domains: readonly GeneratedDomain[]) {
  const declared = spec.flatMap(item => item.spaces ?? [])
  const spaces = declared.filter((space, at) => declared.findIndex(item => item.id === space.id) === at)
  const known = new Set(spaces.map(space => space.id))
  const claimed = (name: string) => declared.find(space => space.apps?.includes(name))?.id
  const grouped = spec.flatMap(groupedApps)
  const own = (domain: string) => spec.find(item => item.domain?.id === domain)
  const apps = domains.flatMap(domain => {
    const groups = grouped.filter(group => group.domain === domain.id || group.objects.some(type => domain.objects.includes(type)))
    const held = new Set(groups.flatMap(group => group.objects))
    const rest = domain.objects.filter(type => !held.has(type))
    const whole = groups.find(group => group.id === domain.id)
    const listed = [...groups.map(group => ({ ...group, objects: [...domain.objects.filter(type => group.objects.includes(type)), ...group === whole ? rest : []] })),
      ...rest.length && !whole ? [{ id: domain.id, domain: domain.id, icon: "" as const, space: "", objects: rest }] : []]
    return listed.map((app): Omit<GeneratedApp, "label"> => {
      const hint = app.space || own(domain.id)?.space || ""
      return { id: app.id, domain: domain.id, icon: app.icon || own(domain.id)?.domain?.icon || "", objects: app.objects,
        space: claimed(app.id) ?? claimed(domain.id) ?? (known.has(hint) ? hint : spaces[0]?.id ?? firstSpace.id) }
    })
  })
  const claims = declared.flatMap(space => space.apps ?? [])
  const place = (app: { id: string; domain: string }) => claims.indexOf(app.id) + 1 || claims.indexOf(app.domain) + 1 || claims.length + 1
  apps.sort((a, b) => place(a) - place(b))
  return { apps, spaces: spaces.length ? spaces.map(({ id, icon }) => ({ id, icon: icon ?? "" })) : [{ id: firstSpace.id, icon: firstSpace.icon }] }
}

function appletWords(spec: readonly AppletSpec[]): [string, string | Readonly<Record<string, string>>][] {
  return spec.flatMap(item => [
    ...item.domain ? [["domain:" + item.domain.id, item.domain.label] as [string, typeof item.domain.label]] : [],
    ...(item.spaces ?? []).map(space => ["space:" + space.id, space.label] as [string, typeof space.label]),
    ...groupedApps(item).map(group => ["app:" + group.id, group.label!] as [string, typeof Text.Type]),
    ...(item.groups ?? []).flatMap(group => group.objects.map(type => ["group:" + type, group.label] as [string, typeof group.label])),
    ...Object.entries(item.objects ?? {}).flatMap(([type, object]) => [
      ...object.label ? [["objectType:" + type, object.label] as [string, typeof object.label]] : [],
      ...object.plural ? [["plural:" + type, object.plural] as [string, typeof object.plural]] : [],
      ...Object.entries(object.entry?.labels ?? {}).map(([key, label]) => ["entry:" + type + "." + key, label] as [string, typeof label]),
      ...Object.entries(object.hours ?? {}).map(([key, label]) => ["hours:" + type + "." + key, label] as [string, typeof label])]),
    ...Object.entries(item.roles ?? {}).map(([id, label]) => ["role:" + id, label] as [string, typeof label]),
    ...Object.entries(item.actions ?? {}).flatMap(([id, action]) => [
      ...action.label ? [["action:" + id, action.label] as [string, typeof action.label]] : [],
      ...Object.entries(action.inputs ?? {}).map(([key, label]) => ["input:" + id + "." + key, label] as [string, typeof label])]),
    ...(item.decisions ?? []).map(decision => ["decision:" + decision.id, decision.label] as [string, typeof decision.label]),
    ...(item.budgets ?? []).map(budget => ["budget:" + budget.id, budget.label] as [string, typeof budget.label]),
    ...(item.schedules ?? []).map(schedule => ["schedule:" + schedule.id, schedule.label] as [string, typeof schedule.label]),
  ])
}

export function stateField(object: Pick<GeneratedObject, "fields">) {
  return ["status", "stage"].find(key => object.fields.some(field => field.key === key && plain(field.type).kind === "enum")) ?? ""
}

const plain = (type: CoreType): CoreType => type.kind === "option" ? plain(type.inner) : type

function moneyOf(objects: ReadonlyMap<string, GeneratedObject>, evidence: InputEvidence, object: GeneratedObject, field: GeneratedField, declared: string): FieldMoney | null {
  const kind = plain(field.type).kind
  const coded = (owner: GeneratedObject, key: string) => owner.fields.some(item => item.key === key && !item.marking &&
    (plain(item.type).kind === "currency" || (key === declared && plain(item.type).kind === "enum")))
  if (kind === "decimal") return declared && coded(object, declared) ? { currency: declared, via: null } : null
  if (kind !== "int" || !/_minor$/.test(field.key)) return null
  const own = object.fields.find(item => plain(item.type).kind === "currency" && !item.marking)
  if (own) return { currency: own.key, via: null }
  for (const { key } of object.fields) {
    const target = uniqueTarget(objects, evidence, object.type + "." + key)
    const currency = target && objects.get(target.type)!.fields.find(item => plain(item.type).kind === "currency" && !item.marking)
    if (target && currency) return { currency: currency.key, via: { field: key, type: target.type, key: target.property } }
  }
  return null
}

function uniqueTarget(objects: ReadonlyMap<string, GeneratedObject>, evidence: InputEvidence, place: string, except: ReadonlySet<string> = new Set()) {
  for (const other of [...evidence.same.get(place) ?? []].sort()) {
    const at = other.lastIndexOf("."), type = other.slice(0, at), property = other.slice(at + 1)
    if (!except.has(type) && objects.get(type)?.keys.some(key => key.length === 1 && key[0] === property)) return { type, property }
  }
  return undefined
}

function suppliedBy(object: GeneratedObject | undefined, property: string, override: { readonly supplied?: Readonly<Record<string, InputSupply>> } | undefined): InputSupply {
  if (override?.supplied && Object.hasOwn(override.supplied, property)) return override.supplied[property]!
  return object?.fields.find(field => field.key === property)?.technical ? "source" : ""
}

export function projectModel(artifacts: readonly unknown[], spec?: AppletSpec[]): MemberModel & { access: Policy; words: Words; duties: Map<string, string[]>; broken: Error[] } {
  const broken: Error[] = []
  const attempt = <T>(build: () => T): T[] => {
    try { return [build()] }
    catch (error) {
      broken.push(error instanceof Error ? error : Error(String(error)))
      return []
    }
  }
  const rows = artifacts.flatMap(raw => {
    if (!dict(raw)) return []
    return [dict(raw.artifact) ? raw.artifact : raw]
  })
  const objects = new Map<string, GeneratedObject>()
  const overrides = new Map((spec ?? []).flatMap(item => Object.entries(item.objects ?? {})))
  const words = labelWords(rows, appletWords(spec ?? []))
  const word = (key: string) => pickText(words.get(key), "en")
  const people = personEvidence(rows)
  const evidence = inputEvidence(rows)
  const declaredCurrency = new Map<string, string>()
  let currencies: string[] = []
  for (const artifact of rows) {
    if (artifact.kind !== "entity") continue
    const { payload, ext } = v2(artifact)
    const object = dict(ext.object) ? ext.object : undefined
    if (!object || ext.synthesizedStub === true || payload.interface !== undefined || !text(object.name)) continue
    const type = text(object.name)
    const presentation = dict(object.presentation) ? object.presentation : {}
    const shown = dict(presentation.fields) ? presentation.fields : {}
    const properties = dict(object.properties) ? object.properties : {}
    const override = overrides.get(type)
    const canonical = dict(payload.objectType) && Array.isArray(payload.objectType.properties) ? payload.objectType.properties.filter(dict) : []
    for (const property of canonical) {
      if (!dict(property.type)) continue
      const source = dict(property.type.currencySource) ? property.type.currencySource : undefined
      if (source && !strings(source.links).length && text(source.property)) declaredCurrency.set(type + "." + text(property.id), text(source.property))
      const own = properties[text(property.id)]
      if (!currencies.length && dict(own) && dict(own.type) && own.type.kind === "currency" && Array.isArray(property.type.values))
        currencies = property.type.values.flatMap(item => dict(item) && text(item.value) ? [text(item.value)] : [])
    }
    const fields = startFirst(Object.entries(properties).flatMap(([key, value]): GeneratedField[] => {
      if (!dict(value) || !dict(value.type) || typeof value.type.kind !== "string") return []
      const hint = dict(shown[key]) ? shown[key] : {}
      if (hint.hidden === true) return []
      const tones: Record<string, string> = {}
      if (dict(hint.values)) for (const [option, info] of Object.entries(hint.values)) if (dict(info) && text(info.tone)) tones[option] = text(info.tone)
      const values: Record<string, string> = {}
      for (const option of enumValues(value.type as CoreType)) {
        const info = dict(hint.values) && dict(hint.values[option]) ? hint.values[option] : {}
        const name = word("enumValue:" + type + "." + key + "=" + option) || text(info.label)
        if (name) values[option] = name
      }
      const own = word("property:" + type + "." + key) || text(hint.label) || fieldLabel(key), hours = Object.hasOwn(override?.hours ?? {}, key)
      return [{ key, label: hours ? word("hours:" + type + "." + key) || own : own, entryLabel: hours ? own : word("entry:" + type + "." + key) ?? "", ...hours ? { hours: true as const } : {}, type: value.type as CoreType,
        marking: strings(value.markings)[0] ?? "", revealable: false, tones, values, person: people.fields.has(type + "." + key), money: null,
        technical: hint.technical === true || !!override?.technical?.includes(key) || Object.hasOwn(override?.supplied ?? {}, key) }]
    }), spans(Object.keys(properties)))
    const keys = (Array.isArray(object.unique) ? object.unique : []).map(strings).filter(parts => parts.length)
    const key = keys[0] ?? []
    const lifecycle = lifecycleOf(payload, object)
    for (const state of lifecycle?.states ?? []) {
      const name = word("enumValue:" + type + "." + lifecycle!.property + "=" + state) ?? fields.find(field => field.key === lifecycle!.property)?.values[state]
      if (name) lifecycle!.labels[state] = name
    }
    const title = titleField(fields, keys, text(presentation.titleProperty))
    const columns = defaultColumns(fields, title, lifecycle, [...override?.columns ?? strings(presentation.summaryColumns)], !override?.columns)
    const label = word("objectType:" + type) || text(presentation.title) || typeLabel(type)
    const links = dict(object.links) ? Object.entries(object.links).flatMap(([name, link]) => dict(link) && text(link.target)
      ? [{ name, label: word("property:" + type + "." + name) || fieldLabel(name), target: text(link.target), many: dict(link.cardinality) && link.cardinality.to === "many" }] : []) : []
    objects.set(type, {
      type, domain: type.split(".")[0]!, label, plural: word("plural:" + type) ?? pluralLabel(label), fields, key, keys, title,
      columns, sort: override?.sort ? { field: override.sort.field, descending: !!override.sort.descending } : null,
      dated: datedColumns(fields, columns),
      primary: override?.primary ?? "", icon: override?.icon ?? "", sign: signOf(local(type), label), desk: override?.desk ?? "", group: word("group:" + type) ?? "", tint: workTints[0], consumption: text(object.consumption),
      entry: override?.entry ? { field: override.entry.field, value: override.entry.value } : null, lifecycle, links, measures: [], path: null, standing: [], traces: [], counters: [], maker: "", ...dict(object.namingSeries) ? { numbered: true as const } : {},
      detail: { lead: override?.detail?.lead ?? "", visual: override?.detail?.visual ?? "", facts: [...override?.detail?.facts ?? []], icons: { ...override?.detail?.icons }, trend: override?.detail?.trend ?? null, made: [], stamped: [], late: null },
    })
  }
  nameStages([...objects.values()])
  for (const object of objects.values()) for (const field of object.fields)
    field.money = moneyOf(objects, evidence, object, field, declaredCurrency.get(object.type + "." + field.key) ?? "")
  const actionAccess = new Map<string, string>()
  const parsed = rows.flatMap(artifact => {
    if (artifact.kind !== "action") return []
    const { payload, ext } = v2(artifact)
    const action = dict(ext.action) ? ext.action : undefined
    const contract = action && dict(action.contract) ? action.contract : undefined
    const id = text(contract?.actionId) || text(payload.actionId)
    if (!action || !id) return []
    actionAccess.set(id, text(action.access))
    return [{ id, payload, ext, action, contract: contract ?? {} }]
  })
  const access = readPolicies(rows, actionAccess)
  const told = (id: string, name: string) => { const label = word("input:" + id + "." + name); return label ? { label } : {} }
  const makes = new Map<string, SavedValue[]>()
  const actions = parsed.map(({ id, payload, ext, action, contract }): GeneratedAction => {
    const bindings = (Array.isArray(contract.bindings) ? contract.bindings : []).flatMap(binding =>
      dict(binding) && ["pin", "consume", "produce"].includes(text(binding.mode)) && text(binding.name) && objects.has(text(binding.objectType))
        ? [{ name: text(binding.name), mode: text(binding.mode) as GeneratedBinding["mode"], objectType: text(binding.objectType),
          ...told(id, text(binding.name)) }] : [])
    const schema = dict(action.inputSchema) ? action.inputSchema : {}
    const input = startFirst(inputsOf({ id, schema, bindings, objects, overrides, evidence, people, word }), [...evidence.actions.get(id)?.orders ?? [], ...spans(Object.keys(schema))])
    const refusals = (Array.isArray(ext.refusals) ? ext.refusals : []).flatMap(item =>
      dict(item) && text(item.code) ? [{ code: text(item.code), message: word("refusal:" + text(item.code)) ?? text(item.message) }] : [])
    const known = evidence.actions.get(id)
    const open = ({ sum, ...item }: SavedValue): SavedValue =>
      sum && leaves(sum).every(leaf => !("binding" in leaf) || shownPlace(objects, bindings, leaf)) ? { ...item, sum } : item
    const made = new Map(bindings.filter(binding => binding.mode === "produce").map(binding => [binding.name, objects.get(binding.objectType)!]))
    makes.set(id, (known?.saved ?? []).filter(item => made.get(item.binding)?.fields.some(field => field.key === item.property && !field.marking)).map(open))
    const saved = (known?.saved ?? []).filter(item => shownPlace(objects, bindings, item)).map(open)
    const needs = (known?.needs ?? []).filter(need => shownPlace(objects, bindings, need) && (!need.other || shownPlace(objects, bindings, need.other)))
    const limits = (known?.limits ?? []).filter(limit => [...leaves(limit.value), ...leaves(limit.bound)].every(leaf => !("binding" in leaf) || shownPlace(objects, bindings, leaf)) &&
      (!limit.field || objects.get(limit.field.type)?.fields.some(field => field.key === limit.field!.property && !field.marking)))
    const capped = limits.flatMap(({ value, bound, most }) => !most || !("input" in value) || !("binding" in bound) ? [] : (known?.writes ?? []).flatMap(item => {
      const by = bindings.find(binding => binding.name === bound.binding)
      return by && item.slot?.kind === "input" && item.slot.key === value.input && made.get(item.binding)?.fields.some(field => field.key === item.property && !field.marking)
        ? [{ type: made.get(item.binding)!.type, field: item.property, by: by.objectType }] : []
    }))
    const moves = saved.flatMap(({ binding, property, value }) => {
      const need = needs.find(need => need.binding === binding && need.property === property && !need.other && !need.not)
      return (need?.any ?? [need?.value]).flatMap(from => typeof from === "string" && typeof value === "string" && from !== value ? [{ binding, property, from, to: value, back: false }] : [])
    })
    return { id, domain: id.split(".")[0]!, label: word("action:" + id) ?? fieldLabel(local(id)), bindings, input, parts: keyParts(objects, bindings, evidence.actions.get(id)),
      needs, limits, reads: known?.reads ?? [], ...capped.length ? { capped } : {}, saved, moves, apart: (known?.apart ?? []).filter(place => shownPlace(objects, bindings, place)), mine: (known?.mine ?? []).filter(place => shownPlace(objects, bindings, place)),
      opens: (known?.opens ?? []).filter(place => shownPlace(objects, bindings, place)), timezone: text(action.timezone) || "UTC",
      writes: [...new Set((evidence.actions.get(id)?.writes ?? []).map(write => write.binding))], refusals,
      ...effectsOf(payload, action, freshLines(bindings, [...evidence.actions.get(id)?.rows.values() ?? []])), timers: timersOf(action),
      separation: access.separation.get(id) ?? [], roles: [...access.grants.get(id) ?? []].sort(), desk: "" }
  })
  for (const action of actions) action.bindings.sort((a, b) => Number(vouches(action, a.name)) - Number(vouches(action, b.name)))
  markReturns(actions, evidence)
  for (const action of actions) {
    const key = (makes.get(action.id) ?? []).filter(item => item.property === "step_key").map(item => item.value)
    if (key.length === 1 && typeof key[0] === "string") action.logs = key[0]
  }
  for (const object of objects.values()) {
    const own = actions.filter(action => action.bindings.some(binding => binding.objectType === object.type)).map(action => ({ ...action, makes: makes.get(action.id) ?? [] }))
    const worked = new Set(own.flatMap(action => [...action.saved, ...action.makes].flatMap(item => item.sum && "op" in item.sum ? [item.property] : [])))
    const typed = new Map<string, boolean>()
    for (const action of own) for (const { binding, property, input } of [...action.saved, ...action.makes].filter(item => !unchanged(item))) {
      if (action.bindings.find(entry => entry.name === binding)?.objectType !== object.type) continue
      const place = action.input.find(entry => entry.key === input)
      typed.set(property, typed.get(property) !== false && !!place && (place.supply === "" || place.supply === "entry"))
    }
    for (const field of object.fields) if (typed.get(field.key) && !field.marking) field.entered = true
    const declared = rows.map(artifact => v2(artifact).payload).find(payload => payload.objectType === object.type)?.properties
    const fed = rows.some(artifact => ["mapping", "connector"].includes(text(artifact.kind)) && JSON.stringify(artifact).includes(JSON.stringify(object.type)))
    for (const field of object.fields) if (!field.marking && !fed && !(dict(declared) && dict(declared[field.key]) && Object.hasOwn(declared[field.key] as object, "default"))) {
      const sets = own.filter(action => [...action.saved, ...action.makes].some(item => item.property === field.key && !unchanged(item) && action.bindings.find(entry => entry.name === item.binding)?.objectType === object.type))
      if (sets.length === 1 && sets[0]!.bindings.every(binding => binding.objectType !== object.type || binding.mode === "produce")) field.once = sets[0]!.id
    }
    for (const field of object.fields) if (worked.has(field.key) && !field.marking) {
      const rule = fieldRule(own, object.type, field.key), added = addedRule(own, object.type, field.key)
      if (rule) field.rule = rule
      if (added) field.added = added
    }
    const targets = (action: GeneratedAction, binding: string) => action.bindings.find(entry => entry.name === binding)?.objectType === object.type
    object.counters = [...new Set(own.flatMap(action => action.saved.flatMap(item => counted(item) && targets(action, item.binding) ? [item.property] : [])))]
    for (const action of own) for (const input of action.input) {
      if (!input.rows || !targets(action, input.rows.binding)) continue
      const markers = action.saved.flatMap(item => counted(item) && item.binding === input.rows!.binding ? [item.property] : [])
      const total = action.input.find(item => item.key === input.rows!.total)
      if (!object.lines || markers.length > object.lines.markers.length) object.lines = { input, markers, shared: true, total: total?.from?.type === object.type ? { property: total.from.property, type: total.type } : null }
    }
  }
  const canonicals = new Map(rows.flatMap(artifact => {
    const { payload, ext } = v2(artifact)
    return artifact.kind === "entity" && dict(ext.object) ? [[text(ext.object.name), payload.objectType] as const] : []
  }))
  const measured = actions.flatMap(action => evidence.actions.has(action.id) ? [{ id: action.id, label: action.label, separation: action.separation, moves: action.moves, bindings: action.bindings, evidence: evidence.actions.get(action.id)! }] : [])
  const held = ({ type, property }: { type: string; property: string }) => !!objects.get(type)?.fields.some(field => field.key === property)
  for (const object of objects.values()) attempt(() => { object.measures = measuresOf(object.type, canonicals.get(object.type), measured).filter(measure => spotsIn(object.type, measure).every(held)) })
  for (const object of objects.values()) if (!object.lifecycle && !stateField(object)) {
    const field = object.fields.find(item => (item.key === "status" || item.key === "stage") && item.type.kind === "text" && !item.marking)
    const places = !field ? [] : actions.flatMap(action => {
      const here = (binding: string) => action.bindings.some(item => item.name === binding && item.objectType === object.type)
      return [...action.saved.flatMap(item => item.property === field.key && here(item.binding) && action.bindings.some(binding => binding.name === item.binding && binding.mode === "produce") ? [item.value] : []),
        ...action.moves.flatMap(move => move.property === field.key && here(move.binding) ? [move.from, move.to] : [])]
    })
    const values = [...new Set(places.filter((value): value is string => typeof value === "string"))]
    if (field && values.length > 1) field.type = { kind: "enum", values }
  }
  for (const object of objects.values()) attempt(() => {
    const property = object.lifecycle?.property ?? stateField(object)
    object.path = pathOf(object.type, property, measured, object.lifecycle?.transitions.flatMap(({ from, to }) => from.map(state => ({ from: state, to }))) ?? [], object.lifecycle?.initial ?? [])
    object.standing = standingOf(object.type, property, measured).filter(state => object.path?.starts.includes(state))
    object.maker = makerOf(object.type, measured)
    object.traces = tracesOf(object.type, property, measured, type => objects.get(type)).filter(trace =>
      [trace.at, trace.by, trace.only?.property ?? "", ...trace.join.map(({ other }) => other)].every(key => !key || objects.get(trace.type)!.fields.some(field => field.key === key && !field.marking)) &&
      trace.join.every(({ own }) => object.fields.some(field => field.key === own && !field.marking)))
    const open = (keep: (field: GeneratedField) => boolean) => new Set(object.fields.filter(field => !field.marking && keep(field)).map(field => field.key))
    object.detail.made = madeOf(object.type, object.measures, measured)
    object.detail.stamped = stampedIn(object.type, measured)
    object.detail.late = lateOf(object.type, measured, key => object.fields.some(field => field.key === key && !field.marking && plain(field.type).kind === "date"))
    object.detail.trend ??= trendOf(object.type, object.measures, measured, open(field => !!field.money),
      open(field => plain(field.type).kind === "text" && !field.person && !field.technical && field.key !== object.title && !object.keys.flat().includes(field.key) && !/^(id|code)$/.test(field.key)))
  })
  for (const object of objects.values()) for (const field of object.fields) if (field.marking)
    field.revealable = access.reveals.has(field.marking)
  const hidden = new Set([...overrides].flatMap(([type, item]) => item.hidden ? [type] : []))
  const listed = [...objects.values()].filter(object => !hidden.has(object.type))
  const grouped = (spec ?? []).flatMap(item => item.groups ?? [])
  const domainIds = [...new Set(listed.map(object => object.domain))].sort()
  const domains = domainIds.map(id => {
    const own = listed.filter(object => object.domain === id)
    const order = grouped.flatMap(group => group.objects)
    own.sort((a, b) => (order.indexOf(a.type) + 1 || 1e6) - (order.indexOf(b.type) + 1 || 1e6) || a.label.localeCompare(b.label))
    return { id, label: word("domain:" + id) ?? domainLabel(id), objects: own.map(object => object.type) }
  })
  const appOf = (object: GeneratedObject) => object.group || object.domain
  const placed = new Set([...grouped.flatMap(group => group.objects), ...domains.flatMap(domain => domain.objects)])
  const tinted = [...new Set([...placed].flatMap(type => listed.filter(object => object.type === type).map(appOf)))]
  for (const object of listed) object.tint = workTints[tinted.indexOf(appOf(object)) % workTints.length]!
  const decisions = (spec ?? []).flatMap(item => (item.decisions ?? []).flatMap(decision => attempt(() => projectDecision(decision, rows, objects, actions, word))))
  const budgets = (spec ?? []).flatMap(item => (item.budgets ?? []).flatMap(budget => attempt(() => projectBudget(budget, objects, actions, word("budget:" + budget.id) ?? humanLabel(budget.id)))))
  const schedules = (spec ?? []).flatMap(item => (item.schedules ?? []).flatMap(schedule => attempt(() => projectAssign(schedule, objects, actions, word("schedule:" + schedule.id) ?? humanLabel(schedule.id)))))
  const places = appPlaces(spec ?? [], domains)
  const apps = markedApps(places.apps.map(app => ({ ...app, label: word("app:" + app.id) ?? word("domain:" + app.domain) ?? domainLabel(app.domain) })))
  const spaces = places.spaces.map(space => ({ ...space, label: word("space:" + space.id) ?? (space.id === firstSpace.id ? firstSpace.label : humanLabel(space.id)) }))
  return { format: "norn-member-model/1", revision: "", domains, apps, spaces, objects: listed, actions, currencies, access, words, duties: people.duties, locales: wordLocales(words), decisions, budgets, schedules, broken }
}

type InputScope = {
  id: string; schema: Record<string, unknown>; bindings: readonly GeneratedBinding[]; objects: ReadonlyMap<string, GeneratedObject>
  overrides: ReadonlyMap<string, { readonly supplied?: Readonly<Record<string, InputSupply>> }>; evidence: InputEvidence; people: ReturnType<typeof personEvidence>
  word: (key: string) => string | undefined
}

function markReturns(actions: readonly GeneratedAction[], evidence: InputEvidence) {
  const placeOf = (action: GeneratedAction, place: Place) => action.bindings.find(binding => binding.name === place.binding)?.objectType + "." + place.property
  const steps = actions.flatMap(action => action.moves.map(move => ({ move, place: placeOf(action, move) })))
  const started = actions.flatMap(action => (evidence.actions.get(action.id)?.saved ?? []).flatMap(item => typeof item.value === "string" &&
    action.bindings.some(binding => binding.name === item.binding && binding.mode === "produce") ? [{ place: placeOf(action, item), value: item.value }] : []))
  const distances = (place: string, from: readonly string[]) => {
    const found = new Map(from.map(value => [value, 0]))
    for (const [value, far] of found) for (const step of steps) if (step.place === place && step.move.from === value && !found.has(step.move.to)) found.set(step.move.to, far + 1)
    return found
  }
  for (const { move, place } of steps) {
    const reached = distances(place, started.filter(item => item.place === place).map(item => item.value))
    const from = reached.get(move.from), to = reached.get(move.to)
    move.back = from !== undefined && to !== undefined && to < from && distances(place, [move.to]).has(move.from)
  }
}

const counted = ({ binding, property, sum }: SavedValue) => !!sum && "op" in sum && sum.op === "add" &&
  leaves(sum).length === 2 && leaves(sum).some(leaf => "value" in leaf && leaf.value === 1) &&
  leaves(sum).some(leaf => "binding" in leaf && leaf.binding === binding && leaf.property === property)

function shownPlace(objects: ReadonlyMap<string, GeneratedObject>, bindings: readonly GeneratedBinding[], place: Place) {
  const type = bindings.find(binding => binding.name === place.binding && binding.mode !== "produce")?.objectType
  return !!type && objects.get(type)!.fields.some(field => field.key === place.property && !field.marking)
}

function inputsOf({ id, schema, bindings, objects, overrides, evidence, people, word }: InputScope): GeneratedInput[] {
  const found = evidence.actions.get(id)
  const open = (place: Place | undefined) => !!place && shownPlace(objects, bindings, place)
  const produced = new Set(bindings.filter(binding => binding.mode === "produce").map(binding => binding.objectType))
  const placesOf = (key: string) => (found?.writes ?? []).filter(write => write.slot?.kind === "input" && write.slot.key === key && objects.has(write.type))
  const keys = Object.keys(schema)
  const entryOf = (key: string) => placesOf(key).find(place => objects.get(place.type)!.entry?.field === place.property && place.slot?.kind === "input")
  const guardedPlace = (write: Written) => objects.get(write.type)?.fields.find(field => field.key === write.property)?.marking !== ""
  const guardedAll = !found || found.writes.some(write => write.slot === null && guardedPlace(write))
  const byHand = new Set(keys.map(entryOf).flatMap(place => place ? [place.type] : []))
  const targets = new Map(keys.map(key => [key, placesOf(key).map(place => uniqueTarget(objects, evidence, place.type + "." + place.property, produced)).find(Boolean)]))
  const inputs = Object.entries(schema).flatMap(([key, type]): GeneratedInput[] => {
    if (!dict(type) || typeof type.kind !== "string") return []
    const places = placesOf(key), exact = found?.exact.get(key), floor = found?.floor.get(key), spot = found?.spots.get(key)
    const equal = exact && bindings.find(binding => binding.name === exact.binding)
    const named = inputProperty(objects, bindings, key)
    const written = places.find(place => place.property === key)
    const from = written ? { type: written.type, property: key } : named ? { type: named.type, property: key } : places[0] ? { type: places[0].type, property: places[0].property }
      : exact && equal && open(exact) ? { type: equal.objectType, property: exact.property } : null
    const person = !people.inputs.has(id + "." + key) ? "" : people.duties.has(id + "." + key) ? "member" as const : "account" as const
    const declared = places.map(place => suppliedBy(objects.get(place.type), place.property, overrides.get(place.type)))
    const entry = entryOf(key), shown = places.find(place => byHand.has(place.type) && objects.get(place.type)!.fields.some(field => field.key === place.property && field.entryLabel))
    const supply = entry ? "entry" as const : person ? "" : exact && open(exact) ? "exact" as const : spot && open(spot) ? "spot" as const : declared.find(kind => kind && kind !== "source") ?? (declared.length && declared.every(Boolean) ? "source" as const : "")
    const own = from && objects.get(from.type)!.fields.find(field => field.key === from.property)
    const told = word("input:" + id + "." + key) ?? (shown ? objects.get(shown.type)!.fields.find(field => field.key === shown.property)!.entryLabel : undefined)
    return [{ key, label: told ?? (own ? own.hours ? own.entryLabel : own.label : fieldLabel(key)), type: type as CoreType, values: own ? own.values : {}, person, from: shown && !entry ? { type: shown.type, property: shown.property } : from, supply, entry: entry ? objects.get(entry.type)!.entry!.value : shown ? "label" : "",
      follow: supply === "exact" ? { ...exact!, above: false } : supply === "spot" ? { ...spot!, above: false } : supply === "version" && floor && open(floor) ? floor : null,
      money: inputMoney(objects, bindings, found, places, from, schema),
      choice: !person && !supply ? inputChoice(objects, evidence, places, targets, key) : null,
      guarded: guardedAll || found!.writes.some(write => write.slot?.kind === "input" && write.slot.key === key && guardedPlace(write)) }]
  })
  for (const input of inputs) {
    const source = found?.rows.get(input.key), row = source && objects.get(source.type)
    if (source && (!row || row.fields.some(field => field.marking !== "" && Object.hasOwn(rowType(input.type)?.members ?? {}, field.key)))) input.guarded = true
    if (!row || !rowType(input.type)) continue
    input.rows = { ...source, choices: Object.fromEntries(row.fields.flatMap(({ key }) => { const target = uniqueTarget(objects, evidence, row.type + "." + key); return target ? [[key, target]] : [] })) }
    const total = inputs.find(item => item.key === source.total)
    if (total) total.supply = "total"
  }
  return inputs
}

function inputMoney(objects: ReadonlyMap<string, GeneratedObject>, bindings: readonly GeneratedBinding[], found: ActionEvidence | undefined,
  places: readonly (Place & { type: string })[], from: { type: string; property: string } | null, schema: Record<string, unknown>): InputMoney | null {
  const named = bindings.find(binding => binding.objectType === from?.type)
  const all = places.length || !from || !named ? places : [{ binding: named.name, type: from.type, property: from.property }]
  for (const place of all) {
    const money = objects.get(place.type)!.fields.find(field => field.key === place.property)?.money
    if (!money || money.via) continue
    const slot = found?.writes.find(write => write.binding === place.binding && write.property === money.currency)?.slot
    if (slot?.kind === "input") return { input: slot.key, binding: "", property: "" }
    if (slot?.kind === "field") return { input: "", binding: slot.binding, property: slot.property }
    const binding = bindings.find(item => item.name === place.binding)!
    if (binding.mode !== "produce") return { input: "", binding: binding.name, property: money.currency }
    if (dict(schema[money.currency])) return { input: money.currency, binding: "", property: "" }
    const code = found?.saved.find(item => item.binding === place.binding && item.property === money.currency)?.value
    if (typeof code === "string" && isCurrency(code)) return { input: "", binding: "", property: "", code }
  }
  return null
}

function inputChoice(objects: ReadonlyMap<string, GeneratedObject>, evidence: InputEvidence, places: readonly (Place & { type: string })[],
  targets: ReadonlyMap<string, { type: string; property: string } | undefined>, key: string): InputChoice | null {
  const own = targets.get(key)
  if (own) return { ...own, unique: true }
  for (const place of places) for (const target of targets.values()) {
    if (!target) continue
    const other = [...evidence.same.get(place.type + "." + place.property) ?? []].find(item => item.slice(0, item.lastIndexOf(".")) === target.type)
    const property = other?.slice(other.lastIndexOf(".") + 1) ?? ""
    if (property && objects.get(target.type)!.fields.some(field => field.key === property && !field.marking)) return { type: target.type, property, unique: false }
  }
  return null
}

function keyParts(objects: ReadonlyMap<string, GeneratedObject>, bindings: readonly GeneratedBinding[], found: { writes: readonly Written[] } | undefined): KeyPart[] {
  return bindings.filter(binding => binding.mode === "produce").flatMap(binding => {
    const wanted = new Set(objects.get(binding.objectType)!.keys.flat())
    return (found?.writes ?? []).filter(write => write.binding === binding.name && wanted.has(write.property)).flatMap((write): KeyPart[] => {
      const { slot } = write
      if (slot?.kind === "input") return [{ binding: binding.name, property: write.property, input: slot.key, from: null }]
      return slot?.kind === "field" ? [{ binding: binding.name, property: write.property, input: "", from: { binding: slot.binding, property: slot.property } }] : []
    })
  })
}

type DecisionSpec = NonNullable<AppletSpec["decisions"]>[number]

function countView(rows: readonly Record<string, unknown>[], id: string) {
  const found = rows.flatMap(artifact => {
    const views = v2(artifact).ext.views
    return Array.isArray(views) ? views.filter(view => dict(view) && view.viewId === id) : []
  })
  const view: unknown = found[0]
  return found.length === 1 && dict(view) ? { from: text(view.from), select: Array.isArray(view.select) ? view.select.filter(dict) : [], groupBy: strings(view.groupBy) } : null
}

function projectDecision(spec: DecisionSpec, rows: readonly Record<string, unknown>[], objects: ReadonlyMap<string, GeneratedObject>,
  actions: readonly GeneratedAction[], word: (key: string) => string | undefined): GeneratedDecision {
  const broken = (part: string) => Error("The plan " + spec.id + " needs " + part)
  const view = countView(rows, spec.view)
  const counted = view?.select.find(column => column.name === spec.count)?.value
  if (!view || view.select.length !== 2 || view.groupBy.join() !== spec.period || !dict(counted) || counted.kind !== "aggregate" || counted.fun !== "count")
    throw broken("a view that counts records for each period")
  const kind = (type: string, key: string) => {
    const field = objects.get(type)?.fields.find(item => item.key === key)
    return field && !field.marking ? field.type.kind : ""
  }
  const { plan, rates } = spec
  if (kind(plan.object, plan.period) !== "int" || kind(plan.object, plan.date) !== "date" || kind(plan.object, plan.units) !== "int" || kind(plan.object, plan.most) !== "int")
    throw broken("a schedule with a day, a date and whole numbers")
  if (kind(rates.object, rates.perUnit) !== "int" || kind(rates.object, rates.unitCost) !== "decimal" || kind(rates.object, rates.changeCost) !== "decimal" || kind(rates.object, rates.currency) !== "currency")
    throw broken("a rate with whole numbers, money and a currency")
  const action = actions.find(item => item.id === spec.action)
  const binding = action?.bindings.length === 1 ? action.bindings[0]! : undefined
  if (!action || binding?.mode !== "pin" || binding.objectType !== plan.object || action.input.length !== 1 || action.input[0]!.key !== spec.input || action.input[0]!.type.kind !== "int")
    throw broken("an action that sets one number on one day")
  return { id: spec.id, label: word("decision:" + spec.id) ?? humanLabel(spec.id), domain: spec.view.split(".")[0]!, view: spec.view, count: spec.count, period: spec.period,
    population: view.from, plan: { ...plan }, action: spec.action, input: spec.input, binding: binding.name, canApply: true, rates: { ...rates },
    horizon: spec.horizon, history: spec.history }
}

const humanLabel = (id: string) => fieldLabel(id.replaceAll("-", "_"))

export function memberModel(artifacts: readonly unknown[], roles: readonly string[], revision: string, spec?: AppletSpec[], places: readonly string[] = []): MemberModel {
  const full = projectModel(artifacts, spec)
  const held = new Set(roles)
  const granted = full.actions.filter(action => action.roles.some(role => held.has(role)))
    .map(action => ({ ...action, roles: action.roles.filter(role => held.has(role)) }))
  const opens = (type: string) => !full.access.reads.has(type) || [...full.access.reads.get(type)!].some(role => held.has(role))
  const readable = new Set(full.objects.filter(object => [...full.access.reads.get(object.type) ?? []].some(role => held.has(role)))
    .map(object => object.type))
  for (const action of granted) for (const binding of action.bindings) readable.add(binding.objectType)
  for (const action of granted) for (const { rows } of action.input) if (rows) readable.add(rows.type)
  for (const { type, lines } of full.objects) if (lines && readable.has(type)) readable.add(lines.input.rows!.type)
  const objects = full.objects.filter(object => readable.has(object.type)).map(object => ({
    ...object,
    ...object.lines ? { lines: { ...object.lines, shared: opens(object.lines.input.rows!.type) } } : {},
    fields: object.fields.map(field => ({ ...field, revealable: !!field.marking &&
      [...full.access.reveals.get(field.marking) ?? []].some(role => held.has(role)) })),
  }))
  const reads = new Set(full.objects.filter(object => [...full.access.reads.get(object.type) ?? []].some(role => held.has(role))).map(object => object.type))
  for (const object of objects) for (const field of object.fields) if (field.money?.via && !reads.has(field.money.via.type)) field.money = null
  for (const object of objects) for (const field of object.fields) if (field.added && !reads.has(field.added.type)) delete field.added
  for (const object of objects) object.measures = object.measures.filter(measure => spotsIn(object.type, measure).every(spot => {
    const field = reads.has(spot.type) ? full.objects.find(item => item.type === spot.type)?.fields.find(item => item.key === spot.property) : undefined
    return !!field && (!field.marking || [...full.access.reveals.get(field.marking) ?? []].some(role => held.has(role)))
  }))
  for (const object of objects) object.traces = object.traces.filter(trace => trace.type === object.type || reads.has(trace.type))
  const actions = granted.map(action => ({ ...action, input: action.input.map(input => input.choice && !reads.has(input.choice.type) ? { ...input, choice: null } : input) }))
  const domains = full.domains.map(domain => ({ ...domain, objects: domain.objects.filter(type => readable.has(type) && (reads.has(type) || !full.access.reads.has(type))) }))
    .filter(domain => domain.objects.length)
  const decisions = full.decisions.filter(decision => [decision.population, decision.plan.object, decision.rates.object].every(type => reads.has(type)))
    .map(decision => ({ ...decision, canApply: actions.some(action => action.id === decision.action) }))
  const budgets = readableBudgets(full.budgets, reads, actions)
  const schedules = readableAssigns(full.schedules, reads, actions, objects)
  const planned = new Set([...decisions, ...budgets, ...schedules].map(plan => plan.domain))
  const shown = new Set(domains.flatMap(domain => domain.objects))
  const apps = full.apps.map(app => ({ ...app, objects: app.objects.filter(type => shown.has(type)) })).filter(app => app.objects.length || app.id === app.domain && planned.has(app.domain))
  const kept = new Set(places.map(place => full.spaces.find(space => space.id === place)?.id ?? full.spaces[0]?.id))
  const spaces = full.spaces.filter(space => kept.has(space.id) || apps.some(app => app.space === space.id))
  return { format: "norn-member-model/1", revision, domains, apps, spaces, objects, actions, currencies: full.currencies, locales: full.locales, decisions, budgets, schedules }
}

export type CompanyPlaces = { spaces: readonly { id: string; label: string }[]; apps: readonly { id: string; label: string; icon: AppMark | ""; space: string }[] }

export function companyPlaces(artifacts: readonly unknown[], spec: AppletSpec[], namespaces: readonly string[]): CompanyPlaces {
  const { apps, spaces } = projectModel(artifacts, spec)
  return { spaces: spaces.map(({ id, label }) => ({ id, label })), apps: apps.filter(app => namespaces.includes(app.domain)).map(({ id, label, icon, space }) => ({ id, label, icon, space })) }
}

export function ownedModel(model: MemberModel, namespaces?: readonly string[], described?: readonly string[]): MemberModel {
  if (!namespaces) return model
  const owned = (id: string) => namespaces.includes(id.split(".")[0]!)
  const open = (object: GeneratedObject) => !described || !owned(object.type) || described.includes(object.type.split(".")[0]!) ? object : { ...object, fields: object.fields.filter(field => !field.marking || field.revealable) }
  const actions = model.actions.filter(action => owned(action.id))
  const bound = new Set(actions.flatMap(action => action.bindings.map(binding => binding.objectType)))
  return { ...model, actions, domains: model.domains.filter(domain => owned(domain.id)), apps: model.apps.filter(app => owned(app.domain)), objects: model.objects.filter(object => owned(object.type) || bound.has(object.type)).map(open),
    decisions: model.decisions.filter(decision => owned(decision.view)), budgets: model.budgets.filter(plan => owned(plan.versions.object)) }
}

function inputProperty(objects: ReadonlyMap<string, GeneratedObject>, bindings: readonly GeneratedBinding[], key: string) {
  for (const binding of bindings) {
    const field = objects.get(binding.objectType)?.fields.find(item => item.key === key)
    if (field) return { type: binding.objectType, label: field.label, values: field.values }
  }
  return undefined
}

type LabelKey = { key: string; sources: string[]; english: string }

function labelKeys(model: MemberModel, area: string): LabelKey[] {
  const keys: LabelKey[] = []
  const add = (key: string, english: string, ...sources: string[]) => { keys.push({ key, english, sources: [...sources, key] }) }
  const name = (type: string) => {
    const object = model.objects.find(item => item.type === type)
    add("objectType:" + type, object?.label ?? "")
    add("plural:" + type, object?.plural ?? "")
  }
  if (!area) {
    for (const domain of model.domains) {
      add("domain:" + domain.id, domain.label)
      for (const type of domain.objects) { name(type); add("group:" + type, model.objects.find(item => item.type === type)?.group ?? "") }
    }
    for (const app of model.apps) add("app:" + app.id, app.label, "domain:" + app.domain)
    for (const space of model.spaces) add("space:" + space.id, space.label)
    for (const decision of model.decisions) add("decision:" + decision.id, decision.label)
    for (const budget of model.budgets) add("budget:" + budget.id, budget.label)
    for (const schedule of model.schedules) {
      add("schedule:" + schedule.id, schedule.label)
      const publish = schedule.decides ? model.actions.find(action => action.id === schedule.actions.publish) : undefined
      if (publish) add("action:" + publish.id, publish.label)
    }
    return keys
  }
  const objects = new Map(model.objects.map(object => [object.type, object]))
  const own = model.objects.filter(object => object.domain === area)
  const actions = model.actions.filter(action => action.domain === area || action.bindings.some(binding => objects.get(binding.objectType)?.domain === area))
  const mentioned = new Set([...own.flatMap(object => [object.type, ...object.links.map(link => link.target)]),
    ...actions.flatMap(action => action.bindings.map(binding => binding.objectType))])
  for (const type of mentioned) {
    const object = objects.get(type)
    if (!object) continue
    name(type)
    if (object.domain === area) continue
    for (const field of object.fields) if (field.key === object.title || object.columns.includes(field.key))
      for (const option of enumValues(field.type)) add("enumValue:" + type + "." + field.key + "=" + option, field.values[option] ?? option)
  }
  for (const domain of model.domains) if (domain.id === area) add("domain:" + domain.id, domain.label)
  for (const object of own) add("group:" + object.type, object.group)
  for (const object of own) {
    for (const field of object.fields) {
      add((field.hours ? "hours:" : "property:") + object.type + "." + field.key, field.label)
      add((field.hours ? "property:" : "entry:") + object.type + "." + field.key, field.entryLabel)
      for (const option of enumValues(field.type)) add("enumValue:" + object.type + "." + field.key + "=" + option, field.values[option] ?? option)
    }
    for (const trace of object.traces) add("action:" + trace.action, trace.label)
    for (const link of object.links) add("property:" + object.type + "." + link.name, link.label)
    for (const state of object.lifecycle?.states ?? []) add("enumValue:" + object.type + "." + object.lifecycle!.property + "=" + state, object.lifecycle!.labels[state] ?? state)
  }
  for (const start of model.actions) if (start.bindings.some(binding => binding.mode === "produce" && mentioned.has(binding.objectType))) add("action:" + start.id, start.label)
  for (const action of actions) {
    add("action:" + action.id, action.label)
    for (const input of action.input) {
      const key = "input:" + action.id + "." + input.key, from = input.from
      const place = from ? from.type + "." + from.property : ""
      add(key, input.label, ...from ? ["property:" + place, ...input.entry && input.supply !== "entry" ? ["entry:" + place] : []] : [])
      if (from) for (const option of enumValues(input.type)) add(key + "=" + option, input.values[option] ?? option, "enumValue:" + place + "=" + option)
    }
    for (const binding of action.bindings) if (binding.label) add("input:" + action.id + "." + binding.name, binding.label)
    for (const refusal of action.refusals) add("refusal:" + refusal.code, refusal.message)
  }
  return keys
}

const worded = (words: ReadonlyMap<string, Readonly<Record<string, string>>>, sources: readonly string[], locale: string) =>
  sources.flatMap(source => pickText(words.get(source), locale) || []).at(-1)

export function memberLabels(artifacts: readonly unknown[], roles: readonly string[], revision: string, area: string, locale: string,
  spec?: AppletSpec[], namespaces?: readonly string[], places: readonly string[] = [], described?: readonly string[]): MemberLabels {
  const { words } = projectModel(artifacts, spec)
  const labels = Object.fromEntries(labelKeys(ownedModel(memberModel(artifacts, roles, revision, spec, places), namespaces, described), area).flatMap(({ key, sources }) => {
    const found = worded(words, sources, locale)
    return found ? [[key, found]] : []
  }))
  return { format: "norn-member-labels/1", revision, area, locale, labels }
}

export function missingLabels(artifacts: readonly unknown[], locale: string, spec?: AppletSpec[]): { key: string; english: string }[] {
  const shown = spec?.map(applet => ({ ...applet, ...applet.objects ? { objects: Object.fromEntries(Object.entries(applet.objects).map(([type, item]) => [type, { ...item, hidden: false }])) } : {} }))
  const { access, words } = projectModel(artifacts, shown)
  const roles = [...new Set([...access.grants.values(), ...access.reads.values(), ...access.reveals.values()].flatMap(set => [...set]))]
  const model = memberModel(artifacts, roles, "", shown), missing = new Map<string, string>()
  for (const area of ["", ...model.domains.map(domain => domain.id)]) for (const { english, sources } of labelKeys(model, area))
    if (english && !worded(words, sources, locale) && (!sources[0]!.startsWith("space:") || words.has(sources[0]!))) missing.set(sources[0]!, english)
  return [...missing].map(([key, english]) => ({ key, english })).sort((a, b) => a.key < b.key ? -1 : 1)
}

function nameStages(objects: GeneratedObject[]) {
  for (const log of objects) {
    const told = local(log.type) === "StepEvent" ? objects.find(object => object.type === log.links.find(link => link.name === "record")?.target) : undefined
    const stages = told?.fields.find(field => field.key === (told.lifecycle?.property ?? "stage"))?.values
    if (stages) for (const field of log.fields) if (field.type.kind === "text" && (field.key === "from_stage" || field.key === "to_stage")) field.values = stages
  }
  return objects
}

export function localizeModel(model: MemberModel, labels: Readonly<Record<string, string>>): MemberModel {
  const word = (key: string, own: string) => Object.hasOwn(labels, key) ? labels[key]! : own
  const values = (prefix: string, options: readonly string[], own: Readonly<Record<string, string>>) =>
    ({ ...own, ...Object.fromEntries(options.flatMap(option => Object.hasOwn(labels, prefix + "=" + option) ? [[option, labels[prefix + "=" + option]!]] : [])) })
  return { ...model,
    domains: model.domains.map(domain => ({ ...domain, label: word("domain:" + domain.id, domain.label) })),
    apps: model.apps.map(app => ({ ...app, label: word("app:" + app.id, word("domain:" + app.domain, app.label)) })),
    spaces: model.spaces.map(space => ({ ...space, label: word("space:" + space.id, space.label) })),
    decisions: model.decisions.map(decision => ({ ...decision, label: word("decision:" + decision.id, decision.label) })),
    budgets: model.budgets.map(budget => ({ ...budget, label: word("budget:" + budget.id, budget.label) })),
    schedules: model.schedules.map(schedule => ({ ...schedule, label: word("schedule:" + schedule.id, schedule.label),
      decides: schedule.decides && word("action:" + schedule.actions.publish, schedule.decides) })),
    objects: nameStages(model.objects.map(object => ({ ...object,
      label: word("objectType:" + object.type, object.label),
      plural: word("plural:" + object.type, word("objectType:" + object.type, object.plural)),
      group: word("group:" + object.type, object.group),
      fields: object.fields.map(field => ({ ...field, label: word((field.hours ? "hours:" : "property:") + object.type + "." + field.key, field.label), entryLabel: word((field.hours ? "property:" : "entry:") + object.type + "." + field.key, field.entryLabel),
        values: values("enumValue:" + object.type + "." + field.key, enumValues(field.type), field.values) })),
      traces: object.traces.map(trace => ({ ...trace, label: word("action:" + trace.action, trace.label) })),
      links: object.links.map(link => ({ ...link, label: word("property:" + object.type + "." + link.name, link.label) })),
      lifecycle: object.lifecycle && { ...object.lifecycle,
        labels: values("enumValue:" + object.type + "." + object.lifecycle.property, object.lifecycle.states, object.lifecycle.labels) } }))),
    actions: model.actions.map(action => ({ ...action, label: word("action:" + action.id, action.label),
      bindings: action.bindings.map(binding => binding.label ? { ...binding, label: word("input:" + action.id + "." + binding.name, binding.label) } : binding),
      input: action.input.map(input => ({ ...input, label: word("input:" + action.id + "." + input.key, input.label),
        values: values("input:" + action.id + "." + input.key, enumValues(input.type), input.values) })),
      refusals: action.refusals.map(refusal => ({ ...refusal, message: word("refusal:" + refusal.code, refusal.message) })) })),
  }
}

export const hasLocale = (model: MemberModel, locale: string) => model.locales.some(tag => sameLanguage(tag, locale))

export function eligiblePeople(artifacts: readonly unknown[], roles: readonly string[], action: string, members: readonly { id: string; name: string; roles: readonly string[] }[]) {
  const held = new Set(roles)
  const full = projectModel(artifacts)
  const granted = full.actions.find(item => item.id === action && item.roles.some(role => held.has(role)))
  if (!granted) return null
  return Object.fromEntries(granted.input.filter(input => input.person === "member").map(input => {
    const duties = full.duties.get(action + "." + input.key)!.map(id => new Set(full.actions.find(item => item.id === id)?.roles ?? []))
    return [input.key, members.filter(member => duties.every(allowed => member.roles.some(role => allowed.has(role))))
      .map(({ id, name }) => ({ id, name }))]
  }))
}

export class UnknownEntry extends Error {
  readonly cosmetic: boolean
  constructor(entry: string) {
    super("The applet has an entry this version doesn’t know: " + entry)
    this.cosmetic = /(^|\.)(id|icon)$/.test(entry)
  }
}

const readApplet = (raw: unknown): AppletSpec => Schema.decodeUnknownSync(AppletSpecSchema)(raw)

function unknownEntries(raw: unknown, read: unknown, path = ""): string[] {
  if (Array.isArray(raw) && Array.isArray(read)) return raw.flatMap((item, at) => unknownEntries(item, read[at], path + "[" + at + "]"))
  if (!dict(raw) || !dict(read)) return []
  return Object.entries(raw).flatMap(([key, value]) => {
    const place = path ? path + "." + key : key
    return Object.hasOwn(read, key) ? unknownEntries(value, read[key], place) : [place]
  })
}

export function unknownIcons(raw: unknown) {
  const spec = readApplet(raw)
  return [...(spec.spaces ?? []).flatMap(({ id, icon }) => icon && !iconWords.includes(icon) ? ["space " + id + ": " + icon] : []), ...Object.entries(spec.objects ?? {}).flatMap(([type, { icon, detail }]) => [
    ...icon && !iconWords.includes(icon) ? [type + ": " + icon] : [],
    ...Object.entries(detail?.icons ?? {}).filter(([, word]) => !fieldIconWords.includes(word)).map(([field, word]) => type + "." + field + ": " + word)])]
}

function knownIcons(spec: AppletSpec): AppletSpec {
  const placed = { ...spec, ...spec.spaces ? { spaces: spec.spaces.map(({ icon, ...space }) => ({ ...space, ...icon && iconWords.includes(icon) ? { icon } : {} })) } : {} }
  if (!spec.objects) return placed
  return { ...placed, objects: Object.fromEntries(Object.entries(spec.objects).map(([type, { icon, detail, ...rest }]) => [type, { ...rest,
    ...icon && iconWords.includes(icon) ? { icon } : {},
    ...detail ? { detail: { ...detail, ...detail.icons ? { icons: Object.fromEntries(Object.entries(detail.icons).filter(([, word]) => fieldIconWords.includes(word))) } : {} } } : {} }])) }
}

type Draft<T> = { -readonly [K in keyof T]: T[K] }
type ObjectSpec = NonNullable<AppletSpec["objects"]>[string]

const without = <T extends object, K extends keyof T>(value: T, ...keys: K[]): Omit<T, K> =>
  Object.fromEntries(Object.entries(value).filter(([key]) => !keys.includes(key as K))) as Omit<T, K>

function fittedObject(type: string, item: ObjectSpec, object: GeneratedObject, actions: readonly GeneratedAction[], refuse: (problem: Error) => void): ObjectSpec {
  const fields = new Map(object.fields.map(field => [field.key, field]))
  const held = (key: string) => fields.has(key) || void refuse(Error("The applet names a field that " + type + " does not have: " + key))
  const open = (key: string) => held(key) && (!fields.get(key)!.marking || void refuse(Error("A protected value cannot lead " + type)))
  const next: Draft<ObjectSpec> = { ...item }
  if (item.technical) next.technical = item.technical.filter(held)
  if (item.hours) next.hours = Object.fromEntries(Object.entries(item.hours).filter(([key]) => held(key) &&
    (plain(fields.get(key)!.type).kind === "int" && !fields.get(key)!.money || void refuse(Error("The applet cannot show " + type + "." + key + " as hours, because it is not a whole number")))))
  if (item.supplied) next.supplied = Object.fromEntries(Object.entries(item.supplied).filter(([name, how]) => {
    const kind = fields.get(name), value = kind && plain(kind.type)
    const fits = !value ? false : how === "now" ? value.kind === "instant" : how === "version" ? value.kind === "int"
      : value.kind === "text" && (how === "digest" ? (value.maxBytes ?? 64) >= 64 : object.keys.some(parts => parts.includes(name)))
    return fits || void refuse(Error("The applet cannot supply " + type + "." + name + " as " + how))
  }))
  if (item.entry) {
    const { field, value, labels } = item.entry
    if (!enumValues(fields.get(field)?.type ?? { kind: "text" }).includes(value)) {
      refuse(Error("The applet cannot mark how " + type + " was entered with " + field))
      delete next.entry
    } else if (labels) next.entry = { ...item.entry, labels: Object.fromEntries(Object.entries(labels).filter(([key]) => held(key))) }
  }
  if (item.detail) {
    const { lead, facts, icons, trend } = item.detail, detail: Draft<NonNullable<ObjectSpec["detail"]>> = { ...item.detail }
    if (lead && !open(lead)) delete detail.lead
    if (facts) detail.facts = facts.filter(held)
    if (icons) detail.icons = Object.fromEntries(Object.entries(icons).filter(([key]) => held(key)))
    if (trend && ![trend.field, trend.by].every(open)) delete detail.trend
    next.detail = detail
  }
  if (item.columns) {
    const columns = item.columns.filter(held)
    if (columns.length || !item.columns.length) next.columns = columns
    else delete next.columns
  }
  if (item.sort && !held(item.sort.field)) delete next.sort
  if (item.primary && !actions.some(action => action.id === item.primary && action.bindings.some(binding => binding.objectType === type))) {
    refuse(Error("The primary action of " + type + " does not apply to it"))
    delete next.primary
  }
  return next
}

export function fittedApplet(raw: unknown, artifacts?: readonly unknown[]): { spec: AppletSpec; problems: Error[] } {
  const read = readApplet(raw), given = knownIcons(read), problems: Error[] = unknownEntries(raw, read).map(entry => new UnknownEntry(entry)), plans = new Set<string>()
  const refuse = (problem: Error) => { problems.push(problem) }
  const once = ({ id }: { id: string }) => !plans.has(id) && !!plans.add(id) || void refuse(Error("The applet names a plan twice"))
  const spaces = new Set<string>(), claims = new Set<string>(), apps = new Set<string>()
  const spec: Draft<AppletSpec> = { ...given, ...given.decisions ? { decisions: given.decisions.filter(once) } : {}, ...given.budgets ? { budgets: given.budgets.filter(once) } : {}, ...given.schedules ? { schedules: given.schedules.filter(once) } : {} }
  if (given.spaces) spec.spaces = given.spaces.filter(space => !spaces.has(space.id) && !!spaces.add(space.id) || void refuse(Error("The applet names a space twice")))
    .map(space => !space.apps ? space : { ...space, apps: space.apps.filter(app => !claims.has(app) && !!claims.add(app) || void refuse(Error("The applet puts an app in two spaces"))) })
  const named = groupedApps(given)
  if (given.groups) spec.groups = given.groups.filter((_, at) => !apps.has(named[at]!.id) && !!apps.add(named[at]!.id) || void refuse(Error("The applet names an app twice")))
  if (!artifacts) return { spec, problems }
  const full = projectModel(artifacts), objects = new Map(full.objects.map(object => [object.type, object])), actions = new Map(full.actions.map(action => [action.id, action]))
  if (spec.objects) spec.objects = Object.fromEntries(Object.entries(spec.objects).flatMap(([type, item]) => {
    const object = objects.get(type)
    if (object) return [[type, fittedObject(type, item, object, full.actions, refuse)]]
    refuse(Error("The applet names an object that is not installed: " + type))
    return []
  }))
  if (spec.groups) spec.groups = spec.groups.map(group => ({ ...group, objects: group.objects.filter(type => objects.has(type) || void refuse(Error("The applet groups an object that is not installed: " + type))) })).filter(group => group.objects.length)
  if (spec.actions) spec.actions = Object.fromEntries(Object.entries(spec.actions).flatMap(([id, item]) => {
    const action = actions.get(id)
    if (!action) {
      refuse(Error("The applet names an action that is not installed: " + id))
      return []
    }
    return [[id, !item.inputs ? item : { ...item, inputs: Object.fromEntries(Object.entries(item.inputs).filter(([key]) =>
      action.input.some(input => input.key === key) || action.bindings.some(binding => binding.name === key && binding.mode !== "produce") || void refuse(Error("The applet names a value that " + id + " does not take: " + key)))) }]]
  }))
  for (const action of full.actions) {
    const types = action.bindings.map(binding => binding.objectType)
    if (!types.length || !types.every(type => spec.objects?.[type]?.hidden)) continue
    refuse(Error("Hiding these objects would leave " + action.id + " unreachable"))
    spec.objects = { ...spec.objects, ...Object.fromEntries(types.map(type => [type, without(spec.objects![type]!, "hidden")])) }
  }
  problems.push(...projectModel(artifacts, [spec]).broken)
  return { spec, problems }
}

export function appletSpec(raw: unknown, artifacts?: readonly unknown[]) {
  const { spec, problems: [problem] } = fittedApplet(raw, artifacts)
  if (problem) throw problem
  return spec
}

export type EntryPoint = { action: string; page: string; object: string; scope: "record" | "list" }
export type DeskPage = { id: string; source: string; actions: readonly string[] }

export function withDesks(model: MemberModel, pages: readonly DeskPage[]): MemberModel {
  const installed = new Set(pages.map(page => page.id))
  const bySource = new Map(pages.map(page => [page.source, page.id]))
  const byAction = new Map(pages.flatMap(page => page.actions.map(action => [action, page.id] as const)))
  return { ...model,
    objects: model.objects.map(object => ({ ...object, desk: installed.has(object.desk) ? object.desk : bySource.get(object.type) ?? "" })),
    actions: model.actions.map(action => ({ ...action, desk: byAction.get(action.id) ?? "" })) }
}

export const generatedPageId = (type: string) => {
  const slug = ("g-" + type.replace(".", "-").replace(/([a-z0-9])([A-Z])/g, "$1-$2").toLowerCase().replace(/[^a-z0-9-]/g, "-"))
  return slug.length <= 40 ? slug : slug.slice(0, 31) + "-" + slug.length.toString(36) + slug.split("").reduce((n, c) => (n * 31 + c.charCodeAt(0)) % 46656, 7).toString(36)
}

export function entryPoints(model: MemberModel): EntryPoint[] {
  const shown = new Set(model.domains.flatMap(domain => domain.objects))
  const desks = new Map(model.objects.filter(object => object.desk).map(object => [object.type, object.desk]))
  const sources = new Map([...desks].map(([type, desk]) => [desk, type]))
  const point = (action: GeneratedAction, object: string, scope: "record" | "list"): EntryPoint =>
    ({ action: action.id, page: desks.get(object) ?? generatedPageId(object), object, scope })
  const natural = (action: GeneratedAction): EntryPoint | undefined => {
    const target = action.bindings.find(binding => binding.mode !== "produce" && shown.has(binding.objectType) && !vouches(action, binding.name))
    if (target) return point(action, target.objectType, "record")
    const produced = action.bindings.find(binding => shown.has(binding.objectType))
    const own = model.domains.find(domain => domain.id === action.domain)?.objects ?? []
    const fallback = produced?.objectType ?? own.find(type => !desks.has(type)) ?? own[0]
    return fallback ? point(action, fallback, "list") : undefined
  }
  const started = (action: GeneratedAction, parent: string) => {
    const held = action.bindings.filter(binding => binding.mode !== "produce")
    const made = action.bindings.find(binding => binding.mode === "produce" && shown.has(binding.objectType))?.objectType
    return made && made !== parent && made.split(".")[0] === action.domain && held.every(binding => binding.mode === "pin" && !action.writes.includes(binding.name)) ? [point(action, made, "list")] : []
  }
  return model.actions.flatMap((action): EntryPoint[] => {
    const way = natural(action), source = sources.get(action.desk)
    if (!way) return []
    if (way.scope === "record") return [way, ...started(action, way.object)]
    return way.scope === "list" && source && source !== way.object ? [way, point(action, source, "list")] : [way]
  })
}

export type SurfaceCoverage = { surface: string; covers: string[] }

export function generatedCoverage(model: MemberModel): SurfaceCoverage[] {
  const points = entryPoints(model)
  return model.domains.flatMap(domain => domain.objects).flatMap(type => {
    const object = model.objects.find(item => item.type === type)!
    if (object.desk) return []
    const page = generatedPageId(type)
    const kinds = [...new Set(object.fields.map(field => "render:value:" + (field.type.kind === "option" && dict(field.type.inner)
      ? text(field.type.inner.kind) : field.type.kind)))]
    const record = points.filter(point => point.page === page && point.scope === "record")
    const list = points.filter(point => point.page === page && point.scope === "list")
    const acted = model.actions.filter(action => [...record, ...list].some(point => point.action === action.id))
    return [
      { surface: "generated.list:" + type, covers: ["render:object:" + type, ...list.map(point => "act:action:" + point.action)] },
      { surface: "generated.record:" + type, covers: ["render:object:" + type, ...kinds,
        ...object.lifecycle ? ["render:lifecycle:" + type] : [],
        ...object.fields.some(field => field.marking) ? ["render:marking:" + type] : [],
        ...record.map(point => "act:action:" + point.action),
        ...[...new Set(acted.flatMap(action => action.effects))].map(effect => "render:effect:" + effect)] },
    ]
  })
}
