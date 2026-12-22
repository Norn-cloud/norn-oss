import * as Schema from "effect/Schema"
import { decodeStrict, type DraftDeclaration, type DraftDomain, type DraftObject } from "../exact/studio-schema.ts"
import { expressionSource, type Expression } from "../exact/expression.ts"
import { lifecycleGraph } from "../exact/flow-graph.ts"
import { choice, entry, fieldValue, names as readable, type Form } from "./studio-form.ts"
import {
  declarationItem,
  domainSource,
  expressionField,
  fieldName,
  objectScope,
  objectSource,
  objectTitle,
  saveDeclaration,
} from "./studio-declarations.ts"
import { declarationName } from "./studio-action-overview.ts"

export const lawKinds = ["invariant", "law", "noOverlap", "lifecycle"]
const key = Schema.String.check(Schema.isPattern(/^[a-z][a-z0-9_]*$/))
const machine = Schema.Struct({
  states: Schema.Array(key),
  initial: key,
  transitions: Schema.Array(
    Schema.Struct({
      from: key,
      to: key,
      action: key,
      refusal: key,
      guardOrder: Schema.optional(Schema.Literals(["before", "after"])),
      when: Schema.optional(Schema.JsonObject),
    }),
  ),
})
const predicate = Schema.Struct({ expression: Schema.JsonObject, alias: Schema.optional(key) })
const interval = Schema.Struct({ partitionBy: Schema.Array(key), start: key, end: key })
const q = JSON.stringify
const names = (text: string) =>
  text
    .split(",")
    .map((s) => s.trim())
    .filter(Boolean)
function lifecycle(decl: DraftDeclaration) {
  const spec = decodeStrict(machine, decl.spec)
  if (new Set(spec.states).size !== spec.states.length || !spec.states.includes(spec.initial))
    throw Error("Choose distinct states and a listed initial state.")
  if (new Set(spec.transitions.map((t) => t.action)).size !== spec.transitions.length)
    throw Error("Each transition needs its own action.")
  for (const t of spec.transitions)
    if (!spec.states.includes(t.from) || !spec.states.includes(t.to)) throw Error("Check the states for " + t.action)
  return spec
}
export function transitionsFor(d: DraftDomain, owner: string, action: string) {
  const declaration = d.declarations.find((x) => x.kind === "lifecycle" && x.owner === owner)
  if (!declaration) return
  const spec = lifecycle(declaration)
  return { initial: spec.initial, transition: spec.transitions.find((t) => t.action === action) }
}
function invariant(d: DraftDomain, owner: string, decl: DraftDeclaration) {
  const { expression, alias = "item" } = decodeStrict(predicate, decl.spec)
  return "(" + alias + ") => " + expressionSource(expression as Expression, objectScope(d, owner, "item", alias))
}
export function lawSource(d: DraftDomain, decl: DraftDeclaration) {
  const object = d.objects.find((o) => o.name === decl.owner)
  if (!object) throw Error("Choose an object for " + decl.id)
  const id = decodeStrict(key, decl.id)
  if (decl.kind === "invariant") return ""
  if (decl.kind === "lifecycle") {
    for (const t of lifecycle(decl).transitions) {
      const action = d.declarations.find((x) => x.kind === "action" && x.id === t.action)
      const bindings = action?.spec.bindings
      if (
        !Array.isArray(bindings) ||
        bindings.filter(
          (b) =>
            b &&
            typeof b === "object" &&
            "object" in b &&
            b.object === object.name &&
            (b.mode === "pin" || b.mode === "consume"),
        ).length !== 1
      )
        throw Error(t.action + " must pin or consume one " + object.name + " to drive this transition.")
    }
    return ""
  }
  const domain = domainSource(d)
  const name = domain + "_" + decl.kind + "_" + id
  const member = "id: " + q(id) + ", on: " + objectSource(d, object.name)
  const prefix = "export const " + name + " = Norn." + decl.kind + "(" + domain + ", { " + member + ", "
  if (decl.kind === "law") return prefix + "invariant: " + invariant(d, object.name, decl) + " })"
  const spec = decodeStrict(interval, decl.spec)
  return prefix + "partitionBy: " + q(spec.partitionBy) + ", start: " + q(spec.start) + ", end: " + q(spec.end) + " })"
}
export function lawMembers(d: DraftDomain, o: DraftObject) {
  const local = d.declarations.filter((x) => x.owner === o.name)
  const invariants = local.filter((x) => x.kind === "invariant")
  const machines = local.filter((x) => x.kind === "lifecycle")
  const members: string[] = []
  if (invariants.length)
    members.push("invariants: { " + invariants.map((x) => q(x.id) + ": " + invariant(d, o.name, x)).join(", ") + " }")
  if (machines.length > 1) throw Error("Keep one lifecycle for " + o.name)
  if (machines[0]) {
    const { states, initial } = lifecycle(machines[0])
    if (o.lifecycle) throw Error("Remove the existing lifecycle before adding another for " + o.name)
    members.push("lifecycle: " + q({ states, initial }))
  }
  return members
}
export function lawForm(f: Form, d: DraftDomain, kind: string, current?: DraftDeclaration) {
  const [, , , part, index] = f.panel.item.split("/")
  const owner = current?.owner ?? part ?? d.objects[0]?.name
  const o = d.objects.find((x) => x.name === owner)
  if (!o) throw Error("Choose an object.")
  f.heading(current ? declarationName(current) : "New " + kind, objectTitle(o))
  const scope = objectScope(d, o.name, "item", "item")
  if (!current) f.field("id", "Stable key")
  const spec = current?.spec
  if (kind === "lifecycle") {
    const m = current ? lifecycle(current) : { states: [], initial: "", transitions: [] }
    if (current) {
      const base = declarationItem(d, current)
      const shown = fieldName(o, "status", "").values
      const stage = (value: string) => shown[value] ?? readable(value)
      const named = (kind: string, id: string) => {
        const found = d.declarations.find((x) => x.kind === kind && x.id === id)
        return found ? declarationName(found) : readable(id)
      }
      f.panel.rows.push(
        ...m.transitions.map((t, i) =>
          entry(base + "/transition/" + i, stage(t.from) + " → " + stage(t.to), named("action", t.action), "Transition")),
        entry(base + "/transition/+", "Add transition"),
      )
      f.panel.graphs.push(lifecycleGraph(base, m.states, m.initial, m.transitions, f.panel.item))
      if (part === "transition") {
        const pos = index === "+" ? m.transitions.length : Number(index)
        const old = m.transitions[pos]
        const states = m.states.map((s) => choice(s, stage(s)))
        const choices = (k: string) => d.declarations.filter((x) => x.kind === k).map((x) => choice(x.id, declarationName(x)))
        f.select("from", "From", states, old?.from)
        f.select("to", "To", states, old?.to)
        f.select("action", "Action", choices("action"), old?.action)
        f.select("refusal", "Message", choices("refusal"), old?.refusal)
        f.select(
          "guardOrder",
          "Check stage",
          [choice("before", "Before the rules"), choice("after", "After the rules")],
          old ? (old.guardOrder ?? "after") : "before",
        )
        const when = expressionField(f, "when", "Only when", scope, old?.when as Expression, { kind: "bool" })
        f.action("save", "Save transition", (v) => {
          if (!old && index !== "+") throw Error("Select a transition.")
          m.transitions.splice(pos, 1, {
            from: v.from!,
            to: v.to!,
            action: v.action!,
            refusal: v.refusal!,
            guardOrder: v.guardOrder === "before" ? "before" : "after",
            ...(v.when?.trim() ? { when: when(v) } : {}),
          })
          current.spec = decodeStrict(Schema.JsonObject, m)
          lifecycle(current)
          return { item: base }
        })
        if (old)
          f.action(
            "remove",
            "Remove transition",
            () => {
              m.transitions.splice(pos, 1)
              current.spec = decodeStrict(Schema.JsonObject, m)
              return { item: base }
            },
            "danger",
          )
        return
      }
    }
    f.field("states", "States", m.states.join(", "), [], "Separate states with commas.")
    f.field("initial", "Initial state", m.initial)
    saveDeclaration(f, d, current, (v) => {
      const next = {
        kind,
        owner: o.name,
        id: current?.id ?? fieldValue(v, "id"),
        spec: decodeStrict(Schema.JsonObject, { ...m, states: names(v.states!), initial: v.initial }),
      }
      lifecycle(next)
      return next
    })
  } else if (kind === "noOverlap") {
    const old = spec && decodeStrict(interval, spec)
    const dates = o.fields.filter((x) => x.type.kind === "date" || x.type.kind === "instant").map((x) => choice(x.name))
    f.select("start", "Start", dates, old?.start)
    f.select("end", "End", dates, old?.end)
    f.field("partitionBy", "Group by", old?.partitionBy.join(", "), [], "Separate field names with commas.")
    saveDeclaration(f, d, current, (v) => ({
      kind,
      owner: o.name,
      id: current?.id ?? fieldValue(v, "id"),
      spec: { start: v.start!, end: v.end!, partitionBy: names(v.partitionBy!) },
    }))
  } else {
    if (kind === "law")
      f.field(
        "alias",
        "Rule binding",
        String(spec?.alias ?? "item"),
        [],
        "Reference this object as item in the expression.",
      )
    const parse = expressionField(f, "expression", "Must hold", scope, spec?.expression as Expression, { kind: "bool" })
    saveDeclaration(f, d, current, (v) => ({
      kind,
      owner: o.name,
      id: current?.id ?? fieldValue(v, "id"),
      spec: { expression: parse(v), ...(kind === "law" ? { alias: decodeStrict(key, v.alias) } : {}) },
    }))
  }
}
