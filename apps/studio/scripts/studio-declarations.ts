import type { Blueprint, DraftDeclaration, DraftDomain, DraftObject, DraftType } from "../exact/studio-schema.ts"
import {
  ExpressionError,
  expressionRange,
  expressionOptions,
  formatExpression,
  parseExpression,
  type Expression,
  type ExpressionScope,
} from "../exact/expression.ts"
import { fieldValue, names, type Form, type Values } from "./studio-form.ts"
import type { RuleScope } from "../exact/rule-sentence.ts"
import { plainName } from "../exact/model-graph.ts"
import { DraftRefusal } from "./studio-refusal.ts"
export { typeSource } from "./domain-source.ts"

export function declarationItem(domain: DraftDomain, declaration: Pick<DraftDeclaration, "kind" | "id">) {
  return [domain.namespace, declaration.kind, declaration.id].join("/")
}

export function saveDeclaration(
  f: Form,
  domain: DraftDomain,
  current: DraftDeclaration | undefined,
  prepare: (v: Values) => DraftDeclaration,
) {
  if (!current && !f.panel.fields.some((field) => field.key === "id")) f.field("id", "Stable key")
  f.action("save", current ? "Save changes" : "Add declaration", (values) => {
    const next = prepare(values)
    if (!/^[a-z][a-z0-9_]*$/.test(next.id))
      throw Error("Start the key with a lowercase letter. Use lowercase letters, digits and underscores.")
    if (domain.declarations.some((d) => d !== current && d.kind === next.kind && d.id === next.id))
      throw Error("Choose a different key for " + next.kind + " " + next.id + ".")
    if (current) domain.declarations.splice(domain.declarations.indexOf(current), 1, next)
    else domain.declarations.push(next)
    return { item: declarationItem(domain, next) }
  })
  if (current)
    f.action(
      "remove",
      "Remove",
      () => {
        domain.declarations.splice(domain.declarations.indexOf(current), 1)
        return { item: "" }
      },
      "danger",
    )
}

const checks = new WeakMap<Form, { label: string; text: string; tree: Expression }[]>()
export function engineMessage(f: Form, error: unknown) {
  const message = error instanceof Error ? error.message : String(error)
  const construct = error instanceof DraftRefusal ? error.construct : ""
  if (construct)
    for (const { label, text, tree } of checks.get(f) ?? []) {
      const span = expressionRange(tree, construct)
      if (span) return label + " [" + (span[0] + 1) + "–" + span[1] + "] " + text.slice(...span) + " · " + message
    }
  return message
}
export function ruleScope(
  scope: ExpressionScope,
  expected?: DraftType,
  targets?: Record<string, DraftType>,
): RuleScope {
  return {
    types: Object.fromEntries(Object.entries(scope).map(([name, value]) => [name, value.type])),
    names: Object.fromEntries(Object.entries(scope).flatMap(([key, { name }]) => (name ? [[key, name]] : []))),
    roles: Object.entries(scope["actor.roles"]?.name?.values ?? {}).map(([id, label]) => ({ id, label })),
    ...(expected ? { expected } : {}),
    ...(targets ? { targets } : {}),
  }
}
export function expressionField(
  f: Form,
  key: string,
  label: string,
  scope: ExpressionScope,
  tree?: Expression,
  expected?: DraftType,
  targets?: Record<string, DraftType>,
) {
  const hint = expected?.kind ?? ""
  f.field(key, label, tree ? formatExpression(tree) : "", expressionOptions(scope), hint, true)
  f.panel.terms.push({ id: key, kind: JSON.stringify(ruleScope(scope, expected, targets)), flag: true })
  return (values: Values) => {
    const text = fieldValue(values, key)
    try {
      const tree = parseExpression(text, scope, targets?.[values.target!] ?? expected)
      checks.set(f, [...(checks.get(f) ?? []), { label, text, tree }])
      return tree
    } catch (error) {
      if (!(error instanceof ExpressionError)) throw error
      throw Error(
        label +
          " · " +
          error.message +
          " · " +
          (error.start + 1) +
          "–" +
          Math.max(error.start + 1, error.end) +
          " " +
          text.slice(error.start, error.end),
      )
    }
  }
}

export type SourceDomain = DraftDomain & { binding?: string; objectBindings?: Map<string, string>; installed?: DraftObject[] }
export function installedObjects(project: Pick<Blueprint, "modules">): DraftObject[] {
  return (project.modules ?? []).flatMap(({ namespace, objects }) =>
    objects.map(({ name, fields, links }) => ({
      name: namespace + "." + name, title: plainName(name), fields, links, unique: [], ownedRows: [], implements: [],
    })),
  )
}
export const withInstalled = (project: Pick<Blueprint, "modules">, domain: DraftDomain): SourceDomain => ({
  ...domain,
  installed: installedObjects({ modules: project.modules?.map((module) => ({ ...module, objects: module.objects.filter((o) => o.binding) })) }),
})
export function findObject(domain: SourceDomain, name: string) {
  return domain.objects.find((o) => o.name === name || domain.namespace + "." + o.name === name) ?? domain.installed?.find((o) => o.name === name)
}
export const installedKey = (id: string) => "object/" + id.replace(".", "-")
export const installedSource = (id: string) => "installed_" + id.replace(".", "_")
export function domainSource(domain: SourceDomain) {
  return domain.binding ?? "domain0"
}
export function objectSource(domain: SourceDomain, name: string) {
  const index = domain.objects.findIndex((o) => o.name === name || domain.namespace + "." + o.name === name)
  if (index < 0 && domain.installed?.some((o) => o.name === name)) return installedSource(name)
  if (index < 0) throw Error("Unknown object " + name)
  return domain.objectBindings?.get(domain.objects[index]!.name) ?? "object" + index
}

export const objectTitle = (object: DraftObject) => object.title || names(object.name)
export function fieldName(object: DraftObject, field: string, group: string) {
  const shown = object.presentation?.[field]
  const values = Object.fromEntries(Object.entries(shown?.values ?? {}).map(([value, { label }]) => [value, label]))
  const stage = field === "status" && !shown?.label
  return { label: stage ? "Stage" : shown?.label || names(field), group, values, ...(stage ? { system: true } : {}) }
}

export function objectScope(domain: SourceDomain, name: string, alias: string, source: string): ExpressionScope {
  const scope: ExpressionScope = Object.create(null)
  const text: DraftType = { kind: "text", maxBytes: 256 }
  const object = findObject(domain, name)
  if (source.startsWith("ctx.")) {
    scope.actor = { type: text, source: "ctx.actor.id", name: { label: "The person acting", group: "Person", system: true } }
    scope["actor.roles"] = {
      type: { kind: "list", maxLen: 64, inner: { kind: "text", maxBytes: 128 } },
      source: "ctx.actor.roles",
      name: { label: "Their roles", group: "Person", system: true },
    }
    scope.now = { type: { kind: "instant" }, source: "ctx.now", name: { label: "Now", group: "Date", system: true } }
    scope.today = { type: { kind: "date" }, source: "ctx.today", name: { label: "Today", group: "Date", system: true } }
  }
  for (const [index, setting] of domain.settings.entries())
    scope["settings." + setting.key] = {
      type: setting.type,
      source: "setting" + domainSource(domain).slice(6) + "_" + index,
      name: { label: names(setting.key), group: "Setting" },
    }
  if (!object) return scope
  const title = objectTitle(object)
  const add = (field: string, type: DraftType) => {
    if (!/^[a-z][a-z0-9_]*$/.test(field)) throw Error("Invalid field " + field)
    scope[alias + "." + field] = { type, source: source + "." + field, name: fieldName(object, field, title) }
  }
  for (const field of object.fields) add(field.name, field.type)
  for (const link of object.links) {
    if (!/^[a-z][a-z0-9_]*$/.test(link.name)) throw Error("Invalid link " + link.name)
    const target = domain.objects.find((o) => domain.namespace + "." + o.name === link.target)
    if (!target) continue
    for (const field of target.fields) {
      if (!/^[a-z][a-z0-9_]*$/.test(field.name)) throw Error("Invalid field " + field.name)
      const path = "." + link.name + "." + field.name
      scope[alias + path] = {
        type: field.type,
        source: source + path,
        name: fieldName(target, field.name, title + " · " + names(link.name)),
      }
    }
  }
  const lifecycle = domain.declarations.find((d) => d.kind === "lifecycle" && d.owner === object.name)
  const states =
    (lifecycle?.spec.states as (string | { id: string })[] | undefined)?.map((state) =>
      typeof state === "string" ? state : state.id,
    ) ?? object.lifecycle?.states
  if (states) add("status", { kind: "enum", values: states })
  return scope
}
