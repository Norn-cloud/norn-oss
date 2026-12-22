import * as Schema from "effect/Schema"
import { decodeStrict, type Blueprint, type DraftDeclaration, type DraftDomain, type DraftObject, type DraftType } from "../exact/studio-schema.ts"
import type { Expression, ExpressionScope } from "../exact/expression.ts"
import { accessPolicyId, domainCatalog } from "../exact/security-model.ts"
import type { Compilation } from "./studio-compile.ts"
import type { ActionCheck } from "../exact/studio-view.ts"
import { choice, names, type Context, type Form, type Result, type Values } from "./studio-form.ts"
import { assignedRoles } from "./studio-project.ts"
import { observeScenario, sample } from "./studio-draft-scenario.ts"
import { parameterType, type Action } from "./studio-actions.ts"
import { transitionsFor } from "./studio-laws.ts"
import { grantedRoles, roleLabels, separationsFor } from "./studio-action-overview.ts"

const visitor = "studio_visitor"
const keeper = "studio_trial"
const asRole = "role:"
const primitive = (type: DraftType): DraftType => (type.kind === "named" || type.kind === "option" ? primitive(type.inner) : type)
const isTree = (value: unknown): value is Expression => !!value && typeof value === "object" && !Array.isArray(value) && "op" in value
const existing = (action: Action) => action.bindings.filter((b) => b.mode !== "produce")
const objectOf = (d: DraftDomain, name: string) => d.objects.find((o) => o.name === name || d.namespace + "." + o.name === name)

function walk(tree: Expression, visit: (e: Expression) => void) {
  visit(tree)
  for (const value of tree.args) if (isTree(value)) walk(value, visit)
}

function evidence(project: Blueprint, d: DraftDomain, action: Action, id: string) {
  const used = new Set<string>(), people = new Set<string>(), literals = new Map<string, string>()
  const read = (tree: Expression, rename: (name: string) => string = (name) => name) => walk(tree, (e) => {
    if (e.op === "ref") used.add(rename(String(e.args[0])))
    const [a, b] = e.args
    if (!isTree(a) || !isTree(b)) return
    for (const [left, right] of [[a, b], [b, a]] as const) {
      if (left.op !== "ref") continue
      const name = rename(String(left.args[0]))
      if (right.op === "ref" && right.args[0] === "actor") people.add(name)
      if (["int", "dec", "text"].includes(right.op) && !literals.has(name)) literals.set(name, String(right.args[0]))
    }
  })
  for (const guard of action.guards) read(guard.expression as Expression)
  const primary = action.bindings.find((b) => b.mode === "consume") ?? action.bindings.find((b) => b.mode === "pin")
  for (const { spec } of separationsFor(project, d.namespace + "." + id)) {
    const fields = spec.rule === "makerChecker" ? [spec.requesterField] : spec.rule === "independentActor" ? spec.actorFields : []
    const binding = spec.rule === "independentActor" ? spec.binding ?? primary?.name : primary?.name
    for (const field of fields) people.add(binding + "." + field), used.add(binding + "." + field)
  }
  for (const b of existing(action)) {
    const transition = transitionsFor(d, b.object, id)?.transition
    if (transition) used.add(b.name + ".status")
    const local = (name: string) => name.replace(/^item\./, b.name + ".")
    if (transition?.when) read(transition.when as Expression, local)
    for (const law of d.declarations) if (law.kind === "invariant" && law.owner === b.object) read(law.spec.expression as Expression, local)
  }
  for (const other of d.declarations) if (other.kind === "action")
    for (const write of (other.spec.writes ?? []) as { binding: string; property: string; expression: Expression }[]) {
      if (write.expression.op !== "ref" || write.expression.args[0] !== "actor") continue
      const owner = (other.spec.bindings as { name: string; object: string }[]).find((b) => b.name === write.binding)?.object
      for (const b of existing(action)) if (b.object === owner) people.add(b.name + "." + write.property)
    }
  for (const input of action.inputs) used.add("input." + input.name)
  return { used, people, literals }
}

function starting(type: DraftType, literal?: string): string {
  if (type.kind === "option") return literal ?? ""
  if (type.kind === "named") return starting(type.inner, literal)
  if (literal !== undefined) return literal
  if (type.kind === "int") return String(Math.min(type.hi, Math.max(type.lo, 1)))
  if (type.kind === "decimal") return Number(type.lo) > 1 ? type.lo : (1).toFixed(type.scale)
  if (type.kind === "enum") return type.values[0] ?? ""
  if (type.kind === "bool") return "false"
  if (type.kind === "date") return new Date().toISOString().slice(0, 10)
  if (type.kind === "instant") return new Date().toISOString()
  if (type.kind === "duration") return "P1D"
  if (type.kind === "currency") return "USD"
  if (type.kind === "list") return "[]"
  if (type.kind === "record") return JSON.stringify(Object.fromEntries(type.members.map((m) => [m.name, sample(m.type, starting(m.type))])))
  return "Sample"
}

export function trialFields(f: Form, ctx: Context, d: DraftDomain, action: Action, decl: DraftDeclaration, scope: ExpressionScope, editing: boolean) {
  const { used, people, literals } = evidence(ctx.project, d, action, decl.id)
  const labels = roleLabels(ctx.project)
  const persons = ctx.people.map((person) => {
    const roles = assignedRoles(ctx.project, person.id).map((role) => labels[role] ?? names(role))
    return choice(person.id, person.name + (roles.length ? " · " + roles.join(", ") : ""))
  })
  const granted = grantedRoles(ctx.project, ctx.dir, d.namespace + "." + decl.id)
  const able = ctx.people.find((person) => assignedRoles(ctx.project, person.id).some((role) => granted.includes(role)))
  const roles = granted.map((role) => choice(asRole + role, labels[role] ?? names(role)))
  f.select("try.actor", "Person", [...persons, ...roles, choice(visitor, "Someone with no role")], able?.id ?? roles[0]?.id ?? persons[0]?.id)
  const other = ctx.people.find((person) => person.id !== able?.id)?.id ?? ""
  for (const [key, { type, name }] of Object.entries(scope)) {
    const [binding = "", ...path] = key.split(".")
    if (binding !== "input" && !existing(action).some((b) => b.name === binding)) continue
    const inner = primitive(type)
    if (["list", "record"].includes(inner.kind) || (!editing && !used.has(key))) continue
    const id = "try." + key
    if (used.has(key)) f.panel.terms.push({ id, kind: "sample", flag: false })
    const label = name?.label ?? names(path.at(-1) ?? key)
    if (people.has(key)) f.select(id, label, persons, other)
    else if (inner.kind === "enum") {
      const at = existing(action).find((b) => b.name === binding)
      const from = at && key === binding + ".status" ? transitionsFor(d, at.object, decl.id)?.transition?.from : undefined
      const options = inner.values.map((value) => choice(value, name?.values?.[value] ?? names(value)))
      f.select(id, label, type.kind === "option" ? [choice("", "Empty"), ...options] : options, from ?? literals.get(key))
    } else if (inner.kind === "bool") f.select(id, label, [...(type.kind === "option" ? [choice("", "Empty")] : []), choice("true", "Yes"), choice("false", "No")], starting(type))
    else f.field(id, label, starting(type, literals.get(key)), [], inner.kind === "date" ? "YYYY-MM-DD" : "")
  }
}

const empty = { commands: [], bindings: [], inputs: [], writes: [], guards: [], links: [], ownedRows: [], timers: [], transfers: [] }
const ref = (name: string) => ({ op: "ref", args: [name] })
const accept = { assertReceipt: true }

type Arranged = { id: string; ids: Record<string, string>; input: Record<string, Schema.Json> }
function arrange(d: DraftDomain, action: Action, values: Values) {
  const steps: Arranged[] = [], records = new Map<string, string>(), stages = new Map<string, string>()
  function record(object: DraftObject, path: string, trail: readonly string[]): string {
    if (trail.includes(object.name) || trail.length > 4) throw Error("Try cannot fill in records that link back to themselves.")
    const id = "sample_" + (records.size + 1)
    records.set(path, id)
    const links = object.links.filter((link) => ["one", "optional"].includes(link.cardinality) &&
      (link.cardinality === "one" || Object.keys(values).some((key) => key.startsWith("try." + path + "." + link.name + "."))))
    const targets = links.flatMap((link) => {
      const target = objectOf(d, link.target)
      if (!target) {
        if (link.cardinality === "one") throw Error("Try cannot fill in " + names(link.name) + " because it comes from another domain.")
        return []
      }
      return [{ link, id: record(target, path + "." + link.name, [...trail, object.name]) }]
    })
    const stage = values["try." + path + ".status"]
    const machine = d.declarations.find((x) => x.kind === "lifecycle" && x.owner === object.name)
    if (machine && stage) {
      if (stages.has(object.name) && stages.get(object.name) !== stage) throw Error("Choose the same stage for both " + names(object.name) + " records.")
      stages.set(object.name, stage)
      machine.spec = { ...machine.spec, initial: stage }
    }
    const fields = object.fields.filter((field) => field.name !== "status" || !machine)
    const number = steps.length + 1
    const key = "studio_arrange_" + number
    const inputs = [...fields.map((field) => ({ name: "field_" + field.name, type: parameterType(field.type) })),
      ...targets.map(({ link }) => ({ name: "link_" + link.name, type: { kind: "text" as const, maxBytes: 256 } }))]
    d.declarations.push({ kind: "action", id: key, spec: decodeStrict(Schema.JsonObject, { ...empty, bindings: [{ name: "record", mode: "produce", object: object.name }], inputs,
      writes: fields.map((field) => ({ binding: "record", property: field.name, expression: ref("input.field_" + field.name) })),
      links: targets.map(({ link }) => ({ binding: "record", property: link.name, expression: ref("input.link_" + link.name) })) }) })
    steps.push({ id: key, ids: { record: id }, input: Object.fromEntries([
      ...fields.map((field) => ["field_" + field.name, sample(field.type, values["try." + path + "." + field.name] ?? starting(field.type))] as const),
      ...targets.map((target) => ["link_" + target.link.name, target.id] as const)]) })
    return id
  }
  for (const b of existing(action)) record(objectOf(d, b.object)!, b.name, [])
  return { steps, records }
}

export function runTrial(ctx: Context, namespace: string, id: string, values: Values, checks: readonly ActionCheck[], compile: (project: Blueprint) => Compilation): Result {
  const attempt = (keep: (separation: string) => boolean, limit = Infinity) => {
    const project = structuredClone(ctx.project)
    const d = project.domains!.find((x) => x.namespace === namespace)!
    const decl = d.declarations.find((x) => x.kind === "action" && x.id === id)!
    const action = decl.spec as unknown as Action
    d.declarations = d.declarations.filter((x) => x.kind !== "scenario" && (x.kind !== "separation" || x.owner !== namespace + "." + id || keep(x.id)))
    const codes = new Map<string, string>()
    const rename = (code: string, check: string, next: string) => {
      const refusal = d.declarations.find((x) => x.kind === "refusal" && x.id === code)
      if (!refusal) return code
      d.declarations.push({ ...structuredClone(refusal), id: next })
      codes.set(namespace + "." + next, check)
      return next
    }
    const guards = action.guards.slice(0, limit).map((guard, i) => ({ ...guard, refusal: rename(guard.refusal, "guard:" + i, "studio_guard_" + i) }))
    for (const [i, b] of existing(action).entries()) {
      const machine = d.declarations.find((x) => x.kind === "lifecycle" && x.owner === b.object)
      if (!machine) continue
      const transitions = (machine.spec.transitions as { action: string; refusal: string }[]).map((t) =>
        t.action === id ? { ...t, refusal: rename(t.refusal, "stage:" + b.name, "studio_stage_" + i) } : t)
      machine.spec = { ...machine.spec, transitions }
    }
    const { refusalOrder: _order, ...spec } = decl.spec
    decl.spec = decodeStrict(Schema.JsonObject, { ...spec, guards })
    const { steps, records } = arrange(d, action, values)
    if (steps.length && accessPolicyId(domainCatalog(d))) {
      project.duties.push({ id: keeper, label: "Studio trial" })
      d.readerRoles = [...(d.readerRoles ?? []), keeper]
    }
    const person = values["try.actor"]!
    const roles = person.startsWith(asRole) ? [person.slice(asRole.length)] : assignedRoles(ctx.project, person)
    const ids = Object.fromEntries(action.bindings.map((b) => [b.name, records.get(b.name) ?? "sample_new_" + b.name]))
    const input = Object.fromEntries(action.inputs.map((p) => [p.name, sample(p.type, values["try.input." + p.name] ?? starting(p.type))]))
    const step = (actionId: string, userId: string, roles: string[], ids: Record<string, string>, input: Record<string, Schema.Json>, key: string) =>
      ({ op: "action", actor: { userId, roles }, actionId: namespace + "." + actionId, idempotencyKey: key, input: { ids, input }, expect: accept })
    const observed = observeScenario(compile(project), [
      ...steps.map((s, i) => step(s.id, "studio_trial", [keeper], s.ids, s.input, "arrange-" + i)),
      step(id, person.replace(asRole, "studio_"), roles.length ? roles : [visitor], ids, input, "try"),
    ])
    return { observed, codes, arranged: steps.length, guards: action.guards.length }
  }
  const { observed, codes, arranged, guards } = attempt(() => true)
  const laws = checks.filter((check) => check.kind === "always")
  const law = laws.length === 1 ? laws[0]!.id : ""
  if (observed.step < arranged) {
    if (!observed.refusal) throw Error("Try could not prepare the sample record. " + observed.message)
    return { readOnly: true, outcome: "earlier", stopped: law, message: "" }
  }
  if (!observed.refusal) {
    if (observed.message) throw Error(observed.message)
    return { readOnly: true, outcome: "allowed", message: "" }
  }
  if (observed.refusal !== "action.permission_denied") {
    let stopped = codes.get(observed.refusal) ?? (observed.refusal.startsWith("core.") ? law : "")
    if (!stopped && guards && !attempt(() => true, 0).observed.refusal) {
      let passed = 0, refused = guards
      while (refused - passed > 1) {
        const middle = Math.floor((passed + refused) / 2)
        if (attempt(() => true, middle).observed.refusal) refused = middle
        else passed = middle
      }
      stopped = "guard:" + (refused - 1)
    }
    return { readOnly: true, outcome: "blocked", stopped, message: "", ...(!stopped && observed.refusal === "action.invalid_input" ? { lines: ["A sample value is outside what this action accepts."] } : {}) }
  }
  const separations = separationsFor(ctx.project, namespace + "." + id)
  if (separations.length && attempt(() => false).observed.refusal !== "action.permission_denied")
    for (const rule of separations)
      if (separations.length === 1 || attempt((key) => key === rule.id).observed.refusal === "action.permission_denied")
        return { readOnly: true, outcome: "blocked", stopped: "separation:" + rule.id, message: "" }
  return { readOnly: true, outcome: "blocked", stopped: "who", message: "" }
}
