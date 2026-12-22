import type { DraftDeclaration, DraftDomain, DraftType } from "../exact/studio-schema.ts"
import {
  ExpressionError,
  expressionRange,
  expressionOptions,
  formatExpression,
  parseExpression,
  type Expression,
  type ExpressionScope,
} from "../exact/expression.ts"
import { fieldValue, type Form, type Values } from "./studio-form.ts"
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
      "Remove declaration",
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
  const construct = message.split(" · ").at(-1)
  if (construct)
    for (const { label, text, tree } of checks.get(f) ?? []) {
      const span = expressionRange(tree, construct)
      if (span) return label + " [" + (span[0] + 1) + "–" + span[1] + "] " + text.slice(...span) + " · " + message
    }
  return message
}
export function plain(tree: Expression) {
  const text = formatExpression(tree)
  if (!text.startsWith("(") || !text.endsWith(")")) return text
  let depth = 0
  for (const [i, mark] of [...text].entries()) {
    if (mark === "(") depth++
    else if (mark === ")" && --depth === 0 && i < text.length - 1) return text
  }
  return text.slice(1, -1)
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
  f.field(key, label, tree ? plain(tree) : "", expressionOptions(scope), hint, true)
  const types = Object.fromEntries(Object.entries(scope).map(([name, value]) => [name, value.type]))
  f.panel.terms.push({ id: key, kind: JSON.stringify({ types, expected, targets }), flag: true })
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

type SourceDomain = DraftDomain & { binding?: string; objectBindings?: Map<string, string> }
export function domainSource(domain: SourceDomain) {
  return domain.binding ?? "domain0"
}
export function objectSource(domain: SourceDomain, name: string) {
  const index = domain.objects.findIndex((o) => o.name === name || domain.namespace + "." + o.name === name)
  if (index < 0) throw Error("Unknown object " + name)
  return domain.objectBindings?.get(domain.objects[index]!.name) ?? "object" + index
}

export function objectScope(domain: DraftDomain, name: string, alias: string, source: string): ExpressionScope {
  const scope: ExpressionScope = Object.create(null)
  const text: DraftType = { kind: "text", maxBytes: 256 }
  const object = domain.objects.find((o) => o.name === name || domain.namespace + "." + o.name === name)
  if (source.startsWith("ctx.")) {
    scope.actor = { type: text, source: "ctx.actor.id" }
    scope["actor.roles"] = {
      type: { kind: "list", maxLen: 64, inner: { kind: "text", maxBytes: 128 } },
      source: "ctx.actor.roles",
    }
    scope.now = { type: { kind: "instant" }, source: "ctx.now" }
    scope.today = { type: { kind: "date" }, source: "ctx.today" }
  }
  for (const [index, setting] of domain.settings.entries())
    scope["settings." + setting.key] = {
      type: setting.type,
      source: "setting" + domainSource(domain).slice(6) + "_" + index,
    }
  if (!object) return scope
  const add = (field: string, type: DraftType) => {
    if (!/^[a-z][a-z0-9_]*$/.test(field)) throw Error("Invalid field " + field)
    scope[alias + "." + field] = { type, source: source + "." + field }
  }
  for (const field of object.fields) add(field.name, field.type)
  for (const link of object.links) {
    if (!/^[a-z][a-z0-9_]*$/.test(link.name)) throw Error("Invalid link " + link.name)
    const target = domain.objects.find((o) => domain.namespace + "." + o.name === link.target)
    if (!target) continue
    for (const field of target.fields) {
      if (!/^[a-z][a-z0-9_]*$/.test(field.name)) throw Error("Invalid field " + field.name)
      const path = "." + link.name + "." + field.name
      scope[alias + path] = { type: field.type, source: source + path }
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
