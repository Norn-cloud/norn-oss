import { isDeepStrictEqual } from "node:util"
import type { Artifact } from "./describe.ts"
import type { Construct, ValueType } from "./controls.ts"

type Op = {
  kind: string
  fun: string
  param: number
  arg: number
  cond: number
  then: Body
  otherwise: Body
  lhs: number
  rhs: number
  num: number
  den: number
  scale: number
  rounding: string
  path: { alias: string; hops?: string[]; property: string }
  value: { kind: string; value: string | number | boolean }
}
type Body = { lets: { id: number; op: Op }[]; result: number }
type Rule = { program: { params: { name: string }[]; body: Body } }
type Target = {
  domain?: { namespace: string; access: string }
  access?: {
    policyId: string
    roles?: string[]
    separationOfDuties?: { action: string }[]
    abac?: { makerChecker?: { action: string }[] }
  }
  object?: {
    name: string
    lifecycle?: { initial: string; states: string[] }
    properties: Record<string, { type: ValueType }>
  }
  laws?: ({ ruleId: string; slice?: { name: string }[] } & Rule)[]
  refusals?: { code: string; category: string }[]
  action?: {
    contract: { actionId: string; bindings: { mode: string; name: string; objectType: string }[] }
    inputSchema?: Record<string, ValueType>
    writes?: { binding: string; property: string; rule: Rule }[]
    linkWrites?: { alias: string; link: string; targetBinding?: string; rule?: Rule }[]
    preconditions?: { refusal: string; rule: Rule }[]
    commands?: { operation: string; doctype: string; connector: string; fields?: Record<string, string> }[]
  }
}
export type ControlEdit = { item: string; values: Record<string, string> }
const short = (id: string) => id.slice(id.lastIndexOf(".") + 1)
const parameters: Record<string, string> = {
  __norn_actor_id: "actor",
  __norn_actor_roles: "actor.roles",
  __norn_now: "now",
  __norn_today: "today",
}
function expression(rule: Rule, object = false, body = rule.program.body, outer: string[] = []): string | undefined {
  const values = outer.slice()
  for (const { id, op } of body.lets) {
    if (op.kind === "param") {
      const name = rule.program.params[op.param]!.name
      values[id] = parameters[name] ?? "input." + name
    } else if (op.kind === "read")
      values[id] = [object ? "item" : op.path.alias, ...(op.path.hops ?? []), op.path.property].join(".")
    else if (op.kind === "const")
      values[id] = op.value.kind === "decimal" ? String(op.value.value) : JSON.stringify(op.value.value)
    else if (op.kind === "bin") values[id] = op.fun + "(" + values[op.lhs] + ", " + values[op.rhs] + ")"
    else if (op.kind === "un") values[id] = op.fun + "(" + values[op.arg] + ")"
    else if (op.kind === "if") {
      const yes = expression(rule, object, op.then, values)
      const no = expression(rule, object, op.otherwise, values)
      if (!yes || !no) return
      values[id] = "if(" + [values[op.cond], yes, no].join(", ") + ")"
    } else if (op.kind === "div")
      values[id] = "div(" + [values[op.num], values[op.den], op.scale, op.rounding].join(", ") + ")"
    else return
  }
  return values[body.result]
}
export function declarationControls(rows: Construct[], artifacts: Artifact[]) {
  const targets = artifacts.map((a) => a.payload.extensions?.["norn.v2/1.0.0"] as Target | undefined)
  const separated = new Map(
    targets.flatMap((t) =>
      [...(t?.access?.abac?.makerChecker ?? []), ...(t?.access?.separationOfDuties ?? [])].map(
        (rule) => [rule.action, t!.access!.policyId] as const,
      ),
    ),
  )
  const transitionPolicies = new Map<string, string>()
  for (const t of targets) {
    const a = t?.action
    if (!a) continue
    const policy = separated.get(a.contract.actionId)
    if (!policy) continue
    for (const b of a.contract.bindings)
      if (b.mode === "pin" && a.writes?.some((w) => w.binding === b.name && w.property === "status"))
        transitionPolicies.set(b.objectType, policy)
  }
  const objects = targets.flatMap((t) => (t?.object ? [t.object] : []))
  const find = (kind: string, key: string, owner?: string) =>
    rows.find((r) => r.kind === kind && r.key === key && (!owner || r.owner === owner))
  function add(row: Construct | undefined, item: string, values: Record<string, string>) {
    if (row) (row.edits ??= []).push({ item, values })
  }
  for (const [i, t] of targets.entries()) {
    if (t?.domain) {
      const ns = t.domain.namespace
      const access = t.domain.access
      const readers = targets.find(entry => entry?.access?.policyId === access)?.access?.roles
      if (access.startsWith(ns + "."))
        for (const row of rows)
          if (row.kind === "object" && row.domain && row.owner.slice(0, row.owner.lastIndexOf(".")) === ns) {
            row.domain.accessId = access.slice(ns.length + 1)
            if (readers?.length) row.domain.readerRoles = readers.join(",")
          }
      for (const r of t.refusals ?? [])
        add(find("refusal", r.code), ns + "/refusal/+", { id: short(r.code), status: r.category })
    }
    if (t?.object) {
      const { name, lifecycle } = t.object
      const ns = name.slice(0, name.lastIndexOf("."))
      const owner = short(name)
      if (lifecycle) {
        add(find("lifecycle", name), ns + "/lifecycle/+/" + owner, {
          id: "flow_" + owner.toLowerCase(),
          initial: lifecycle.initial,
          states: lifecycle.states.join(", "),
        })
        const status = find("field", "status", name)
        if (status) status.via = { kind: "lifecycle", key: name }
      }
      for (const item of artifacts[i]!.payload.objectType?.invariants ?? []) {
        const value = expression((item as { id: string; rule: Rule }).rule, true)
        if (value)
          add(find("invariant", item.id, name), ns + "/invariant/+/" + owner, { id: item.id, expression: value })
      }
      for (const law of t.laws ?? []) {
        const value = expression(law, true)
        if (value)
          add(find("law", law.ruleId, name), ns + "/law/+/" + owner, {
            id: short(law.ruleId),
            alias: law.slice?.[0]?.name ?? "item",
            expression: value,
          })
      }
    }
    const a = t?.action
    if (!a) continue
    const { actionId, bindings } = a.contract
    const ns = actionId.slice(0, actionId.lastIndexOf("."))
    const transitions = bindings.filter(
      (b) => b.mode === "pin" && a.writes?.some((w) => w.binding === b.name && w.property === "status"),
    )
    const policy = separated.get(actionId) ?? transitions.map((b) => transitionPolicies.get(b.objectType)).find(Boolean)
    if (policy)
      for (const row of rows)
        if (row.key === actionId || row.key.startsWith(actionId + "/")) row.requiresPolicy = policy
    const base = ns + "/action/" + short(actionId)
    const action = find("action", actionId)
    add(action, ns + "/action/+", { id: short(actionId) })
    for (const [name, type] of Object.entries(a.inputSchema ?? {})) {
      const field = objects
        .flatMap((o) => Object.entries(o.properties).map(([id, f]) => ({ id, object: short(o.name), type: f.type })))
        .filter((f) => isDeepStrictEqual(f.type, type))
        .sort((x, y) => Number(y.id === name) - Number(x.id === name))[0]
      add(action, base + "/inputs/+", { name, type: field ? field.object + "." + field.id : type.kind })
    }
    for (const b of bindings)
      add(find("binding", actionId + "/" + b.name), base + "/bindings/+", {
        name: b.name,
        mode: b.mode,
        object: short(b.objectType),
      })
    for (const command of a.commands ?? []) {
      const { fields, ...values } = command
      add(action, base + "/commands/+", {
        ...values,
        fields: Object.entries(fields ?? {})
          .map(([k, v]) => k + "=" + v)
          .join("\n"),
      })
    }
    const guards = a.preconditions ?? []
    const paired = new Set<number>()
    let index = 0
    for (const w of a.writes ?? []) {
      const key = [actionId, w.binding, w.property].join("/")
      const row = find("write", key)
      const value = expression(w.rule)
      if (!value) continue
      const binding = bindings.find((b) => b.name === w.binding)
      const object = objects.find((o) => o.name === binding?.objectType)
      if (
        w.property === "status" &&
        object?.lifecycle &&
        binding?.mode === "produce" &&
        value === JSON.stringify(object.lifecycle.initial)
      ) {
        if (row) row.via = { kind: "binding", key: actionId + "/" + binding.name }
        continue
      }
      if (w.property === "status" && object?.lifecycle && binding?.mode === "pin") {
        const pos = guards.findIndex((g) => expression(g.rule)?.startsWith("ne(" + w.binding + ".status, "))
        const check = guards[pos]
        const from = check && expression(check.rule)?.match(/, "([a-z0-9_]+)"\)$/)?.[1]
        if (from && check && /^"[a-z0-9_]+"$/.test(value)) {
          const item = ns + "/lifecycle/flow_" + short(object.name).toLowerCase() + "/transition/+"
          add(row, item, { from, to: JSON.parse(value), action: short(actionId), refusal: short(check.refusal) })
          const g = find("guard", actionId + "/" + pos + "/" + check.refusal)
          if (g) g.via = { kind: "write", key }
          paired.add(pos)
          continue
        }
      }
      const fields = { target: w.binding + "." + w.property, value }
      add(row, base + "/writes/+", fields)
      add(find("expression", key), base + "/writes/" + index, fields)
      index++
    }
    for (const w of a.linkWrites ?? []) {
      const row = find("write", [actionId, w.alias, w.link].join("/"))
      const target = w.alias + "." + w.link
      if (w.targetBinding) add(row, base + "/links/+", { target, binding: w.targetBinding })
      else if (w.rule) {
        const linkValue = expression(w.rule)
        if (linkValue) add(row, base + "/links/+", { target, binding: "@id", linkValue })
      }
    }
    for (const [index, g] of guards.entries()) {
      if (paired.has(index)) continue
      const condition = expression(g.rule)
      if (condition)
        add(find("guard", actionId + "/" + index + "/" + g.refusal), base + "/guards/+", {
          condition,
          refusal: short(g.refusal),
        })
    }
  }
}
