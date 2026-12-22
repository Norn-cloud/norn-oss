import type { AppRule } from "../exact/blueprint.ts"
import { typedSource } from "./studio-compile.ts"
import { entry, fieldValue, stableKey, type Active, type Form, type Values } from "./studio-form.ts"
import { amountActions, amountOperators, checkTemplateRules, templateCondition } from "./studio-template-limits.ts"
import { checkTemplateExamples } from "./studio-template-examples.ts"

export function templateRules(f: Form, {app,dir}: Active) {
  const { rules } = app.model
  const actions = amountActions(app)
  const key = f.list("Rules", "Set an amount limit on a native action. The rules also apply to direct requests and imports.",
    "Amount rules", [...rules.map(rule => entry(rule.key,rule.label,templateCondition(app,rule))), entry("+","+ Add rule")])
  const existing = rules.find(rule => rule.key === key)
  f.heading(existing ? "Edit amount rule" : "New amount rule", app.kind === "cash-count"
    ? "Choose an opening float in the till currency. Count submissions stay blind and are always recorded at the observed amount."
    : "Compare the amount in the transaction currency. Existing evidence and independent review requirements still apply.")
  f.select("on","Check on",actions.map(({id,label}) => ({id,label})),existing?.on)
  f.select("operator","Amount must be",amountOperators,existing?.operator ?? "le")
  f.field("value","Amount",existing?.value,[],"Use up to two decimal places. For example, 1500.50.")
  f.field("label","Refusal message",existing?.label,[],"Tell the person how to resolve the refusal.")
  if (!existing) f.field("key","Stable key","",[],"Optional. Use lowercase letters, digits and underscores.")
  function prepare(v: Values) {
    const limit: AppRule = {
      key: existing?.key ?? (fieldValue(v,"key") || stableKey(fieldValue(v,"label"))),
      label: fieldValue(v,"label"), field: "amount", on: fieldValue(v,"on"), operator: v.operator as AppRule["operator"], value: fieldValue(v,"value"),
    }
    if (existing) rules[rules.indexOf(existing)] = limit
    else rules.push(limit)
    checkTemplateRules(app)
    return limit
  }
  f.action("save",existing ? "Save rule" : "Add rule", v => ({ item: prepare(v).key }))
  f.action("check","Test examples",v => {
    const limit = prepare({...v,label:fieldValue(v,"label") || "Test rule",key:existing?.key ?? (fieldValue(v,"key") || "rule_example")})
    const lines = checkTemplateExamples(app,limit,typedSource(dir,app))
    return {readOnly:true,lines,message:"The native action accepted one amount and refused the other."}
  },"quiet")
  if (!existing) return
  f.reorder(rules,existing,"Rule")
  f.action("remove","Remove rule",() => {
    rules.splice(rules.indexOf(existing),1)
    return {item:"",message:"Removed the amount limit from this draft. The template checks still apply."}
  },"danger")
}
