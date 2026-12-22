import type { AppDesign, AppRule, Comparison } from "../exact/blueprint.ts"
import { modelNamespace } from "../exact/blueprint.ts"
import type { DecisionRow } from "../exact/studio-view.ts"
import { conditionValue, enforcedRules, namesPerson, stageLabel } from "../exact/record-model.ts"

const code = (app: AppDesign, refusal: string) => modelNamespace(app)+"."+refusal

function comparison(app: AppDesign, check: Comparison): string {
  const field=app.model.fields.find(item=>item.key===check.field)
  if (!field) return "Unknown field"
  const operator={eq:"equals",ne:"does not equal",gt:"is above",ge:"is at least",lt:"is below",le:"is at most",present:"has a value"}[check.operator]
  return check.operator==="present"?field.label+" "+operator:field.label+" "+operator+" "+(field.kind==="bool"&&!check.other?check.value:conditionValue(app.model.fields,check))
}

function clause(app:AppDesign, checks:Comparison[]|undefined, combine:"all"|"any"="all") {
  return checks?.length?checks.map(check=>comparison(app,check)).join(combine==="any"?" or ":" and "):""
}

function ruleDescription(app:AppDesign, rule:AppRule) {
  if (rule.kind==="different_creator") return {when:clause(app,rule.when),requirement:"The acting person must not be the record creator"}
  if (rule.kind==="different_updater") return {when:clause(app,rule.when),requirement:"The acting person must not be the last editor"}
  if (rule.kind==="different_both") return {when:clause(app,rule.when),requirement:"The acting person must be neither the creator nor the last editor"}
  if (namesPerson(rule)) return {when:clause(app,rule.when),requirement:"The acting person must "+(rule.kind==="only_person"?"be":"not be")+" the person in "+(app.model.fields.find(field=>field.key===rule.field)?.label ?? rule.field)}
  const checks=[rule,...rule.conditions??[]]
  return {when:clause(app,rule.when),requirement:clause(app,checks,rule.combine)}
}

export function decisionRows(app:AppDesign, action:string):DecisionRow[] {
  const rows:DecisionRow[]=[]
  const step=app.model.steps.find(item=>item.key===action)
  const roles=action==="create"?app.model.roles.filter(role=>role.create):action==="edit"?app.model.roles.filter(role=>role.edit):app.model.roles.filter(role=>role.key===step?.role)
  const actionLabel=action==="create"?"Create":action==="edit"?"Edit":step?.label??action
  rows.push({id:"duty",action:actionLabel,scope:"Role",when:"",
    requirement:roles.length ? roles.map(role=>role.label).join(" or ") : "No role grants this action",
    reason:"No matching role",section:"access",item:"",code:"action.permission_denied"})
  if (action==="edit") rows.push({id:"edit-locked",action:actionLabel,scope:"Stage",when:"",requirement:"The record must be in "+stageLabel(app.model.initial),reason:"Only records in the starting stage can be edited",section:"workflow",item:"@",code:code(app,"edit_locked")})
  if (step) {
    rows.push({id:"wrong-stage",action:step.label,scope:"Stage",when:"",requirement:"The record must be in "+stageLabel(step.from),reason:"This action is unavailable from the current stage",section:"workflow",item:step.key,code:code(app,"wrong_stage")})
    if (step.independent) rows.push({id:"independent",action:step.label,scope:"Independent review",when:"",requirement:"The acting person must be neither the creator nor the last editor",reason:"A different person must review this record",section:"workflow",item:step.key,code:code(app,"independent_step")})
    if (step.when?.length) rows.push({id:"route",action:step.label,scope:"Route condition",when:"",requirement:clause(app,step.when),reason:"The route conditions are not met",section:"workflow",item:step.key,code:code(app,"route_condition")})
  }
  const required=(action==="create"||action==="edit")?app.model.fields.filter(field=>field.required&&["text","person","link"].includes(field.kind)):[]
  if (required.length) rows.push({id:"required",action:actionLabel,scope:"Required input",when:"",requirement:required.map(field=>field.label+(field.kind==="text"?" must contain text":" must have a value")).join(" and "),reason:"A required field is blank",section:"model",item:required[0]!.key,code:code(app,"missing_field")})
  for (const rule of enforcedRules(app.model).filter(item=>item.on==="all"||item.on===action)) {
    const description=ruleDescription(app,rule)
    rows.push({id:"rule/"+rule.key,action:actionLabel,scope:"Rule",when:description.when,requirement:description.requirement,reason:rule.label,section:"rules",item:rule.key,code:code(app,rule.key)})
  }
  return rows
}
