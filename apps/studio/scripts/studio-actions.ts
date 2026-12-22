import * as Schema from "effect/Schema"
import { MarkingSpecSchema } from "../exact/security-model.ts"
import {
  decodeStrict,
  DraftTypeSchema,
  type Blueprint,
  type DraftDeclaration,
  type DraftDomain,
  type DraftType,
} from "../exact/studio-schema.ts"
import { expressionSource, formatExpression, type Expression, type ExpressionScope } from "../exact/expression.ts"
import { choice, entry, fieldValue, keyFor, names, type Context, type Form, type Values } from "./studio-form.ts"
import {
  declarationItem,
  domainSource,
  expressionField,
  fieldName,
  objectScope,
  objectSource,
  objectTitle,
  saveDeclaration,
  typeSource,
} from "./studio-declarations.ts"
import { typeEditor } from "./studio-type-editor.ts"
import { actionOverview, declarationName, refusalName, roleLabels } from "./studio-action-overview.ts"
import { runTrial, trialFields } from "./studio-rule-trial.ts"
import type { Compilation } from "./studio-compile.ts"
import { transitionsFor } from "./studio-laws.ts"

export const actionKinds = ["action", "refusal", "ledger"]
const text = Schema.String
const key = text.check(Schema.isPattern(/^[a-z][a-z0-9_]*$/))
const parameter = Schema.Struct({ name: key, type: DraftTypeSchema })
const expression = Schema.JsonObject
const statuses = ["precondition", "permission", "conflict", "invalid", "limit", "visibility", "internal"] as const
const refusal = Schema.Struct({
  label: Schema.optional(text),
  status: Schema.Literals(statuses),
  message: text,
  payload: Schema.Array(parameter),
})
const ledger = Schema.Struct({ object: text, quantity: key, unit: text })
const command = Schema.Struct({
  connector: text,
  operation: Schema.Literals(["create", "submit", "update", "cancel"]),
  doctype: text,
  fields: Schema.Record(text, text),
  name: Schema.optional(text),
})
const action = Schema.Struct({
  label: Schema.optional(text),
  refusalOrder: Schema.optional(Schema.Array(key)),
  commands: Schema.Array(command),
  bindings: Schema.Array(
    Schema.Struct({ name: key, mode: Schema.Literals(["pin", "produce", "consume"]), object: text }),
  ),
  inputs: Schema.Array(parameter),
  writes: Schema.Array(Schema.Struct({ binding: key, property: key, expression })),
  guards: Schema.Array(Schema.Struct({ refusal: key, expression, payload: Schema.Record(key, expression) })),
  links: Schema.Array(
    Schema.Union([
      Schema.Struct({ binding: key, property: key, target: key }),
      Schema.Struct({ binding: key, property: key, expression }),
    ]),
  ),
  ownedRows: Schema.Array(Schema.Struct({ binding: key, collection: key, input: key })),
  timers: Schema.Array(Schema.Struct({ id: key, after: text, action: key })),
  transfers: Schema.Array(Schema.Struct({ ledger: key, from: key, to: key, amount: expression })),
})
const q = JSON.stringify
export function actionSpec(d: DraftDeclaration) {
  return decodeStrict(action, d.spec)
}
export type Action = Omit<ReturnType<typeof actionSpec>, "label">
const empty = (): Action => ({
  commands: [],
  bindings: [],
  inputs: [],
  writes: [],
  guards: [],
  links: [],
  ownedRows: [],
  timers: [],
  transfers: [],
})
export function parameterType(type: DraftType): DraftType {
  if (type.kind === "named") return parameterType(type.inner)
  if (type.kind === "decimal") {
    const { currencySource, additivity, ...value } = type
    return value
  }
  if ("inner" in type) return { ...type, inner: parameterType(type.inner) }
  if (type.kind === "record")
    return { ...type, members: type.members.map((m) => ({ ...m, type: parameterType(m.type) })) }
  return type
}
function typeMap(items: { name: string; type: DraftType }[]) {
  return "{ " + items.map((i) => q(i.name) + ": " + typeSource(i.type)).join(", ") + " }"
}
function orderedRefusals(used: Set<string>, order: readonly string[] = []) {
  return [...new Set([...order.filter((code) => used.has(code)), ...used])]
}
function unique(names: string[]) {
  if (new Set(names).size !== names.length) throw Error("Use a different name for each field or binding.")
}
export function lookup(d: DraftDomain, kind: string, id: string) {
  const found = d.declarations.find((item) => item.kind === kind && item.id === id)
  if (!found) throw Error("Unknown " + kind + " " + id)
  return found
}
export function actionScope(d: DraftDomain, s: Action) {
  const scope = objectScope(d, "", "", "ctx.")
  unique(s.bindings.map((b) => b.name))
  unique(s.inputs.map((i) => i.name))
  for (const b of s.bindings) {
    if (["actor", "now", "input", "today", "settings"].includes(b.name)) throw Error("Reserved binding " + b.name)
    if (b.mode !== "produce") Object.assign(scope, objectScope(d, b.object, b.name, "ctx." + b.name))
  }
  for (const i of s.inputs) scope["input." + i.name] = { type: i.type, source: "ctx.input." + i.name }
  return scope
}
const symbol = (d: DraftDomain, kind: string, id: string) => domainSource(d) + "_" + kind + "_" + decodeStrict(key, id)
function bound(d: DraftDomain, s: Action, name: string) {
  const binding = s.bindings.find((b) => b.name === name)
  const object = d.objects.find((o) => o.name === binding?.object)
  if (!object) throw Error("Unknown binding " + name)
  return object
}
function emit(tree: object, scope: ExpressionScope) {
  return expressionSource(tree as Expression, scope)
}
export function outcomeMarkings(d: DraftDomain) {
  const targets = new Map<string, string[]>()
  for (const marking of d.declarations) {
    if (marking.kind !== "marking") continue
    const id = d.namespace + "." + decodeStrict(key, marking.id)
    const spec = decodeStrict(MarkingSpecSchema, marking.spec)
    if (
      !spec.fields.some(({ object, field }) =>
        d.objects.some((o) => o.name === object && o.fields.some((f) => f.name === field && f.marking === id)),
      )
    )
      throw Error("Confidential outcomes require a declared field marking: " + id)
    for (const actionId of spec.confidentialOutcomes) {
      if (!actionId.startsWith(d.namespace + ".")) throw Error("Unknown action " + actionId)
      const action = lookup(d, "action", actionId.slice(d.namespace.length + 1))
      const list = targets.get(action.id) ?? []
      if (!list.includes(id)) list.push(id)
      targets.set(action.id, list)
    }
  }
  return targets
}

export function actionSource(d: DraftDomain, decl: DraftDeclaration, markings = outcomeMarkings(d)) {
  const prefix = "export const " + symbol(d, decl.kind, decl.id) + " = Norn."
  const domain = domainSource(d)
  if (decl.kind === "refusal") {
    const r = decodeStrict(refusal, decl.spec)
    unique(r.payload.map((p) => p.name))
    return `${prefix}refusal(${domain}, { code: ${q(decl.id)}, status: ${q(r.status)}, payload: ${typeMap(r.payload)} })`
  }
  if (decl.kind === "ledger") {
    const l = decodeStrict(ledger, decl.spec)
    const unit = l.unit ? ", unit: " + q(l.unit) : ""
    return `${prefix}ledger(${domain}, { id: ${q(decl.id)}, on: ${objectSource(d, l.object)}, quantity: ${q(l.quantity)}${unit} })`
  }
  const s = actionSpec(decl),
    scope = actionScope(d, s)
  const fields = ["id: " + q(decl.id), "input: " + typeMap(s.inputs)]
  const outcomes = markings.get(decl.id)
  if (outcomes?.length) {
    for (const id of outcomes)
      if (!d.declarations.some((x) => x.kind === "marking" && d.namespace + "." + x.id === id))
        throw Error("Unknown confidential outcome marking " + id)
    fields.push("confidentialOutcome: " + q(outcomes))
  }
  for (const mode of ["pin", "produce", "consume"]) {
    const pairs = s.bindings.filter((b) => b.mode === mode).map((b) => q(b.name) + ": " + objectSource(d, b.object))
    if (pairs.length) fields.push(mode + "s: { " + pairs.join(", ") + " }")
  }
  const writes = new Map<string, Map<string, string>>()
  function set(binding: string, property: string, value: string, first = false) {
    const row = writes.get(binding) ?? new Map<string, string>()
    if (row.has(property)) throw Error("Duplicate write to " + binding + "." + property)
    if (first) writes.set(binding, new Map([[property, value], ...row]))
    else {
      row.set(property, value)
      writes.set(binding, row)
    }
  }
  for (const w of s.writes) {
    if (!bound(d, s, w.binding).fields.some((f) => f.name === w.property))
      throw Error("Unknown property " + w.binding + "." + w.property)
    set(w.binding, w.property, emit(w.expression, scope))
  }
  for (const link of s.links) {
    const relation = bound(d, s, link.binding).links.find((l) => l.name === link.property)
    if (!relation || !["one", "optional"].includes(relation.cardinality))
      throw Error("Choose a single link for " + link.property)
    if ("target" in link) {
      const target = bound(d, s, link.target)
      if (relation.target !== d.namespace + "." + target.name) throw Error("Check link target " + link.property)
      set(link.binding, link.property, "ctx." + link.target)
    } else set(link.binding, link.property, emit(link.expression, scope))
  }
  const refusals = new Set<string>()
  const guards: string[] = []
  function guard(condition: string, code: string, payload: Record<string, object>) {
    const r = decodeStrict(refusal, lookup(d, "refusal", code).spec)
    const name = symbol(d, "refusal", code)
    if (Object.keys(payload).length !== r.payload.length || r.payload.some((p) => !Object.hasOwn(payload, p.name)))
      throw Error("Supply every payload field for " + code)
    const args = Object.entries(payload).map(([k, v]) => q(k) + ": " + emit(v, scope))
    refusals.add(code)
    guards.push("Norn.refuseIf(" + condition + ", " + name + (args.length ? ", { " + args.join(", ") + " }" : "") + ")")
  }
  const later: Array<() => void> = []
  for (const b of s.bindings) {
    const machine = transitionsFor(d, b.object, decl.id)
    if (!machine) continue
    if (b.mode === "produce") set(b.name, "status", q(machine.initial))
    else if (machine.transition) {
      const t = machine.transition
      const checkState = () => {
        guard("ctx." + b.name + ".status !== " + q(t.from), t.refusal, {})
        if (t.when)
          guard("E.not(" + emit(t.when, objectScope(d, b.object, "item", "ctx." + b.name)) + ")", t.refusal, {})
      }
      if (t.guardOrder === "before") checkState()
      else later.push(checkState)
      set(b.name, "status", q(t.to), true)
    }
  }
  for (const g of s.guards) guard(emit(g.expression, scope), g.refusal, g.payload)
  for (const checkState of later) checkState()
  const decision = [
    "write: { " +
      Array.from(
        writes,
        ([name, row]) => q(name) + ": { " + Array.from(row, ([k, v]) => q(k) + ": " + v).join(", ") + " }",
      ).join(", ") +
      " }",
  ]
  if (guards.length) {
    const declared = orderedRefusals(refusals, s.refusalOrder)
    fields.push("refusal: [" + declared.map((code) => symbol(d, "refusal", code)).join(", ") + "]")
    decision.push("refuse: [" + guards.join(", ") + "]")
  }
  if (s.ownedRows.length) {
    const rows: Record<string, Record<string, string>> = Object.create(null)
    for (const r of s.ownedRows) {
      if (!bound(d, s, r.binding).ownedRows.some((c) => c.name === r.collection))
        throw Error("Unknown collection " + r.collection)
      const row = (rows[r.binding] ??= Object.create(null))
      if (Object.hasOwn(row, r.collection)) throw Error("Duplicate collection " + r.collection)
      row[r.collection] = r.input
    }
    fields.push("ownedRows: " + q(rows))
  }
  if (s.commands.length) fields.push("commands: " + q(s.commands))
  if (s.timers.length)
    fields.push(
      "timers: " + q(s.timers.map((t) => ({ ...t, action: d.namespace + "." + lookup(d, "action", t.action).id }))),
    )
  if (s.transfers.length)
    decision.push(
      "transfers: [" +
        s.transfers
          .map((t) => {
            lookup(d, "ledger", t.ledger)
            const ledger = symbol(d, "ledger", t.ledger)
            return `{ ledger: ${ledger}, from: ${q(t.from)}, to: ${q(t.to)}, amount: ${emit(t.amount, scope)} }`
          })
          .join(", ") +
        "]",
    )
  fields.push("decide: (ctx) => ({ " + decision.join(", ") + " })")
  return prefix + "action(" + domain + ", {\n  " + fields.join(",\n  ") + "\n})"
}

function commandFields(f: Form, c: Action["commands"][number] | undefined) {
  f.field("connector", "Connector", c?.connector)
  f.select(
    "operation",
    "Operation",
    ["create", "submit", "update", "cancel"].map((x) => choice(x)),
    c?.operation,
  )
  f.field("doctype", "Document type", c?.doctype)
  f.field("name", "Document reference", c?.name, [], "Required except when creating a document.")
  f.field(
    "fields",
    "Fields",
    Object.entries(c?.fields ?? {})
      .map(([k, v]) => k + "=" + v)
      .join("\n"),
    [],
    "One field=reference per line, for example ticket=ids.ticket",
    true,
  )
  return (v: Values) => {
    const fields: Record<string, string> = Object.create(null)
    for (const line of v.fields!.split("\n").filter((l) => l.trim())) {
      const [name, ref, ...rest] = line.split("=").map((x) => x.trim())
      if (!name || !ref || rest.length || Object.hasOwn(fields, name))
        throw Error("Enter each field and its reference once.")
      fields[name] = ref
    }
    return {
      connector: fieldValue(v, "connector"),
      operation: v.operation,
      doctype: fieldValue(v, "doctype"),
      fields,
      ...(v.operation !== "create" || v.name ? { name: fieldValue(v, "name") } : {}),
    }
  }
}

const kindLabels: Record<DraftType["kind"], string> = {
  text: "Text",
  int: "Whole number",
  bool: "Yes or no",
  date: "Date",
  enum: "Choice",
  decimal: "Decimal number",
  currency: "Currency",
  instant: "Date and time",
  duration: "Duration",
  option: "Optional value",
  named: "Named type",
  list: "List",
  record: "Group of fields",
}

const groups = {
  inputs: ["Input", "Inputs"],
  bindings: ["Binding", "Bindings"],
  writes: ["Write", "Writes"],
  guards: ["Guard", "Guards"],
  links: ["Link", "Links"],
  ownedRows: ["Owned rows", "Owned rows"],
  timers: ["Timer", "Timers"],
  transfers: ["Transfer", "Transfers"],
  commands: ["Connector command", "Connector commands"],
} as const

function rowDescription(d: DraftDomain, row: Action[keyof typeof groups][number]): [string, string] {
  if ("connector" in row) return [row.doctype, row.connector + " · " + row.operation]
  if ("object" in row) return [names(row.name), row.mode + " · " + row.object]
  if ("name" in row) return [names(row.name), row.type.kind]
  if ("property" in row)
    return [
      row.binding + "." + row.property,
      "target" in row ? row.target : formatExpression(row.expression as Expression),
    ]
  if ("refusal" in row)
    return [refusalName(d, row.refusal), row.refusal + " · " + formatExpression(row.expression as Expression)]
  if ("ledger" in row) return [row.ledger, row.from + " → " + row.to]
  if ("collection" in row) return [row.binding + "." + row.collection, row.input]
  return [names(row.id), row.after + " · " + row.action]
}

function parameterEditor(f: Form, d: DraftDomain, old?: { name: string; type: DraftType }) {
  f.field("name", "Name", old?.name)
  const labels = new Map<string, string>()
  const types = new Map<string, DraftType>(
    d.objects.flatMap((o) =>
      o.fields.map((field) => {
        labels.set(o.name + "." + field.name, objectTitle(o) + " · " + fieldName(o, field.name, "").label)
        return [o.name + "." + field.name, field.type] as const
      }),
    ),
  )
  for (const kind of ["date", "duration", "instant", "currency", "bool"] as const) types.set(kind, { kind })
  types.set("text", { kind: "text", maxBytes: 256 })
  types.set("int", { kind: "int", lo: -2147483648, hi: 2147483647 })
  if (old) types.set("current", old.type)
  f.select(
    "type",
    "Type",
    [...types].map(([id, t]) => choice(id, labels.get(id) ?? (id === "current" ? "Current · " : "") + kindLabels[t.kind])),
    old ? "current" : undefined,
    "Choose a model field to reuse its full type and bounds.",
  )
  return (v: Values) => ({ name: fieldValue(v, "name"), type: parameterType(types.get(fieldValue(v, "type"))!) })
}
const newRefusal = "+"
function addRefusal(d: DraftDomain, text: string) {
  const message = text.trim()
  if (!message) throw Error("Write the message people see when this is refused.")
  const stem = (/^[a-z]/.test(keyFor(message)) ? keyFor(message) : "message_" + keyFor(message)).replace(/_$/, "")
  const taken = (id: string) => d.declarations.some((x) => x.kind === "refusal" && x.id === id)
  let id = stem
  for (let n = 2; taken(id); n++) id = stem + "_" + n
  d.declarations.push({ kind: "refusal", id, spec: { label: message, status: "precondition", message, payload: [] } })
  return id
}
export function actionForm(
  f: Form,
  d: DraftDomain,
  kind: string,
  ctx: Context,
  compile: (project: Blueprint) => Compilation,
  current?: DraftDeclaration,
) {
  const id = current?.id ?? ""
  f.heading(current ? declarationName(current) : "New " + kind, id || d.namespace)
  const base = declarationItem(d, { kind, id })
  const [, , , part, index, sub, ...nested] = f.panel.item.split("/")
  const objectNames = d.objects.map((o) => choice(o.name))
  if (kind === "ledger") {
    const old = current && decodeStrict(ledger, current.spec)
    f.select("object", "Object", objectNames, old?.object)
    f.field("quantity", "Quantity field", old?.quantity)
    f.field("unit", "Unit", old?.unit)
    return saveDeclaration(f, d, current, (v) => ({
      kind,
      id: id || fieldValue(v, "id"),
      spec: decodeStrict(ledger, { object: v.object, quantity: v.quantity, unit: v.unit }),
    }))
  }
  const s = current && kind === "action" ? actionSpec(current) : empty()
  const r =
    current && kind === "refusal"
      ? decodeStrict(refusal, current.spec)
      : { status: "precondition", message: "", payload: [] }
  const group = part && Object.hasOwn(groups, part) ? (part as keyof typeof groups) : undefined
  const items = group ? s[group] : r.payload
  const position = index === "+" ? items.length : Number(index)
  function parameterRow(parameters: Action["inputs"]) {
    const field = parameters[position]
    const path = base + "/" + part + "/" + index
    if (sub === "type" && current && field) {
      const owner = { name: id, fields: parameters, links: [] }
      const editor: Form = {
        ...f,
        action(command, label, submit, tone) {
          f.action(
            command,
            label,
            async (values, digest) => {
              const result = await submit(values, digest)
              if (!result.readOnly) {
                field.type = parameterType(field.type)
                current.spec = decodeStrict(
                  Schema.JsonObject,
                  kind === "action" ? decodeStrict(action, s) : decodeStrict(refusal, r),
                )
              }
              return result.item ? { ...result, item: result.item.replace(base + "/field/" + index, path) } : result
            },
            tone,
          )
        },
      }
      return typeEditor(editor, d, owner, base, ["field", index!, sub, ...nested])
    }
    editRow(parameterEditor(f, d, field))
    if (field) f.action("type", "Edit type", () => ({ item: path + "/type", readOnly: true }), "quiet")
  }
  function update(value?: unknown) {
    if (!current || !(index === "+" || (Number.isInteger(position) && position >= 0 && position < items.length)))
      throw Error("Select an existing row.")
    if (value) (items as unknown[]).splice(position, 1, value)
    else items.splice(position, 1)
    current.spec = decodeStrict(
      Schema.JsonObject,
      kind === "action" ? decodeStrict(action, s) : decodeStrict(refusal, r),
    )
    return { item: base }
  }
  function editRow(prepare: (v: Values) => unknown) {
    f.action("save", group === "guards" ? "Save rule" : "Save", (v) => update(prepare(v)))
    if (index !== "+") f.action("remove", group === "guards" ? "Remove rule" : "Remove", () => update(), "danger")
  }
  if (!current && kind === "action") {
    f.field("id", "Action key")
    f.field("label", "Display name")
    return saveDeclaration(f, d, current, (v) => ({
      kind,
      id: fieldValue(v, "id"),
      spec: decodeStrict(Schema.JsonObject, { ...s, ...(v.label?.trim() ? { label: v.label.trim() } : {}) }),
    }))
  }
  if (kind === "refusal") {
    if (part === "payload") return parameterRow(r.payload)
    f.field("label", "Display name", current?.spec.label as string | undefined)
    f.select(
      "status",
      "Category",
      statuses.map((x) => choice(x)),
      r.status,
    )
    f.field("message", "Builder note", r.message, [], "The runtime returns the refusal code and payload.")
    if (current)
      f.panel.rows.push(
        ...r.payload.map((p, i) => entry(base + "/payload/" + i, p.name, id, "Payload")),
        entry(base + "/payload/+", "Add payload field", id),
      )
    return saveDeclaration(f, d, current, (v) => ({
      kind,
      id: id || fieldValue(v, "id"),
      spec: decodeStrict(
        Schema.JsonObject,
        decodeStrict(refusal, { ...r, label: v.label, status: v.status, message: v.message }),
      ),
    }))
  }
  if (!current) throw Error("Choose an action.")
  const scope = actionScope(d, s)
  scope["actor.roles"]!.name!.values = roleLabels(ctx.project)
  const overview = actionOverview(ctx.project, ctx.dir, d, s, current, scope)
  f.panel.actionOverview = overview
  function tryIt(prepare?: (v: Values) => void) {
    trialFields(f, ctx, d, s, current!, scope, !!prepare)
    f.action(
      "try",
      "Try it",
      (v) => {
        const before = structuredClone(d.declarations)
        try {
          prepare?.(v)
          return runTrial(ctx, d.namespace, id, v, overview.checks, compile)
        } finally {
          d.declarations = before
        }
      },
      "quiet",
    )
  }
  for (const [k, [label, plural]] of Object.entries(groups)) {
    const rows = s[k as keyof typeof groups]
    f.panel.rows.push(
      entry(base + "/" + k + "/+", plural, String(rows.length), "section"),
      ...rows.map((row, i) => entry(base + "/" + k + "/" + i, ...rowDescription(d, row), label)),
    )
  }
  if (!group) {
    f.field("label", "Display name", current.spec.label as string | undefined)
    const before: string[] = []
    const after: string[] = []
    for (const binding of s.bindings) {
      if (binding.mode === "produce") continue
      const transition = transitionsFor(d, binding.object, id)?.transition
      if (transition) {
        const list = transition.guardOrder === "before" ? before : after
        list.push(transition.refusal)
      }
    }
    const used = new Set([...before, ...s.guards.map((g) => g.refusal), ...after])
    const codes = orderedRefusals(used, s.refusalOrder)
    if (codes.length > 1) {
      const options = codes.map((code) => choice(code, refusalName(d, code)))
      for (const [i, code] of codes.entries())
        f.select(
          "refusalOrder/" + i,
          "Message " + (i + 1),
          options,
          code,
          i === 0 ? "The order published with the app. Checks still run in their own order." : "",
        )
    }
    tryIt()
    return saveDeclaration(f, d, current, (v) => {
      const spec = { ...current.spec }
      if (v.label?.trim()) spec.label = v.label.trim()
      else delete spec.label
      if (codes.length > 1) {
        const order = codes.map((_, i) => fieldValue(v, "refusalOrder/" + i))
        if (new Set(order).size !== codes.length || order.some((code) => !used.has(code)))
          throw Error("List each message once.")
        spec.refusalOrder = order
      } else delete spec.refusalOrder
      return { ...current, spec }
    })
  }
  f.heading(groups[group][0], declarationName(current))
  const recordName = (binding: Action["bindings"][number]) => {
    const title = objectTitle(bound(d, s, binding.name))
    return s.bindings.filter((b) => b.object === binding.object).length > 1 ? title + " · " + names(binding.name) : title
  }
  const bindings = s.bindings.map((b) => choice(b.name, recordName(b)))
  if (group === "bindings") {
    const b = s.bindings[position]
    f.field("name", "Binding", b?.name)
    f.select("object", "Object", objectNames, b?.object)
    f.select(
      "mode",
      "Mode",
      [choice("pin", "Must already exist"), choice("produce", "Created by this action"), choice("consume", "Used up by this action")],
      b?.mode,
    )
    return editRow((v) => ({ name: v.name, object: v.object, mode: v.mode }))
  }
  if (group === "inputs") return parameterRow(s.inputs)
  if (group === "commands") return editRow(commandFields(f, s.commands[position]))
  if (group === "timers") {
    const t = s.timers[position]
    f.field("id", "Timer", t?.id)
    f.field("after", "Delay", t?.after ?? "PT1H")
    f.select(
      "action",
      "Run",
      d.declarations.filter((x) => x.kind === "action").map((x) => choice(x.id, declarationName(x))),
      t?.action,
    )
    return editRow((v) => ({ id: v.id, after: v.after, action: v.action }))
  }
  if (group === "guards") {
    const g = s.guards[position]
    const codes = d.declarations.filter((x) => x.kind === "refusal")
    f.select(
      "refusal",
      "Refusal",
      [...codes.map((x) => choice(x.id, declarationName(x))), choice(newRefusal, "Write a new message")],
      g?.refusal ?? newRefusal,
    )
    f.field("message", "New message")
    const condition = expressionField(f, "condition", "Refuse when", scope, g?.expression as Expression, {
      kind: "bool",
    })
    const payload = codes.flatMap((c) =>
      decodeStrict(refusal, c.spec).payload.map((p) => ({
        code: c.id,
        name: p.name,
        read: expressionField(
          f,
          c.id + "." + p.name,
          c.id + " · " + p.name,
          scope,
          g?.payload[p.name] as Expression,
          p.type,
        ),
      })),
    )
    const prepare = (v: Values) => ({
      expression: condition(v),
      refusal: v.refusal === newRefusal ? addRefusal(d, v.message ?? "") : v.refusal,
      payload: Object.fromEntries(payload.filter((p) => p.code === v.refusal).map((p) => [p.name, p.read(v)])),
    })
    tryIt((v) => {
      update(prepare(v))
    })
    return editRow(prepare)
  }
  if (group === "transfers") {
    const t = s.transfers[position]
    f.select(
      "ledger",
      "Ledger",
      d.declarations.filter((x) => x.kind === "ledger").map((x) => choice(x.id)),
      t?.ledger,
    )
    f.select("from", "From", bindings, t?.from)
    f.select("to", "To", bindings, t?.to)
    const amount = expressionField(f, "amount", "Amount", scope, t?.amount as Expression)
    return editRow((v) => ({ ledger: v.ledger, from: v.from, to: v.to, amount: amount(v) }))
  }
  const row = s[group][position]
  const targets = s.bindings.flatMap((b) => {
    const o = bound(d, s, b.name)
    return (
      group === "writes"
        ? o.fields
        : group === "links"
          ? o.links.filter((l) => ["one", "optional"].includes(l.cardinality))
          : o.ownedRows
    ).map((field) => choice(b.name + "." + field.name, recordName(b) + " · " + fieldName(o, field.name, "").label))
  })
  f.select(
    "target",
    "Target",
    targets,
    row ? row.binding + "." + ("collection" in row ? row.collection : row.property) : undefined,
  )
  const target = (v: Values) => {
    const [binding, property] = fieldValue(v, "target").split(".")
    return { binding, property }
  }
  if (group === "links") {
    const link = s.links[position]
    f.select(
      "binding",
      "Link to",
      [...bindings, choice("@id", "Record ID expression")],
      link ? ("target" in link ? link.target : "@id") : undefined,
    )
    const value = expressionField(
      f,
      "linkValue",
      "Record ID",
      scope,
      link && "expression" in link ? (link.expression as Expression) : undefined,
      { kind: "text", maxBytes: 256 },
    )
    return editRow((v) => ({
      ...target(v),
      ...(v.binding === "@id" ? { expression: value(v) } : { target: v.binding }),
    }))
  }
  if (group === "ownedRows") {
    f.field("input", "Row input", s.ownedRows[position]?.input)
    return editRow((v) => ({ binding: target(v).binding, collection: target(v).property, input: v.input }))
  }
  const types = Object.fromEntries(
    s.bindings.flatMap((b) => bound(d, s, b.name).fields.map((field) => [b.name + "." + field.name, field.type])),
  )
  const value = expressionField(
    f,
    "value",
    "Value",
    scope,
    s.writes[position]?.expression as Expression,
    undefined,
    types,
  )
  editRow((v) => ({ ...target(v), expression: value(v) }))
}
