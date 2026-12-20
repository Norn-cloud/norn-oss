import type { AppField, AppRule, Comparison } from "../exact/blueprint.ts"
import { checkExamples } from "./studio-counterexample.ts"
import type { Pick } from "../exact/studio-view.ts"
import { choice, entry, fieldValue, keyFor, option, type Active, type Form, type Values } from "./studio-form.ts"

const operators = [
  choice("present","Has a value"),choice("eq","Equals"),choice("ne","Differs from"),
  choice("gt","Above"),choice("ge","At least"),choice("lt","Below"),choice("le","At most"),
]
const kinds = [
  choice("condition","Check fields"),choice("different_creator","Exclude creator"),
  choice("different_updater","Exclude last editor"),choice("different_both","Exclude both"),
]
const label = (options: Pick[], key: string) => options.find(o => o.id === key)?.label ?? key
const comparison = (v: Values, prefix = ""): Comparison => {
  const operator = fieldValue(v,prefix + "operator") as Comparison["operator"]
  return {field:fieldValue(v,prefix + "field"),operator,value:operator === "present" ? "" : fieldValue(v,prefix + "value")}
}
function inputs(f: Form, fields: AppField[], prefix: string, title: string, target?: Comparison) {
  const choices = fields.map(option)
  if (prefix) choices.push(choice("","Remove"))
  f.select(prefix + "field",title || "Field",choices,target?.field || (prefix ? "" : fields[0]!.key))
  f.select(prefix + "operator",title ? title + " operator" : "Must satisfy",operators,target?.operator)
  f.field(prefix + "value",title ? title + " value" : "Comparison value",target?.value)
}

export function additional(f: Form, fields: AppField[], group: "condition" | "when", items: Comparison[] = []) {
  const count = group === "condition" ? 7 : 6
  const prefixes = Array.from({length:count},(_,i) => group + (i+1) + "_")
  prefixes.forEach((prefix,i) => inputs(f,fields,prefix,(group === "condition" ? "Condition " : "Only when ") + (i+1),items[i]))
  return (v: Values) => prefixes.filter(p => v[p+"field"]).map(p => comparison(v,p))
}

export function modelRules(f: Form, {app}: Active) {
  const {fields,rules,steps} = app.model
  const actions = [choice("all","Every change"),choice("create","Create"),choice("edit","Edit"),...steps.map(option)]
  const describe = (r: AppRule) => {
    const basis = r.kind && r.kind !== "condition" ? label(kinds,r.kind) :
      [label(fields.map(option),r.field),label(operators,r.operator).toLowerCase(),r.value].filter(Boolean).join(" ")
    return basis + (r.conditions?.length ? " +" + r.conditions.length : "") + (r.when?.length ? " · Conditional" : "")
  }
  const key = f.list("Rules","Choose the words in the sentence or change the fields below it. Each rule also applies to imports and direct actions.","Rules",[
    ...rules.map(r => entry(r.key,r.label,describe(r),label(actions,r.on))),
    entry("+","+ Add rule"),
  ])
  const rule = rules.find(r => r.key === key)
  f.heading(rule ? "Edit rule" : "New rule",rule ? "Rule key · " + rule.key : "")
  f.select("kind","Requirement",kinds,rule?.kind)
  f.select("on","Check on",actions,rule?.on)
  inputs(f,fields,"","",rule)
  f.select("combine","How to combine",[choice("all","All conditions"),choice("any","Any condition")],rule?.combine)
  const conditions = additional(f,fields,"condition",rule?.conditions)
  const when = additional(f,fields,"when",rule?.when)
  f.field("label","Refusal message",rule?.label,[],"Tell people what to change or who can help.")
  if (!rule) f.field("key","Stable key","",[],"Optional. Use lowercase letters, digits and underscores.")
  function prepare(v: Values) {
    const kind = fieldValue(v,"kind") as NonNullable<AppRule["kind"]>
    const guard = when(v)
    const extra = conditions(v)
    const on = fieldValue(v,"on")
    if (kind !== "condition" && ["all","create"].includes(on))
      throw Error("Choose Edit or a workflow action for an independent review.")
    const next: AppRule = {
      key:rule?.key ?? (fieldValue(v,"key") || keyFor(fieldValue(v,"label"))),label:fieldValue(v,"label"),on,
      ...(guard.length ? {when:guard} : {}),
      ...(kind === "condition" ? {
        ...comparison(v),...(extra.length ? {conditions:extra,combine:fieldValue(v,"combine") as "all" | "any"} : {}),
      } : {kind,field:"",operator:"present",value:""}),
    }
    if (rule) rules[rules.indexOf(rule)] = next
    else rules.push(next)
    return next
  }
  f.action("save",rule ? "Save rule" : "Add rule",v => ({item:prepare(v).key}))
  f.action("check","Test examples",v => {
    const next = prepare({...v,label:fieldValue(v,"label") || "Test rule",key:rule?.key ?? (fieldValue(v,"key") || "rule_example")})
    const lines = checkExamples(app,next)
    const separate = next.kind && next.kind !== "condition"
    const guarded = !!next.when?.length
    const message = separate
      ? guarded ? "The same person was refused when prerequisites matched. Compare the outcome without those prerequisites." : "Same person refused. A different person succeeded."
      : guarded ? "The examples cover the rule with matching and nonmatching prerequisites." : "Both examples matched the rule."
    return {readOnly:true,lines,message}
  },"quiet")
  if (!rule) return
  f.reorder(rules,rule,"Rule")
  f.action("remove","Remove rule",() => {
    rules.splice(rules.indexOf(rule),1)
    return {item:"",message:"Rule removed from this draft."}
  },"danger")
}
