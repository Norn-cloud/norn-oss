import type { Blueprint, DraftDomain } from "../exact/studio-schema.ts"
import type { ModelEntry, ModelField, ModelHome, ModelType } from "../exact/studio-view.ts"
import { enumValues, generatedPageId, localizeModel, projectModel, type AppletSpec, type GeneratedField, type MemberModel } from "../exact/generated-model.ts"
import { pickText } from "../exact/generated-labels.ts"
import { domainTitle, objectTitle, plainName } from "../exact/model-graph.ts"
import { stageLabel } from "../exact/record-model.ts"
import { iconOf } from "../exact/work-generated.ts"
import { roleName, declarationName } from "./studio-action-overview.ts"
import { readSourceRules } from "./source-rules.ts"
import { rootOf, type SourceModule } from "./source-modules.ts"
import { sourceApp } from "./studio-source-rules.ts"
import { nothingOpen, type Closed } from "./studio-closed.ts"
import { messages } from "./studio-text-ar.ts"

export type Published = { artifacts: readonly unknown[]; applets: AppletSpec[] }
export type ModelReader = { published: Published | null; roles: readonly string[]; locale: string; sources: readonly SourceModule[] }
type Group = ModelEntry & { drafted: boolean; types: () => ModelType[] }
type Reading = { model: MemberModel; access: ReturnType<typeof projectModel>["access"] }

export const isModelHome = (item: string) => item === "" || item.startsWith("@")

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

const holds = (roles: readonly string[], granted: Iterable<string> | undefined) => [...granted ?? []].some(role => roles.includes(role))

export function closedTypes(published: Published | null, roles: readonly string[], modules: readonly string[]): Closed {
  if (!published) return nothingOpen(modules)
  const { model, access } = readModel(published, "en"), own = (id: string) => modules.includes(rootOf(id))
  const shut = (type: string, held: readonly string[]) => own(type) && !holds(held, access.reads.get(type)) &&
    !model.actions.some(action => holds(held, action.roles) && action.bindings.some(binding => binding.objectType === type))
  const actions = new Map(model.actions.map(action => [action.id, action]))
  return {
    type: type => shut(type, roles),
    action: id => own(id) && (actions.get(id)?.bindings.some(binding => shut(binding.objectType, roles)) ?? false),
    opens: held => model.objects.some(({ type }) => shut(type, roles) && !shut(type, held)),
  }
}

const plain = (type: GeneratedField["type"]): GeneratedField["type"] => type.kind === "option" ? plain(type.inner) : type
const listed = (items: readonly string[], most: number) => items.slice(0, most).join(" · ") + (items.length > most ? " · …" : "")

function installedGroups(project: Blueprint, { published, roles, locale, sources }: ModelReader): Group[] {
  const modules = new Set((project.modules ?? []).map(module => module.namespace))
  if (!modules.size || !published) return []
  const { model, access } = readModel(published, locale), objects = new Map(model.objects.map(object => [object.type, object]))
  const closed = closedTypes(published, roles, [...modules])
  const said = (role: string) => { const name = roleName(project, role); return locale === "ar" ? name.ar : name.en }
  const used = new Set(["history"])
  const mark = (types: readonly string[]) => {
    const icons = types.map(type => iconOf(model, objects.get(type)!)), icon = icons.find(name => !used.has(name)) ?? icons[0]!
    used.add(icon)
    return icon
  }
  return model.domains.filter(domain => modules.has(rootOf(domain.id))).map(domain => ({
    id: domain.id, label: domain.label, count: domain.objects.length, icon: mark(domain.objects), drafted: false,
    types: () => {
      const ruled = new Map(readSourceRules(sources.filter(source => source.path === rootOf(domain.id) + ".norn.ts"), project.sourceRules ?? []).map(object => [object.id, new Set(object.rows.map(row => row.key.split("#")[0]!))]))
      const check = "A check on records your roles don’t open", hidden = { code: "closed", message: locale === "ar" ? messages[check] : check }
      return domain.objects.map((type): ModelType => {
        const object = objects.get(type)!, bound = model.actions.filter(action => action.bindings.some(binding => binding.objectType === type))
        const locked = closed.type(type)
        const base = { id: type, label: object.label, icon: iconOf(model, object), locked }
        if (locked) return { ...base, fields: [], actions: [], rules: [], links: [], pages: [] }
        const own = bound.filter(action => action.bindings.some(binding => binding.objectType === type && (binding.mode !== "pin" || action.writes.includes(binding.name))))
        const lead = [object.title, ...object.columns], place = (field: GeneratedField) => field.technical ? lead.length + 1 : lead.includes(field.key) ? lead.indexOf(field.key) : lead.length
        const fields = [...object.fields].sort((left, right) => place(left) - place(right)).map((field): ModelField => {
          const kind = plain(field.type).kind, hidden = !!field.marking && !holds(roles, access.reveals.get(field.marking))
          return { id: field.key, label: field.label, kind: field.money ? "money" : field.person ? "person" : kind, locked: hidden,
            note: hidden ? "" : listed(enumValues(field.type).map(value => field.values[value] ?? stageLabel(value)), 4) }
        })
        const links = object.links.map((link): ModelField => ({ id: link.name, label: link.label, kind: link.many ? "links" : "link", locked: false, note: objects.get(link.target)?.label ?? plainName(link.target) }))
        return { ...base, fields: [...fields, ...links],
          actions: own.map(action => ({ id: action.id, label: action.label, people: listed(action.roles.map(said), 3) })),
          rules: [...new Map(own.flatMap(action => action.refusals.map(refusal => closed.action(action.id) && !ruled.get(type)?.has(refusal.code.split(".").at(-1)!) ? hidden : refusal).map(({ code, message }) => [message, { id: code, label: message }] as const))).values()],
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
      rules: own.filter(item => checks.has(item.kind)).map(item => ({ id: item.kind + "/" + item.id, label: declarationName(item) })),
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
      rules: object.model.rules.filter(rule => !rule.off).map(rule => ({ id: rule.key, label: rule.label })),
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
