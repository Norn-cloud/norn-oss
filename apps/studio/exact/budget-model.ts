import * as Schema from "effect/Schema"
import type { GeneratedAction, GeneratedObject } from "./generated-model.ts"

const Name = Schema.String.check(Schema.isPattern(/^[a-z][a-z0-9_]{0,63}\.[A-Za-z][A-Za-z0-9_]{0,63}$/))
const Field = Schema.String.check(Schema.isPattern(/^[a-z][a-z0-9_]{0,63}$/))
const Label = Schema.String.check(Schema.isMinLength(1), Schema.isMaxLength(120))
const Text = Schema.Union([Label, Schema.Record(Schema.String.check(Schema.isPattern(/^[a-z]{2,3}(-[A-Za-z0-9]{2,8})*$/)), Label)])

const steps = ["set", "lock", "unlock", "send", "approve", "giveBack", "note"] as const
export type BudgetStep = typeof steps[number]

export const BudgetSpecSchema = Schema.Struct({
  id: Schema.String.check(Schema.isPattern(/^[a-z][a-z0-9-]{0,37}$/)),
  label: Text,
  lines: Schema.Struct({ object: Name, line: Field, label: Field, label_ar: Schema.optionalKey(Field), position: Field, income: Field, month: Field, currency: Field, budget: Field, closed: Field, actual: Field }),
  versions: Schema.Struct({ object: Name, name: Field, name_ar: Schema.optionalKey(Field), position: Field, stage: Field, locked: Field, by: Field, at: Field, revision: Schema.optionalKey(Field) }),
  assumptions: Schema.Struct({ object: Name, version: Field, line: Field, currency: Field, base: Field, change: Field, low: Field, high: Field, forecast: Field }),
  notes: Schema.Struct({ object: Name, version: Field, text: Field, by: Field, at: Field }),
  actions: Schema.Struct({ set: Name, lock: Name, unlock: Name, send: Name, approve: Name, giveBack: Name, note: Name }),
})
const judging: readonly BudgetStep[] = ["send", "approve", "giveBack"]
export const namesRevision = (versions: { revision?: string }, step: BudgetStep) => versions.revision !== undefined && judging.includes(step)
export type BudgetSpec = typeof BudgetSpecSchema.Type
export type GeneratedBudget = Omit<BudgetSpec, "label"> & { label: string; domain: string; can: BudgetStep[]; workers: string[]; pins: { version: string; assumption: string; note: string } }

const shapes = {
  lines: { line: "text", label: "text", position: "int", income: "bool", month: "date", currency: "currency", budget: "decimal", closed: "bool", actual: "decimal" },
  versions: { name: "text", position: "int", stage: "text|enum", locked: "bool", by: "text", at: "instant" },
  assumptions: { version: "text", line: "text", currency: "currency", base: "decimal", change: "int", low: "int", high: "int", forecast: "decimal" },
  notes: { version: "text", text: "text", by: "text", at: "instant" },
} as const

export function projectBudget(spec: BudgetSpec, objects: ReadonlyMap<string, GeneratedObject>, actions: readonly GeneratedAction[], label: string): GeneratedBudget {
  const broken = (part: string) => Error("The plan " + spec.id + " needs " + part)
  for (const [part, shape] of Object.entries(shapes)) {
    const named: Readonly<Record<string, string>> = spec[part as keyof typeof shapes]
    for (const [key, kind] of Object.entries(shape)) {
      const field = objects.get(named.object!)?.fields.find(item => item.key === named[key])
      if (!field || field.marking || !kind.split("|").includes(field.type.kind)) throw broken(part + "." + key + " as " + kind.replace("|", " or "))
    }
  }
  const { revision } = spec.versions, counted = revision === undefined ? undefined : objects.get(spec.versions.object)?.fields.find(item => item.key === revision)
  if (revision !== undefined && (!counted || counted.marking || counted.type.kind !== "int")) throw broken("versions.revision as int")
  for (const [part, key] of [["lines", spec.lines.label_ar], ["versions", spec.versions.name_ar]] as const) {
    const field = objects.get(spec[part].object)?.fields.find(item => item.key === key)
    if (key !== undefined && (!field || field.marking || (field.type.kind === "option" ? field.type.inner : field.type).kind !== "text")) throw broken(part + " in Arabic as text")
  }
  let assumption = "", version = "", note = ""
  for (const step of steps) {
    const action = actions.find(item => item.id === spec.actions[step])
    const pins = action?.bindings.filter(binding => binding.mode === "pin") ?? []
    const plan = pins.find(binding => binding.objectType === spec.versions.object), row = pins.find(binding => binding.objectType === spec.assumptions.object)
    const wanted = step === "set" ? [spec.assumptions.change, spec.assumptions.forecast] : step === "note" ? [spec.notes.text] : namesRevision(spec.versions, step) ? ["previous"] : []
    if (!action || !plan || pins.length !== (step === "set" ? 2 : 1) || (step === "set" && !row) || action.input.map(input => input.key).sort().join() !== [...wanted].sort().join() ||
      (version && plan.name !== version)) throw broken("an action for " + step)
    version = plan.name
    if (row) assumption = row.name
    const made = action.bindings.filter(binding => binding.mode === "produce")
    if (made.length !== (step === "note" ? 1 : 0)) throw broken("an action for " + step)
    if (step === "note") note = made[0]!.name
  }
  return { ...spec, label, domain: spec.lines.object.split(".")[0]!, can: [...steps], workers: [], pins: { version, assumption, note } }
}

export const readableBudgets = (budgets: readonly GeneratedBudget[], reads: ReadonlySet<string>, actions: readonly GeneratedAction[]) =>
  budgets.filter(budget => [budget.lines, budget.versions, budget.assumptions, budget.notes].every(part => reads.has(part.object)))
    .map(budget => ({ ...budget, can: steps.filter(step => actions.some(action => action.id === budget.actions[step])),
      workers: actions.find(action => action.id === budget.actions.approve)?.apart.filter(place => place.binding === budget.pins.version).map(place => place.property) ?? [] }))
