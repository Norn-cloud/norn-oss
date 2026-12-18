import type { Command, WorkAdapter } from "./work-items.ts"

export type WorkScope = "record" | "setup" | "import"
export type WorkDestination = "record" | "queue"
type Kind = "text" | "int" | "bool" | "enum" | "date" | "instant" | "decimal" | "currency"
export type WorkBinding = {
  action: string
  scope: WorkScope
  after: WorkDestination
  ids: string[]
  roles: string[]
  inputs: { name: string; kind: Kind }[]
}

export type WorkPage = {
  id: string
  title: string
  accent: "indigo" | "amber" | "emerald" | "violet"
  source: string
  size: number
  definition: string
  bindings: WorkBinding[]
}

export function workQueue(size: number) {
  if (!Number.isInteger(size) || size < 1 || size > 24) throw Error("Invalid queue size")
  return { kind: "queue", size } as const
}

export function interaction(action: string, scope: WorkScope, after: WorkDestination) {
  if (!/^[a-z][a-z0-9_]*\.[a-z][a-z0-9_]*$/.test(action) ||
      !["record","setup","import"].includes(scope) || !["record","queue"].includes(after) ||
      (scope !== "record" && after !== "queue")) throw Error("Invalid work action")
  return { kind: "interaction", action, scope, after } as const
}

function shape(value: unknown, keys: string[]) {
  if (!value || typeof value !== "object" || Array.isArray(value) ||
      Object.keys(value).length !== keys.length || keys.some(k => !Object.hasOwn(value, k))) throw Error("Invalid page shape")
}

const name = (s: unknown) => typeof s === "string" && /^[a-zA-Z][a-zA-Z0-9_]*$/.test(s)
const kinds: readonly Kind[] = ["text","int","bool","enum","date","instant","decimal","currency"]

export function validatePage(raw: unknown, adapter: WorkAdapter): WorkPage {
  shape(raw, ["id","title","accent","source","size","definition","bindings"])
  const page = raw as WorkPage
  if (page.id !== adapter.id || !/^[a-z][a-z0-9-]{0,39}$/.test(page.id) ||
      typeof page.title !== "string" || !page.title.trim() || page.title.length > 64 ||
      /[\u0000-\u001f\u007f\u202a-\u202e\u2066-\u2069]/.test(page.title) ||
      !["indigo","amber","emerald","violet"].includes(page.accent) ||
      !page.source.startsWith(adapter.namespace + ".") || !name(page.source.split(".").slice(1).join(".")) ||
      !/^[a-f0-9]{64}$/.test(page.definition) ||
      !Array.isArray(page.bindings) || !page.bindings.length || page.bindings.length > 24)
    throw Error("Invalid app page")
  workQueue(page.size)
  const actions = new Set<string>()
  for (const binding of page.bindings) {
    shape(binding, ["action","scope","after","ids","roles","inputs"])
    interaction(binding.action, binding.scope, binding.after)
    if (!adapter.actions.includes(binding.action) || actions.has(binding.action) ||
        !Array.isArray(binding.roles) || !binding.roles.length || !binding.roles.every(r => adapter.roles.includes(r)) ||
        !Array.isArray(binding.ids) || !binding.ids.length || !binding.ids.every(name) ||
        new Set(binding.ids).size !== binding.ids.length ||
        !Array.isArray(binding.inputs) || new Set(binding.inputs.map(i => i.name)).size !== binding.inputs.length)
      throw Error("Unregistered action binding")
    for (const field of binding.inputs) {
      shape(field, ["name","kind"])
      if (!name(field.name) || !kinds.includes(field.kind)) throw Error("Unregistered input type")
    }
    actions.add(binding.action)
  }
  return page
}

export function bindCommand(page: WorkPage, scope: WorkScope, command: Command) {
  const binding = page.bindings.find(b => b.action === command.action && (b.scope === scope ||
    (scope === "import" && b.scope === "setup" && b.action.endsWith(".create") && page.source.endsWith(".Record"))))
  if (!binding || Object.keys(command.ids).length !== binding.ids.length ||
      !binding.ids.every(id => Object.hasOwn(command.ids,id) && typeof command.ids[id] === "string" &&
        command.ids[id]!.trim() && command.ids[id]!.length <= 256) ||
      Object.keys(command.input).length !== binding.inputs.length) throw Error("Unknown action or target")
  for (const { name, kind } of binding.inputs) {
    const value = command.input[name]
    if (!Object.hasOwn(command.input,name) || !(kind === "int" ? Number.isSafeInteger(value) :
        kind === "bool" ? typeof value === "boolean" :
        kind === "decimal" ? (typeof value === "string" && /^-?(0|[1-9]\d*)(\.\d+)?$/.test(value)) :
        typeof value === "string")) throw Error("Wrong input type")
  }
  return binding
}
