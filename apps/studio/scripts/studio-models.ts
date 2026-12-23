import type { Blueprint, DraftDomain } from "../exact/studio-schema.ts"
import type { ModelEntry, ModelField, ModelHome, ModelRule, ModelType } from "../exact/studio-view.ts"
import { enumValues, generatedPageId, localizeModel, projectModel, type AppletSpec, type GeneratedAction, type GeneratedField, type MemberModel } from "../exact/generated-model.ts"
import { pickText } from "../exact/generated-labels.ts"
import { domainTitle, objectTitle, plainName } from "../exact/model-graph.ts"
import { stageLabel } from "../exact/record-model.ts"
import { ruleWords } from "../exact/rule-grid.ts"
import { rowApplies, usedMeasures, type RulePart } from "../exact/rule-table.ts"
import type { AppMark } from "../exact/navigation.ts"
import { iconOf } from "../exact/work-generated.ts"
import { roleName, declarationName } from "./studio-action-overview.ts"
import { readSourceRules, type SourceObject } from "./source-rules.ts"
import { rootOf, type SourceModule } from "./source-modules.ts"
import { sourceApp } from "./studio-source-rules.ts"

export type Published = { artifacts: readonly unknown[]; applets: AppletSpec[] }
export type ModelReader = { published: Published | null; roles: readonly string[]; locale: string; sources: readonly SourceModule[] }
type Group = ModelEntry & { drafted: boolean; types: () => ModelType[] }
type Reading = { model: MemberModel; access: ReturnType<typeof projectModel>["access"] }

export const isModelHome = (item: string) => item === "" || item.startsWith("@")

const lineIcons: Partial<Record<AppMark, string>> = { access: "lock", app: "layers", approvals: "review", chat: "mail", inventory: "package", plan: "calendar", releases: "send", rules: "adjust",
  shifts: "timer", stores: "spaces", supply: "package", treasury: "money", work: "list" }
const readings = new WeakMap<Published, Map<string, Reading>>()
function readModel(published: Published, locale: string): Reading {
  const known = readings.get(published) ?? new Map<string, Reading>(), found = known.get(locale)
  if (found) return found
  const full = projectModel(published.artifacts, published.applets)
  const labels = Object.fromEntries([...full.words].flatMap(([key, copy]) => { const label = pickText(copy, locale); return label ? [[key, label]] : [] }))
  const reading = { model: localizeModel(full, labels), access: full.access }
  readings.set(published, known.set(locale, reading))
  return reading
}

const plain = (type: GeneratedField["type"]): GeneratedField["type"] => type.kind === "option" ? plain(type.inner) : type
const listed = (items: readonly string[], most: number) => items.slice(0, most).join(" · ") + (items.length > most ? " · …" : "")

const setOf = (field: GeneratedField) => [...enumValues(field.type)].sort().join("\n")

function inOrder(values: readonly string[], moves: GeneratedAction["moves"], first: readonly string[]) {
  const after = (from: string, passed: readonly string[]) => values.filter(to => !passed.includes(to) && moves.some(move => move.from === from && move.to === to && !move.back))
  const reach = (value: string, passed: readonly string[]): number => 1 + Math.max(0, ...after(value, passed).map(next => reach(next, [...passed, next])))
  const placed: string[] = []
  const place = (value: string) => {
    if (placed.includes(value) || !values.includes(value)) return
    placed.push(value)
    for (const next of after(value, placed).sort((left, right) => reach(right, [...placed, right]) - reach(left, [...placed, left]))) place(next)
  }
  for (const value of [...first, ...values.filter(value => moves.some(move => move.from === value) && !moves.some(move => move.to === value && !move.back))]) place(value)
  return placed.length ? [...placed, ...values.filter(value => !placed.includes(value))] : values
}

const filled = (part: RulePart): RulePart => part.value || part.other || (part.operator !== "eq" && part.operator !== "ne") ? part : { ...part, operator: part.operator === "eq" ? "empty" : "present" }

function rulesOf(own: readonly GeneratedAction[], fields: readonly GeneratedField[], hidden: ReadonlySet<string>, table: SourceObject | undefined, locale: string): ModelRule[] {
  const named = new Map(fields.map(field => [field.key, field]))
  const words = ruleWords(locale, (table?.fields ?? []).map(measure => {
    const field = named.get(measure.key), values = measure.values?.map(value => ({ ...value, label: field?.values[value.id] ?? value.label, arabic: "" }))
    return { ...measure, label: field?.label ?? measure.label, ...(values ? { values } : {}) }
  }))
  const rows = (table?.rows ?? []).filter(row => !row.off), codeOf = (key: string) => key.split("#")[0]!
  const steps = (table?.actions ?? []).map(action => ({ id: action.id, label: own.find(item => item.id.split(".").at(-1) === action.id)?.label ?? action.label }))
  const told = (row: typeof rows[number]) => steps.every(step => rowApplies(row, step.id)) ? "" : listed(steps.filter(step => rowApplies(row, step.id)).map(step => step.label), 3)
  const labels = new Map([...table?.locked ?? [], ...rows].map(item => [codeOf(item.key), item.label]))
  const rules = rows.flatMap((row): ModelRule[] => {
    const used = usedMeasures([row]), unread = locale === "ar" && used.some(key => !/[\u0600-\u06ff]/.test(words.measured(key).label))
    if (!row.parts.length || unread || used.some(key => hidden.has(key)) || (row.either && row.parts.some(part => !part.need))) return []
    const needs = row.parts.map(part => words.allowed(filled(part)))
    return [{ id: row.key, label: row.either ? needs.join(" ") : needs.map(text => text.replace(/\.$/, "")).join(" " + words.say("or") + " ") + ".", refusal: false, note: told(row) }]
  })
  const shown = new Set(rules.map(rule => codeOf(rule.id))), open = new Set([...table?.locked ?? [], ...rows.filter(row => !rules.some(rule => rule.id === row.key))].map(item => codeOf(item.key)))
  const refused = own.flatMap(action => action.refusals).filter(({ code }) => { const key = code.split(".").at(-1)!; return !shown.has(key) || open.has(key) })
    .map(({ code, message }): ModelRule => ({ id: code, label: message || labels.get(code.split(".").at(-1)!) || plainName(code.split(".").at(-1)!), refusal: true, note: "" }))
  return [...new Map([...rules, ...refused].map(rule => [rule.label + "\n" + rule.note, rule])).values()]
}

function installedGroups(project: Blueprint, { published, roles, locale, sources }: ModelReader): Group[] {
  const modules = new Set((project.modules ?? []).map(module => module.namespace))
  if (!modules.size || !published) return []
  const { model, access } = readModel(published, locale), objects = new Map(model.objects.map(object => [object.type, object]))
  const holds = (granted: ReadonlySet<string> | undefined) => [...granted ?? []].some(role => roles.includes(role))
  const said = (role: string) => { const name = roleName(project, role); return locale === "ar" ? name.ar : name.en }
  const chosen = (id: string) => { const mark = published.applets.find(applet => applet.domain?.id === id)?.domain?.icon; return mark && (lineIcons[mark] ?? mark) }
  const used = new Set(["history"])
  const mark = (types: readonly string[]) => {
    const icons = types.map(type => iconOf(model, objects.get(type)!)), icon = icons.find(name => !used.has(name)) ?? icons[0]!
    used.add(icon)
    return icon
  }
  const orders = new Map(model.objects.flatMap(object => object.fields.flatMap(field => {
    const moves = model.actions.flatMap(action => action.moves.filter(move => move.property === field.key && action.bindings.some(binding => binding.name === move.binding && binding.objectType === object.type)))
    return moves.length ? [[setOf(field), inOrder(enumValues(field.type), moves, object.lifecycle?.property === field.key ? object.lifecycle.initial : [])] as const] : []
  })))
  return model.domains.filter(domain => modules.has(rootOf(domain.id))).map(domain => ({
    id: domain.id, label: domain.label, count: domain.objects.length, icon: chosen(domain.id) ?? mark(domain.objects), drafted: false,
    types: () => {
      const ruled = new Map(readSourceRules(sources.filter(source => source.path === rootOf(domain.id) + ".norn.ts"), project.sourceRules ?? []).map(object => [object.id, object]))
      return domain.objects.map((type): ModelType => {
        const object = objects.get(type)!, bound = model.actions.filter(action => action.bindings.some(binding => binding.objectType === type))
        const locked = !holds(access.reads.get(type)) && !bound.some(action => action.roles.some(role => roles.includes(role)))
        const base = { id: type, label: object.label, icon: iconOf(model, object), locked }
        if (locked) return { ...base, fields: [], actions: [], rules: [], links: [], pages: [] }
        const own = bound.filter(action => action.bindings.some(binding => binding.objectType === type && (binding.mode !== "pin" || action.writes.includes(binding.name))))
        const lead = [object.title, ...object.columns], place = (field: GeneratedField) => field.technical ? lead.length + 1 : lead.includes(field.key) ? lead.indexOf(field.key) : lead.length
        const hidden = new Set(object.fields.filter(field => field.marking && !holds(access.reveals.get(field.marking))).map(field => field.key))
        const fields = [...object.fields].sort((left, right) => place(left) - place(right)).map((field): ModelField => {
          const kind = plain(field.type).kind, locked = hidden.has(field.key)
          return { id: field.key, label: field.label, kind: field.money ? "money" : field.person ? "person" : kind, locked,
            note: locked ? "" : listed((orders.get(setOf(field)) ?? enumValues(field.type)).map(value => field.values[value] ?? stageLabel(value)), 4) }
        })
        const links = object.links.map((link): ModelField => ({ id: link.name, label: link.label, kind: link.many ? "links" : "link", locked: false, note: objects.get(link.target)?.label ?? plainName(link.target) }))
        return { ...base, fields: [...fields, ...links],
          actions: own.map(action => ({ id: action.id, label: action.label, people: listed(action.roles.map(said), 3) })),
          rules: rulesOf(own, object.fields, hidden, ruled.get(type), locale),
          links: [...ruled.has(type) ? [{ id: "rules", app: sourceApp(type), section: "rules", item: "" }] : []],
          pages: [...object.desk ? [object.desk] : [], generatedPageId(type)] }
      })
    },
  }))
}

const checks = new Set(["rule", "law", "invariant", "noOverlap"])
const touches = (spec: DraftDomain["declarations"][number]["spec"], names: readonly string[]) => Array.isArray(spec.bindings) && spec.bindings.some(binding =>
  !!binding && typeof binding === "object" && !Array.isArray(binding) && binding.mode !== "pin" && typeof binding.object === "string" && names.includes(binding.object))
const draftGroup = (project: Blueprint, domain: DraftDomain): Group => ({
  id: domain.namespace, label: domainTitle(domain), icon: "layers", drafted: true, count: domain.objects.length,
  types: () => domain.objects.map(object => {
    const names = [object.name, domain.namespace + "." + object.name], own = domain.declarations.filter(item => names.includes(item.owner ?? ""))
    const places = new Map((project.domains ?? []).flatMap(item => item.objects.map(target => [item.namespace + "." + target.name, objectTitle(target)] as const)))
    return { id: domain.namespace + "." + object.name, label: objectTitle(object), icon: "document", locked: false, pages: [],
      fields: [...object.fields.map(field => ({ id: field.name, label: object.presentation?.[field.name]?.label || plainName(field.name), kind: field.type.kind, note: "", locked: false })),
        ...object.links.map(link => ({ id: link.name, label: plainName(link.name), kind: ["many", "oneOrMore"].includes(link.cardinality) ? "links" : "link", locked: false,
          note: places.get(link.target) ?? places.get(domain.namespace + "." + link.target) ?? plainName(link.target) }))],
      actions: domain.declarations.filter(item => item.kind === "action" && touches(item.spec, names)).map(item => ({ id: item.id, label: declarationName(item), people: "" })),
      rules: own.filter(item => checks.has(item.kind)).map(item => ({ id: item.kind + "/" + item.id, label: declarationName(item), refusal: false, note: "" })),
      links: [{ id: "type", app: "", section: "ontology", item: domain.namespace + "/object/" + object.name }] }
  }),
})

const companyGroup = (project: Blueprint): Group => ({
  id: "company", label: "Company objects", icon: "spaces", drafted: true, count: project.objects.length,
  types: () => project.objects.map(object => {
    const app = "object/" + object.source, records = object.kind === "records", uses = project.apps.filter(item => item.source === object.source)
    const labels = Object.fromEntries(object.model.roles.map(role => [role.key, role.label]))
    return { id: object.source, label: object.name, icon: "document", locked: false, pages: uses.map(item => item.id),
      fields: object.model.fields.map(field => ({ id: field.key, label: field.label, kind: field.kind, note: "", locked: false })),
      actions: object.model.steps.map(step => ({ id: step.key, label: step.label, people: labels[step.role] ?? "" })),
      rules: object.model.rules.filter(rule => !rule.off).map(rule => ({ id: rule.key, label: rule.label, refusal: true, note: "" })),
      links: [{ id: "rules", app, section: "rules", item: "" }, ...uses.slice(0, 1).map(item => ({ id: "builder", app: item.id, section: "page", item: "@" })),
        ...records ? [{ id: "type", app, section: "model", item: "" }] : []] }
  }),
})

export function modelHome(project: Blueprint, reader: ModelReader | undefined, asked: string): ModelHome {
  const groups = [...reader ? installedGroups(project, reader) : [], ...(project.domains ?? []).map(domain => draftGroup(project, domain)), ...project.objects.length ? [companyGroup(project)] : []]
  const chosen = groups.find(group => group.id === asked) ?? groups[0]
  return { chosen: chosen?.id ?? "", drafted: !!chosen?.drafted, types: chosen?.types() ?? [], models: groups.map(({ id, label, icon, count }) => ({ id, label, icon, count })),
    problem: reader && !reader.published && project.modules?.length ? "unavailable" : "" }
}
