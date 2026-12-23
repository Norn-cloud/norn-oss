import * as Schema from "effect/Schema"
import { faceKeys, kindWords } from "./identity.ts"
import type { GeneratedAction, GeneratedObject } from "./generated-model.ts"

const Name = Schema.String.check(Schema.isPattern(/^[a-z][a-z0-9_]{0,63}\.[A-Za-z][A-Za-z0-9_]{0,63}$/))
const Label = Schema.String.check(Schema.isMinLength(1), Schema.isMaxLength(120))
const Text = Schema.Union([Label, Schema.Record(Schema.String.check(Schema.isPattern(/^[a-z]{2,3}(-[A-Za-z0-9]{2,8})*$/)), Label)])

const steps = ["send", "publish", "giveBack"] as const
const setups = ["openWeek"] as const
export type SetupStep = typeof setups[number]
export type AssignStep = typeof steps[number] | SetupStep

export const AssignSpecSchema = Schema.Struct({
  id: Schema.String.check(Schema.isPattern(/^[a-z][a-z0-9-]{0,37}$/)),
  label: Text,
  site: Name, week: Name, person: Name, wish: Name, pay: Name,
  actions: Schema.Struct({ send: Name, publish: Name, giveBack: Name }),
})
export type AssignSpec = typeof AssignSpecSchema.Type
export type GeneratedAssign = Omit<AssignSpec, "label" | "actions"> & { actions: AssignSpec["actions"] & { [step in SetupStep]?: string }; label: string; domain: string; can: AssignStep[]; decides: string; workers: string[]; seesPay: boolean; faces: string[] }

const shapes = {
  site: { name: "text", calendar: "list", shifts: "list", skill_names: "list", rest: "int", night_shift: "int", weekend: "list", late_from: "int", night_more: "int", overtime_more: "int", most: "list", nights: "list", skills: "list", away: "list", offs: "list" },
  week: { monday: "date", first_day: "int", revision: "int", stage: "enum", places: "list", rides: "list", starts: "list", ends: "list", proposal: "list", published: "list", gaps: "list", gap_reason: "text", return_reason: "text", earliest: "list", latest: "list", sent_by: "text" },
  person: { number: "int", name: "text", name_ar: "text", contract: "int", most: "int", nights: "int" },
  wish: { number: "int", wish: "enum", weekday: "option", shift: "option", strength: "int", state: "enum" },
  pay: { number: "int", currency: "currency", hourly_minor: "int" },
} as const
const pins = { send: ["after", "before", "site", "week"], publish: ["after", "before", "site", "week"], giveBack: ["week"] } as const
const inputs = { send: ["cells", "earliest", "gap_reason", "gaps", "latest", "revision"], publish: ["revision"], giveBack: ["reason"] } as const
const setupShapes = {
  openWeek: { bindings: { site: "pin", week: "produce" }, inputs: ["code", "ends", "monday", "number", "places", "rides", "starts"] },
} as const satisfies Record<SetupStep, { bindings: Partial<Record<"site" | "week", "pin" | "produce">>; inputs: readonly string[] }>

function setupActions(spec: AssignSpec, actions: readonly GeneratedAction[]) {
  return Object.fromEntries(setups.flatMap(step => {
    const { bindings, inputs } = setupShapes[step], wanted = Object.entries(bindings).map(([name, mode]) => [name, mode, spec[name as "site" | "week"]].join(" ")).sort().join()
    const found = actions.filter(action => action.bindings.map(binding => [binding.name, binding.mode, binding.objectType].join(" ")).sort().join() === wanted && action.input.map(input => input.key).sort().join() === inputs.join())
    return found.length === 1 ? [[step, found[0]!.id]] : []
  })) as { [step in SetupStep]?: string }
}

export function projectAssign(spec: AssignSpec, objects: ReadonlyMap<string, GeneratedObject>, actions: readonly GeneratedAction[], label: string): GeneratedAssign {
  const broken = (part: string) => Error("The schedule " + spec.id + " needs " + part)
  for (const [part, shape] of Object.entries(shapes)) for (const [key, kind] of Object.entries(shape)) {
    const field = objects.get(spec[part as keyof typeof shapes])?.fields.find(item => item.key === key)
    if (!field || field.type.kind !== kind || !!field.marking !== (key === "hourly_minor")) throw broken(part + "." + key + " as " + kind)
  }
  for (const step of steps) {
    const action = actions.find(item => item.id === spec.actions[step])
    if (!action || action.bindings.some(binding => binding.mode !== "pin") || action.bindings.map(binding => binding.name).sort().join() !== pins[step].join() ||
      action.input.map(input => input.key).sort().join() !== inputs[step].join()) throw broken("an action for " + step)
  }
  const setup = setupActions(spec, actions)
  return { ...spec, actions: { ...spec.actions, ...setup }, label, domain: spec.week.split(".")[0]!, can: [...steps, ...setups.filter(step => setup[step])], decides: "", workers: [], seesPay: false, faces: faceKeys(objects.get(spec.person)!.fields, kindWords(spec.person).at(-1) ?? "") }
}

export const readableAssigns = (items: readonly GeneratedAssign[], reads: ReadonlySet<string>, actions: readonly GeneratedAction[], objects: readonly GeneratedObject[]) =>
  items.filter(item => [item.site, item.week, item.person, item.wish, item.pay].every(object => reads.has(object)))
    .map(item => ({ ...item, can: [...steps, ...setups].filter(step => actions.some(action => action.id === item.actions[step])), decides: actions.find(action => action.id === item.actions.publish)?.label ?? "",
      workers: actions.find(action => action.id === item.actions.publish)?.apart.filter(place => place.binding === "week").map(place => place.property) ?? [],
      seesPay: objects.find(object => object.type === item.pay)?.fields.some(field => field.key === "hourly_minor" && field.revealable === true) === true }))
