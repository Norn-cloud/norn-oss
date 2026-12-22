import * as Schema from "effect/Schema"
import type { GeneratedAction, GeneratedObject } from "./generated-model.ts"

const Name = Schema.String.check(Schema.isPattern(/^[a-z][a-z0-9_]{0,63}\.[A-Za-z][A-Za-z0-9_]{0,63}$/))
const Label = Schema.String.check(Schema.isMinLength(1), Schema.isMaxLength(120))
const Text = Schema.Union([Label, Schema.Record(Schema.String.check(Schema.isPattern(/^[a-z]{2,3}(-[A-Za-z0-9]{2,8})*$/)), Label)])

const steps = ["start", "add", "change", "discount", "ask", "withdraw", "hold", "resume", "pay", "giveBack"] as const
export type CounterStep = typeof steps[number]
export const counterParts = ["sale", "held", "returns", "today", "stock"] as const
export type CounterPart = typeof counterParts[number]

export const CounterSpecSchema = Schema.Struct({
  id: Schema.String.check(Schema.isPattern(/^[a-z][a-z0-9]{0,23}$/)),
  labels: Schema.Struct({ sale: Text, held: Text, returns: Text, today: Text, stock: Schema.optionalKey(Text) }),
  store: Name, member: Name, item: Name, shelf: Name, sale: Name, line: Name,
  actions: Schema.Struct({ start: Name, add: Name, change: Name, discount: Name, ask: Name, withdraw: Name, hold: Name, resume: Name, pay: Name, giveBack: Name }),
})
export type CounterSpec = typeof CounterSpecSchema.Type
export type GeneratedCounter = Omit<CounterSpec, "labels"> & { labels: Record<Exclude<CounterPart, "stock">, string> & { stock?: string }; domain: string; can: CounterStep[]; scale: number }

const shapes = {
  store: { code: "text", name: "text", name_ar: "text", currency: "currency", discount_limit: "int" },
  member: { principal: "text", name: "text", store_code: "text", active: "bool" },
  item: { code: "text", barcode: "text", name: "text", name_ar: "text", category: "text", category_ar: "text", look: "text", price: "decimal", currency: "currency", active: "bool" },
  shelf: { store_code: "text", store_name: "text", item_code: "text", place: "text", units: "int" },
  sale: { sale_ref: "text", stage: "enum", store_code: "text", seller: "text", currency: "currency", units: "int", subtotal: "decimal", discount: "int", discount_amount: "decimal", total: "decimal",
    asked_discount: "int", asked_reason: "text", approval: "enum", discount_limit: "int", method: "enum", received: "decimal", change: "decimal", refunded: "decimal", opened_at: "instant", paid_at: "option" },
  line: { line_ref: "text", sale_ref: "text", item_code: "text", item_name: "text", item_name_ar: "text", price: "decimal", quantity: "int", amount: "decimal", returned: "int" },
} as const
const pins = { start: "member,sale,store", add: "item,line,sale,shelf", change: "line,sale,shelf", discount: "sale", ask: "sale", withdraw: "sale", hold: "sale", resume: "member,sale", pay: "sale", giveBack: "line,member,returned,sale,shelf" } as const
const inputs = { start: "sale_ref", add: "line_ref,quantity", change: "quantity", discount: "percent", ask: "percent,reason", withdraw: "", hold: "", resume: "", pay: "method,received", giveBack: "quantity,reason,return_ref" } as const

export const counterPage = (id: string, part: CounterPart) => part === "sale" ? id : id + "-" + part
export const partsOf = (counter: GeneratedCounter) => counterParts.flatMap(part => counter.labels[part] === undefined ? [] : [{ id: counterPage(counter.id, part), part, label: counter.labels[part] }])
export function counterOf(items: readonly GeneratedCounter[], page: string) {
  for (const counter of items) for (const { id, part } of partsOf(counter)) if (id === page) return { counter, part }
  return null
}

const dict = (value: unknown): value is Record<string, unknown> => !!value && typeof value === "object" && !Array.isArray(value)

function ruleText(rule: unknown): string {
  const body = dict(rule) && dict(rule.program) && dict(rule.program.body) ? rule.program.body : {}, lets = Array.isArray(body.lets) ? body.lets : []
  const at = (id: unknown): string => {
    const found: unknown = lets.find(item => dict(item) && item.id === id), op = dict(found) && dict(found.op) ? found.op : {}
    if (op.kind === "read" && dict(op.path) && op.path.alias === "self") return String(op.path.property)
    if (op.kind === "const" && dict(op.value)) return String(op.value.value)
    if (op.kind === "div") return "(" + at(op.num) + " / " + at(op.den) + " " + String(op.rounding) + " " + String(op.scale) + ")"
    if (op.kind === "bin" && ["add", "mul", "eq"].includes(String(op.fun))) return "(" + [at(op.lhs), at(op.rhs)].sort().join(" " + String(op.fun) + " ") + ")"
    return "?"
  }
  return at(body.result)
}

export const ruleTexts = (objectType: Record<string, unknown>): ReadonlySet<string> =>
  new Set((Array.isArray(objectType.invariants) ? objectType.invariants : []).flatMap(item => dict(item) ? [ruleText(item.rule)] : []))

const sumRules = (scale: number) => [`(((discount mul subtotal) / 100 half_even ${scale}) eq discount_amount)`, "((discount_amount add total) eq subtotal)"]

function scaleOf(sale: ReadonlySet<string>, line: ReadonlySet<string>) {
  if (!line.has("((price mul quantity) eq amount)")) return -1
  return [0, 2, 3].find(scale => sumRules(scale).every(rule => sale.has(rule))) ?? -1
}

export function projectCounter(spec: CounterSpec, objects: ReadonlyMap<string, GeneratedObject>, actions: readonly GeneratedAction[], rules: (type: string) => ReadonlySet<string>, label: (part: CounterPart) => string): GeneratedCounter {
  const broken = (part: string) => Error("The counter " + spec.id + " needs " + part)
  for (const [part, shape] of Object.entries(shapes)) for (const [key, kind] of Object.entries(shape)) {
    const field = objects.get(spec[part as keyof typeof shapes])?.fields.find(item => item.key === key)
    if (!field || field.type.kind !== kind || field.marking) throw broken(part + "." + key + " as " + kind)
  }
  for (const step of steps) {
    const action = actions.find(item => item.id === spec.actions[step])
    if (!action || action.bindings.map(binding => binding.name).sort().join() !== pins[step] || action.input.map(input => input.key).sort().join() !== inputs[step]) throw broken("an action for " + step)
  }
  return { ...spec, labels: { sale: label("sale"), held: label("held"), returns: label("returns"), today: label("today"), ...spec.labels.stock === undefined ? {} : { stock: label("stock") } }, domain: spec.sale.split(".")[0]!, can: [...steps], scale: scaleOf(rules(spec.sale), rules(spec.line)) }
}

export const readableCounters = (items: readonly GeneratedCounter[], reads: (type: string) => boolean, actions: readonly GeneratedAction[]) =>
  items.filter(item => [item.store, item.member, item.item, item.shelf, item.sale, item.line].every(reads) && actions.some(action => action.id === item.actions.start))
    .map(item => ({ ...item, can: steps.filter(step => actions.some(action => action.id === item.actions[step])) }))
