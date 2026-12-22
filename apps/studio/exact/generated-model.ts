import * as Schema from "effect/Schema"
import { decodeStrict } from "./studio-schema.ts"
import type { WorkEffect } from "./work-items.ts"

export type CoreType = import("./work-form.ts").IrType

export type GeneratedField = {
  key: string
  label: string
  type: CoreType
  marking: string
  revealable: boolean
  tones: Record<string, string>
}

export type GeneratedLink = { name: string; label: string; target: string; many: boolean }
export type GeneratedTransition = { action: string; from: string[]; to: string }
export type GeneratedLifecycle = { property: string; states: string[]; initial: string[]; terminal: string[]; transitions: GeneratedTransition[] }

export type GeneratedObject = {
  type: string
  domain: string
  label: string
  plural: string
  fields: GeneratedField[]
  key: string[]
  title: string
  columns: string[]
  sort: { field: string; descending: boolean } | null
  primary: string
  desk: string
  group: string
  consumption: string
  lifecycle: GeneratedLifecycle | null
  links: GeneratedLink[]
}

export type GeneratedBinding = { name: string; mode: "pin" | "consume" | "produce"; objectType: string }
export type GeneratedInput = { key: string; label: string; type: CoreType }
export type GeneratedTimer = { id: string; action: string; after: string; daily: boolean }

export type GeneratedAction = {
  id: string
  domain: string
  label: string
  bindings: GeneratedBinding[]
  input: GeneratedInput[]
  refusals: { code: string; message: string }[]
  effects: WorkEffect[]
  effectSummary: string
  timers: GeneratedTimer[]
  separation: string[]
  roles: string[]
  desk: string
}

export type GeneratedDomain = { id: string; label: string; objects: string[] }

export type MemberModel = {
  format: "norn-member-model/1"
  revision: string
  domains: GeneratedDomain[]
  objects: GeneratedObject[]
  actions: GeneratedAction[]
}

const Name = Schema.String.check(Schema.isPattern(/^[a-z][a-z0-9_]{0,63}\.[A-Za-z][A-Za-z0-9_]{0,63}$/))
const Label = Schema.String.check(Schema.isMinLength(1), Schema.isMaxLength(120))
const Field = Schema.String.check(Schema.isPattern(/^[a-z][a-z0-9_]{0,63}$/))

export const AppletSpecSchema = Schema.Struct({
  format: Schema.Literal("norn-applet/1"),
  domain: Schema.optionalKey(Schema.Struct({ id: Schema.String.check(Schema.isPattern(/^[a-z][a-z0-9_]{0,63}$/)), label: Label })),
  groups: Schema.optionalKey(Schema.Array(Schema.Struct({ label: Label, objects: Schema.Array(Name).check(Schema.isMinLength(1)) }))
    .check(Schema.isMaxLength(24))),
  objects: Schema.optionalKey(Schema.Record(Name, Schema.Struct({
    label: Schema.optionalKey(Label),
    plural: Schema.optionalKey(Label),
    columns: Schema.optionalKey(Schema.Array(Field).check(Schema.isMaxLength(8))),
    sort: Schema.optionalKey(Schema.Struct({ field: Field, descending: Schema.optionalKey(Schema.Boolean) })),
    primary: Schema.optionalKey(Name),
    hidden: Schema.optionalKey(Schema.Boolean),
    desk: Schema.optionalKey(Schema.String.check(Schema.isPattern(/^[a-z][a-z0-9-]{0,39}$/))),
  }))),
  actions: Schema.optionalKey(Schema.Record(Name, Schema.Struct({ label: Label }))),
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

const titleKeys = ["display_name", "name", "title", "label", "customer", "subject", "description"]

function titleField(fields: GeneratedField[], key: string[], hint: string) {
  if (hint && fields.some(field => field.key === hint)) return hint
  const textual = fields.filter(field => field.type.kind === "text" && !field.marking)
  return titleKeys.find(name => textual.some(field => field.key === name)) ?? key.find(name => textual.some(field => field.key === name)) ??
    textual.find(field => /(_ref|_code|reference|code)$/.test(field.key))?.key ?? textual[0]?.key ?? ""
}

function defaultSort(fields: GeneratedField[], columns: string[]) {
  const dated = columns.find(key => ["date", "instant"].includes(fields.find(field => field.key === key)?.type.kind ?? ""))
  return dated ? { field: dated, descending: true } : null
}

function defaultColumns(fields: GeneratedField[], title: string, lifecycle: GeneratedLifecycle | null, hinted: string[]) {
  const known = new Set(fields.map(field => field.key))
  const chosen = hinted.filter(name => known.has(name))
  if (chosen.length) return chosen.slice(0, 6)
  const visible = fields.filter(field => !field.marking && field.key !== title && field.key !== lifecycle?.property &&
    !/_(by|digest|version)$|^(id|definition_version|revision)$/.test(field.key))
  const rank = (field: GeneratedField) => /amount|total|balance|price|quantity|_minor$/.test(field.key) ? 0
    : ["date", "instant"].includes(field.type.kind) ? 1 : field.type.kind === "enum" ? 2 : /_ref$|_code$/.test(field.key) ? 3 : 4
  return [title, ...(lifecycle ? [lifecycle.property] : []), ...visible.sort((a, b) => rank(a) - rank(b)).map(field => field.key)]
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
    terminal: dict(canonical) ? strings(canonical.terminal) : [], transitions }
}

function effectsOf(payload: Record<string, unknown>, action: Record<string, unknown>) {
  const effects = new Set<WorkEffect>()
  const declared = dict(payload.uiEffects) ? payload.uiEffects : dict(action.uiEffects) ? action.uiEffects : {}
  const listed = (value: unknown) => Array.isArray(value) ? value : []
  if (listed(action.commands).length || listed(payload.commands).length) { effects.add("external"); effects.add("async") }
  if (declared.destructive === true || [...listed(payload.writes), ...listed(action.writes)].some(write => dict(write) && write.change === "deleted"))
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

export function projectModel(artifacts: readonly unknown[], spec?: AppletSpec[]): MemberModel & { access: Policy } {
  const rows = artifacts.flatMap(raw => {
    if (!dict(raw)) return []
    return [dict(raw.artifact) ? raw.artifact : raw]
  })
  const objects = new Map<string, GeneratedObject>()
  const overrides = new Map((spec ?? []).flatMap(item => Object.entries(item.objects ?? {})))
  const actionNames = new Map((spec ?? []).flatMap(item => Object.entries(item.actions ?? {})))
  const groupOf = new Map((spec ?? []).flatMap(item => item.groups ?? []).flatMap(group => group.objects.map(type => [type, group.label] as const)))
  for (const artifact of rows) {
    if (artifact.kind !== "entity") continue
    const { payload, ext } = v2(artifact)
    const object = dict(ext.object) ? ext.object : undefined
    if (!object || ext.synthesizedStub === true || payload.interface !== undefined || !text(object.name)) continue
    const type = text(object.name)
    const presentation = dict(object.presentation) ? object.presentation : {}
    const shown = dict(presentation.fields) ? presentation.fields : {}
    const properties = dict(object.properties) ? object.properties : {}
    const fields = Object.entries(properties).flatMap(([key, value]): GeneratedField[] => {
      if (!dict(value) || !dict(value.type) || typeof value.type.kind !== "string") return []
      const hint = dict(shown[key]) ? shown[key] : {}
      if (hint.hidden === true || hint.technical === true) return []
      const tones: Record<string, string> = {}
      if (dict(hint.values)) for (const [option, info] of Object.entries(hint.values)) if (dict(info) && text(info.tone)) tones[option] = text(info.tone)
      return [{ key, label: text(hint.label) || fieldLabel(key), type: value.type as CoreType,
        marking: strings(value.markings)[0] ?? "", revealable: false, tones }]
    })
    const key = Array.isArray(object.unique) && Array.isArray(object.unique[0]) ? strings(object.unique[0]) : []
    const lifecycle = lifecycleOf(payload, object)
    const override = overrides.get(type)
    const title = titleField(fields, key, text(presentation.titleProperty))
    const columns = defaultColumns(fields, title, lifecycle, [...override?.columns ?? strings(presentation.summaryColumns)])
    const label = override?.label ?? (text(presentation.title) || typeLabel(type))
    const links = dict(object.links) ? Object.entries(object.links).flatMap(([name, link]) => dict(link) && text(link.target)
      ? [{ name, label: fieldLabel(name), target: text(link.target), many: dict(link.cardinality) && link.cardinality.to === "many" }] : []) : []
    objects.set(type, {
      type, domain: type.split(".")[0]!, label, plural: override?.plural ?? pluralLabel(label), fields, key, title,
      columns, sort: override?.sort ? { field: override.sort.field, descending: !!override.sort.descending } : defaultSort(fields, columns),
      primary: override?.primary ?? "", desk: override?.desk ?? "", group: groupOf.get(type) ?? "", consumption: text(object.consumption), lifecycle, links,
    })
  }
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
  const actions = parsed.map(({ id, payload, ext, action, contract }): GeneratedAction => {
    const bindings = (Array.isArray(contract.bindings) ? contract.bindings : []).flatMap(binding =>
      dict(binding) && ["pin", "consume", "produce"].includes(text(binding.mode)) && text(binding.name) && objects.has(text(binding.objectType))
        ? [{ name: text(binding.name), mode: text(binding.mode) as GeneratedBinding["mode"], objectType: text(binding.objectType) }] : [])
    const schema = dict(action.inputSchema) ? action.inputSchema : {}
    const input = Object.entries(schema).flatMap(([key, type]) => dict(type) && typeof type.kind === "string"
      ? [{ key, label: fieldLabel(key), type: type as CoreType }] : [])
    const refusals = (Array.isArray(ext.refusals) ? ext.refusals : []).flatMap(item =>
      dict(item) && text(item.code) ? [{ code: text(item.code), message: text(item.message) }] : [])
    return { id, domain: id.split(".")[0]!, label: actionNames.get(id)?.label ?? fieldLabel(local(id)), bindings, input, refusals,
      ...effectsOf(payload, action), timers: timersOf(action),
      separation: access.separation.get(id) ?? [], roles: [...access.grants.get(id) ?? []].sort(), desk: "" }
  })
  for (const object of objects.values()) for (const field of object.fields) if (field.marking)
    field.revealable = access.reveals.has(field.marking)
  const hidden = new Set([...overrides].flatMap(([type, item]) => item.hidden ? [type] : []))
  const listed = [...objects.values()].filter(object => !hidden.has(object.type))
  const grouped = (spec ?? []).flatMap(item => item.groups ?? [])
  const domainIds = [...new Set(listed.map(object => object.domain))].sort()
  const named = new Map((spec ?? []).flatMap(item => item.domain ? [[item.domain.id, item.domain.label]] : []))
  const domains = domainIds.map(id => {
    const own = listed.filter(object => object.domain === id)
    const order = grouped.flatMap(group => group.objects)
    own.sort((a, b) => (order.indexOf(a.type) + 1 || 1e6) - (order.indexOf(b.type) + 1 || 1e6) || a.label.localeCompare(b.label))
    return { id, label: named.get(id) ?? domainLabel(id), objects: own.map(object => object.type) }
  })
  return { format: "norn-member-model/1", revision: "", domains, objects: listed, actions, access }
}

export function memberModel(artifacts: readonly unknown[], roles: readonly string[], revision: string, spec?: AppletSpec[]): MemberModel {
  const full = projectModel(artifacts, spec)
  const held = new Set(roles)
  const granted = full.actions.filter(action => action.roles.some(role => held.has(role)))
    .map(action => ({ ...action, roles: action.roles.filter(role => held.has(role)) }))
  const readable = new Set(full.objects.filter(object => [...full.access.reads.get(object.type) ?? []].some(role => held.has(role)))
    .map(object => object.type))
  for (const action of granted) for (const binding of action.bindings) readable.add(binding.objectType)
  const objects = full.objects.filter(object => readable.has(object.type)).map(object => ({
    ...object,
    fields: object.fields.map(field => ({ ...field, revealable: !!field.marking &&
      [...full.access.reveals.get(field.marking) ?? []].some(role => held.has(role)) })),
  }))
  const kept = new Set(objects.map(object => object.type))
  const domains = full.domains.map(domain => ({ ...domain, objects: domain.objects.filter(type => kept.has(type)) }))
    .filter(domain => domain.objects.length)
  return { format: "norn-member-model/1", revision, domains, objects, actions: granted }
}

export function appletSpec(raw: unknown, artifacts?: readonly unknown[]) {
  const spec = decodeStrict(AppletSpecSchema, raw)
  if (artifacts) {
    const full = projectModel(artifacts)
    const types = new Set(full.objects.map(object => object.type))
    const ids = new Set(full.actions.map(action => action.id))
    for (const [type, item] of Object.entries(spec.objects ?? {})) {
      const object = full.objects.find(entry => entry.type === type)
      if (!object || !types.has(type)) throw Error("The applet names an object that is not installed: " + type)
      const fields = new Set(object.fields.map(field => field.key))
      if ([...item.columns ?? [], ...item.sort ? [item.sort.field] : []].some(field => !fields.has(field)))
        throw Error("The applet names a field that " + type + " does not have")
      if (item.primary && !full.actions.some(action => action.id === item.primary && action.bindings.some(b => b.objectType === type)))
        throw Error("The primary action of " + type + " does not apply to it")
    }
    for (const group of spec.groups ?? []) for (const type of group.objects) if (!types.has(type))
      throw Error("The applet groups an object that is not installed: " + type)
    for (const id of Object.keys(spec.actions ?? {})) if (!ids.has(id)) throw Error("The applet names an action that is not installed: " + id)
    const hidden = new Set(Object.entries(spec.objects ?? {}).flatMap(([type, item]) => item.hidden ? [type] : []))
    for (const action of full.actions) if (action.bindings.length && action.bindings.every(binding => hidden.has(binding.objectType)))
      throw Error("Hiding these objects would leave " + action.id + " unreachable")
  }
  return spec
}

export type EntryPoint = { action: string; page: string; object: string; scope: "record" | "list" | "desk" }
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
  const point = (action: GeneratedAction, object: string, scope: "record" | "list"): EntryPoint => desks.has(object)
    ? { action: action.id, page: desks.get(object)!, object, scope: "desk" } : { action: action.id, page: generatedPageId(object), object, scope }
  return model.actions.flatMap((action): EntryPoint[] => {
    if (action.desk) return [{ action: action.id, page: action.desk, object: action.bindings[0]?.objectType ?? "", scope: "desk" }]
    const target = action.bindings.find(binding => binding.mode !== "produce" && shown.has(binding.objectType))
    if (target) return [point(action, target.objectType, "record")]
    const produced = action.bindings.find(binding => shown.has(binding.objectType))
    const own = model.domains.find(domain => domain.id === action.domain)?.objects ?? []
    const fallback = produced?.objectType ?? own.find(type => !desks.has(type)) ?? own[0]
    return fallback ? [point(action, fallback, "list")] : []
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
