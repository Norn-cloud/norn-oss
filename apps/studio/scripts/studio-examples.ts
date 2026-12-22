import { enforcedRules, holdsForRecord, matchesRecord, namesPerson } from "../exact/record-model.ts"
import { isTyped, typedSamples } from "../exact/record-fields.ts"
import type { AppDesign, AppField, AppRule, AppStep, Comparison } from "../exact/blueprint.ts"

type SampleValue = string | number | boolean
type Values = Record<string,SampleValue>
type Condition = boolean | undefined
const given = (field: AppField,values: Record<string,unknown>) => values[field.key]
const against = (rule: AppRule) => !rule.kind || rule.kind === "condition" ? [rule,...rule.conditions ?? []] : []
const all = (values: Condition[]) => values.includes(false) ? false : values.includes(undefined) ? undefined : true
const any = (values: Condition[]) => values.includes(true) ? true : values.includes(undefined) ? undefined : false

function domain(field: AppField, checks: Comparison[]): SampleValue[] {
  const values = new Set(checks.filter(c => c.field === field.key && c.operator !== "present" && !c.other).map(c => c.value))
  const paired = checks.some(c => c.other && (c.field === field.key || c.value === field.key))
  if (field.kind === "bool") return [false,true]
  if (field.kind === "int") {
    const candidates = new Set<number>()
    for (const text of values) {
      const n = Number(text)
      candidates.add(n)
      candidates.add(n-1)
      candidates.add(n+1)
    }
    for (const n of [1,0,-1]) candidates.add(n)
    return [...candidates].filter(n => Math.abs(n) <= 1_000_000_000)
  }
  if (field.kind === "date") {
    let day = Date.UTC(2026,0,15)
    while (values.has(new Date(day).toISOString().slice(0,10))) day += 86_400_000
    return [...values,new Date(day).toISOString().slice(0,10),...(paired ? [new Date(day + 86_400_000).toISOString().slice(0,10)] : [])]
  }
  if (isTyped(field)) return typedSamples(field,[...values])
  let sample = "Sample"
  let suffix = 1
  while (values.has(sample)) sample = "Sample " + suffix++
  return [sample,...(paired ? [sample + " B"] : []),...values,...(field.required ? [] : [""])]
}

export type ExampleGoal = { selectedWhen?: "match" | "miss" }

export function sampleValues(app: AppDesign, actions: string[], selected?: AppRule, refuse = false, goal: ExampleGoal = {}, people: Readonly<Record<string,string>> = {}) {
  const fields = app.model.fields
  const rules = enforcedRules(app.model).filter(r => r.on === "all" || actions.includes(r.on))
  if (selected && (selected.on === "all" || actions.includes(selected.on)) && !rules.some(rule => rule.key === selected.key)) rules.push(selected)
  const required = app.model.steps.filter(s => actions.includes(s.key)).flatMap(s => s.when ?? [])
  const comparisons = [...required,...rules.flatMap(rule => [...against(rule),...rule.when ?? []])]
  const values: Values = Object.create(null)
  const known = (test: Comparison) => Object.hasOwn(values,test.field) && (!test.other || Object.hasOwn(values,test.value))
  const accepts = (test: Comparison) => known(test) ? matchesRecord(fields,values,test,given) : undefined
  const meets = (test: Comparison) => known(test) ? holdsForRecord(fields,values,test,given) : undefined
  function possible() {
    if (required.some(test => accepts(test) === false)) return false
    const applicability = selected?.when?.map(accepts) ?? []
    const applies = all(applicability)
    if (goal.selectedWhen === "match" && applies === false) return false
    if (goal.selectedWhen === "miss" && applies === true) return false
    for (const rule of rules) {
      const tests = against(rule)
      if (!tests.length) continue
      const enabled = all((rule.when ?? []).map(accepts))
      if (enabled !== true) continue
      const ok = (rule.combine === "any" ? any : all)(tests.map(meets))
      if (ok !== undefined && ok === (refuse && selected?.key === rule.key)) return false
    }
    return true
  }
  const inputs = fields.map(field => ({
    field,candidates:people[field.key] === undefined ? domain(field,comparisons) : [people[field.key]!],priority:comparisons.filter(c => c.field === field.key || (c.other && c.value === field.key)).length,
  })).sort((a,b) => b.priority - a.priority)
  let budget = 8192
  function choose(i: number): boolean {
    const input = inputs[i]
    if (!input) return true
    for (const candidate of input.candidates) {
      if (--budget < 0) throw Error("The example search reached its 8,192 candidate-assignment limit across " + fields.length + " fields. Add a direct example in Scenarios or simplify overlapping conditions.")
      values[input.field.key] = candidate
      if (possible() && choose(i+1)) return true
    }
    delete values[input.field.key]
    return false
  }
  if (!choose(0)) {
    if (goal.selectedWhen === "miss") throw Error("No bounded example made this rule's prerequisites false while keeping the route valid. A step condition or another rule may require them; add a contrasting case in Scenarios.")
    if (goal.selectedWhen === "match") throw Error("No bounded example satisfied this rule's prerequisites and route conditions together. Review overlapping conditions or add an example in Scenarios.")
    throw Error(refuse ? "No bounded example isolated this refusal while other rules and route conditions passed. Check for a stricter rule on the same path or add a case in Scenarios." :
      "No bounded example satisfied this rule and route. Check its all/any conditions and prerequisites, or add values in Scenarios.")
  }
  return Object.fromEntries(fields.map(f => [f.key,String(values[f.key])]))
}

export function pathTo(app: AppDesign, target?: AppStep): AppStep[] {
  const queue: { stage:string; steps:AppStep[] }[] = [{stage:app.model.initial,steps:[]}]
  const visited = new Set([app.model.initial])
  let longest: AppStep[] = []
  for (const item of queue) {
    if (target && item.stage === target.from) return [...item.steps,target]
    const branches = app.model.steps.filter(step => step.from === item.stage)
    if (!target && !branches.length) return item.steps
    for (const step of branches) {
      if (visited.has(step.to)) continue
      visited.add(step.to)
      const steps = [...item.steps,step]
      if (steps.length > longest.length) longest = steps
      queue.push({stage:step.to,steps})
    }
  }
  if (target) throw Error("Connect " + target.label + " to the initial stage before testing.")
  return longest
}

export const namedPeople = (app: AppDesign, actions: string[]) => [...new Set(enforcedRules(app.model).filter(rule => namesPerson(rule) && (rule.on === "all" || actions.includes(rule.on))).map(rule => rule.field))]

export function exclusions(app: AppDesign, action: string, inputs: Record<string,string>, author: string, editor: string, people: readonly string[] = []) {
  const values = Object.fromEntries(app.model.fields.map(field => [field.key,
    field.kind === "int" ? Number(inputs[field.key]) : field.kind === "bool" ? inputs[field.key] === "true" : inputs[field.key]]))
  const denied = new Set<string>()
  if (app.model.steps.some(s => s.key === action && s.independent)) {
    denied.add(author)
    denied.add(editor)
  }
  for (const rule of enforcedRules(app.model)) {
    if ((rule.on !== action && !(rule.on === "all" && namesPerson(rule))) || rule.when?.some(c => !matchesRecord(app.model.fields,values,c,given))) continue
    if (namesPerson(rule)) {
      for (const person of people) if (("user:" + person === values[rule.field]) === (rule.kind === "different_person")) denied.add(person)
      continue
    }
    if (rule.kind === "different_creator" || rule.kind === "different_both") denied.add(author)
    if (rule.kind === "different_updater" || rule.kind === "different_both") denied.add(editor)
  }
  return denied
}
