import { fieldLabel, projectModel } from "./generated-model.ts"

export type TypeRole = { id: string; label: string; reads: "" | "all" | "some"; actions: string; limited: string }
export type TypeMove = { id: string; label: string; from: string; to: string; roles: string }
export type TypeRule = { id: string; action: string; label: string; person: string }
export type TypeFacts = { roles: TypeRole[]; stages: { id: string; label: string; step: "" | "first" | "last" }[]; moves: TypeMove[]; rules: TypeRule[] }
type Permit = { roles: string[]; actions: string[]; type: string; limited: boolean; apart: string[] }

export const noFacts: TypeFacts = { roles: [], stages: [], moves: [], rules: [] }

const dict = (value: unknown): value is Record<string, unknown> => !!value && typeof value === "object" && !Array.isArray(value)
const list = (value: unknown): unknown[] => Array.isArray(value) ? value : []
const strings = (value: unknown) => list(value).filter((item): item is string => typeof item === "string")
const text = (value: unknown) => typeof value === "string" ? value : ""
const roleName = (role: string) => role === "norn.timer" ? "Timers" : fieldLabel(role)
const local = (id: string) => id.slice(id.indexOf(".") + 1)
const payloads = (artifacts: readonly unknown[], kind: string) => artifacts.flatMap(raw => {
  const artifact = dict(raw) && dict(raw.artifact) ? raw.artifact : raw
  return dict(artifact) && artifact.kind === kind && dict(artifact.payload) ? [artifact.payload] : []
})

function permit(rule: Record<string, unknown>): Permit | null {
  const terms = list(rule.allOf), roles = terms.flatMap(term => dict(term) && dict(term.role) ? [strings(term.role.anyOf)] : [])
  if (roles.length !== 1) return null
  const apart = terms.flatMap(term => dict(term) && dict(term.resource) && term.resource.op === "ne" && dict(term.resource.value) &&
    term.resource.value.principalAttribute === "subject_id" ? [text(term.resource.name)] : [])
  return { roles: roles[0]!, actions: strings(rule.actions), type: text(rule.resourceType), apart, limited: terms.length > 1 + apart.length }
}

export function typeFacts(artifacts: readonly unknown[]): ReadonlyMap<string, TypeFacts> {
  const policies = payloads(artifacts, "policy")
  const permits = policies.flatMap(policy => list(policy.rules)).map(rule => dict(rule) ? permit(rule) : null)
  const readable = permits.every(rule => rule !== null) && policies.every(policy => !list(policy.genericRules).length)
  const rules = readable ? permits.filter(rule => rule !== null) : []
  const invariants = new Map(payloads(artifacts, "entity").flatMap(payload => dict(payload.objectType)
    ? [[text(payload.objectType.name), strings(list(payload.objectType.invariants).map(item => dict(item) ? item.id : null))] as const] : []))
  const model = projectModel(artifacts)
  const named = new Map(model.actions.map(action => [action.id, action.label]))
  const holders = (action: string) => [...new Set(rules.filter(rule => rule.actions.includes(action)).flatMap(rule => rule.roles))].sort().map(roleName).join(", ")
  return new Map(model.objects.map((object): [string, TypeFacts] => {
    const { type, lifecycle } = object
    const acting = model.actions.filter(action => action.bindings.some(binding => binding.objectType === type &&
      (binding.mode !== "pin" || action.writes.includes(binding.name))))
    const ids = new Set(acting.map(action => action.id))
    const moved = (id: string) => ids.has(id) ? id : type.slice(0, type.indexOf(".") + 1) + id
    const readers = rules.filter(rule => rule.type === type && rule.actions.includes("norn.read"))
    const roles = [...new Set([...readers, ...rules.filter(rule => rule.actions.some(action => ids.has(action)))].flatMap(rule => rule.roles))].sort()
    const names = (role: string, limited: boolean) => acting.filter(action => {
      const own = rules.filter(rule => rule.roles.includes(role) && rule.actions.includes(action.id))
      return own.length > 0 && own.every(rule => rule.limited) === limited
    }).map(action => action.label).sort().join(", ")
    const stage = (id: string) => lifecycle?.labels[id] ?? fieldLabel(id)
    const person = (key: string) => object.fields.find(field => field.key === key)?.label ?? fieldLabel(key)
    return [type, {
      roles: roles.map(role => {
        const own = readers.filter(rule => rule.roles.includes(role))
        return { id: role, label: roleName(role), reads: !own.length ? "" : own.every(rule => rule.limited) ? "some" : "all",
          actions: names(role, false), limited: names(role, true) }
      }),
      stages: (lifecycle?.states ?? []).map(id => ({ id, label: stage(id),
        step: lifecycle!.initial.includes(id) ? "first" : lifecycle!.terminal.includes(id) ? "last" : "" })),
      moves: (lifecycle?.transitions ?? []).map((move, index) => ({ id: index + ":" + move.action, label: named.get(moved(move.action)) ?? fieldLabel(local(move.action)),
        from: move.from.map(stage).join(", "), to: stage(move.to), roles: ids.has(moved(move.action)) ? holders(moved(move.action)) : "" })),
      rules: [
        ...(invariants.get(type) ?? []).map(id => ({ id, action: "", label: fieldLabel(id), person: "" })),
        ...acting.flatMap(action => [
          ...[...new Set(rules.filter(rule => rule.type === type && rule.actions.includes(action.id)).flatMap(rule => rule.apart))]
            .map(key => ({ id: action.id + ":" + key, action: action.label, label: "", person: person(key) })),
          ...action.refusals.map(({ code, message }) => ({ id: action.id + ":" + code, action: action.label, label: message || fieldLabel(local(code)), person: "" }))]),
      ],
    }]
  }))
}
