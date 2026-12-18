import type { AppDesign, AppField, AppRule, AppStep, Comparison, ScenarioAction } from "../exact/blueprint.ts"
import { modelNamespace } from "../exact/blueprint.ts"
import type { DecisionRow } from "../exact/studio-view.ts"
import { effectiveAssignments } from "./studio-project.ts"
import { pathTo, sampleValues } from "./studio-examples.ts"
import { sampleScenario } from "./studio-scenario.ts"
import { hash } from "./screen-admission.ts"
import { choice, entry, type Active, type Form, type Values } from "./studio-form.ts"
import { stageLabel } from "../exact/record-model.ts"
import type { TestDecision } from "./studio-decision-run.ts"

const code = (app: AppDesign, refusal: string) => modelNamespace(app.id)+"."+refusal

function comparison(app: AppDesign, check: Comparison): string {
  const field=app.model.fields.find(item=>item.key===check.field)
  if (!field) return "Unknown field"
  const operator={eq:"equals",ne:"does not equal",gt:"is above",ge:"is at least",lt:"is below",le:"is at most",present:"has a value"}[check.operator]
  return check.operator==="present"?field.label+" "+operator:field.label+" "+operator+" "+check.value
}

function clause(app:AppDesign, checks:Comparison[]|undefined, combine:"all"|"any"="all") {
  return checks?.length?checks.map(check=>comparison(app,check)).join(combine==="any"?" or ":" and "):""
}

function ruleDescription(app:AppDesign, rule:AppRule) {
  if (rule.kind==="different_creator") return {when:clause(app,rule.when),requirement:"The acting person must not be the record creator"}
  if (rule.kind==="different_updater") return {when:clause(app,rule.when),requirement:"The acting person must not be the last editor"}
  if (rule.kind==="different_both") return {when:clause(app,rule.when),requirement:"The acting person must be neither the creator nor the last editor"}
  const checks=[rule,...rule.conditions??[]]
  return {when:clause(app,rule.when),requirement:clause(app,checks,rule.combine)}
}

function decisionRows(app:AppDesign, action:string):DecisionRow[] {
  const rows:DecisionRow[]=[]
  const step=app.model.steps.find(item=>item.key===action)
  const roles=action==="create"?app.model.roles.filter(role=>role.create):action==="edit"?app.model.roles.filter(role=>role.edit):app.model.roles.filter(role=>role.key===step?.role)
  const actionLabel=action==="create"?"Create":action==="edit"?"Edit":step?.label??action
  rows.push({id:"duty",action:actionLabel,scope:"Duty",when:"",
    requirement:roles.length ? roles.map(role=>role.label).join(" or ") : "No duty grants this action",
    reason:"No matching duty",section:roles.length?"people":"roles",item:"+",code:"action.permission_denied"})
  if (action==="edit") rows.push({id:"edit-locked",action:actionLabel,scope:"Stage",when:"",requirement:"The record must be in "+stageLabel(app.model.initial),reason:"Only records in the starting stage can be edited",section:"workflow",item:"@",code:code(app,"edit_locked")})
  if (step) {
    rows.push({id:"wrong-stage",action:step.label,scope:"Stage",when:"",requirement:"The record must be in "+stageLabel(step.from),reason:"This action is unavailable from the current stage",section:"workflow",item:step.key,code:code(app,"wrong_stage")})
    if (step.independent) rows.push({id:"independent",action:step.label,scope:"Independent review",when:"",requirement:"The acting person must be neither the creator nor the last editor",reason:"A different person must review this record",section:"workflow",item:step.key,code:code(app,"independent_step")})
    if (step.when?.length) rows.push({id:"route",action:step.label,scope:"Route condition",when:"",requirement:clause(app,step.when),reason:"The route conditions are not met",section:"workflow",item:step.key,code:code(app,"route_condition")})
  }
  const required=(action==="create"||action==="edit")?app.model.fields.filter(field=>field.required&&field.kind==="text"):[]
  if (required.length) rows.push({id:"required",action:actionLabel,scope:"Required input",when:"",requirement:required.map(field=>field.label+" must contain text").join(" and "),reason:"A required field is blank",section:"model",item:required[0]!.key,code:code(app,"missing_field")})
  for (const rule of app.model.rules.filter(item=>item.on==="all"||item.on===action)) {
    const description=ruleDescription(app,rule)
    rows.push({id:"rule/"+rule.key,action:actionLabel,scope:"Rule",when:description.when,requirement:description.requirement,reason:rule.label,section:"rules",item:rule.key,code:code(app,rule.key)})
  }
  return rows
}

function defaults(app:AppDesign, action:string, path:AppStep[]) {
  const actions=["create",...(action==="edit"?["edit"]:[]),...path.map(step=>step.key)]
  try { return sampleValues(app,actions) }
  catch { return Object.fromEntries(app.model.fields.map(field=>[field.key,field.kind==="int"?"1":field.kind==="bool"?"true":field.kind==="date"?"2026-01-15":"Example"])) }
}

function peopleWithRoles(ctx:Active) {
  const assignments=effectiveAssignments(ctx.project)
  return ctx.people.map(person=>({id:person.id,name:person.name,roles:assignments.filter(item=>item.app===ctx.app.id&&item.user===person.id).map(item=>item.role)}))
}

function selectActor(f:Form, key:string, label:string, people:ReturnType<typeof peopleWithRoles>, defaultId:string) {
  f.select(key,label,people.map(person=>choice(person.id,person.name+" · "+person.id)),defaultId||people[0]?.id)
}

function defaultActor(people:ReturnType<typeof peopleWithRoles>, roles:string[], exclude="") {
  return people.find(person=>person.id!==exclude&&person.roles.some(role=>roles.includes(role)))?.id??people.find(person=>person.roles.some(role=>roles.includes(role)))?.id??""
}

export function decisions(f:Form, ctx:Active, run:TestDecision) {
  const {app}=ctx
  const actions=[entry("create","Create"),entry("edit","Edit"),...app.model.steps.map(step=>entry(step.key,step.label,step.from+" → "+step.to))]
  const saved=app.examples?.find(test=>"case/"+test.key===f.panel.item)
  if (f.panel.item.startsWith("case/")&&!saved) throw Error("This case is no longer in the draft. Open Scenarios and select a saved test.")
  if (saved) actions.push(entry("case/"+saved.key,saved.label))
  const selected=f.list("Decision table","Choose an action to see which duties, workflow conditions and rules apply. Try it with a sample record.","Action",actions,"create")
  const action=saved?.steps.at(-1)?.action ?? selected
  if (saved&&!actions.some(item=>item.id===action)) return f.heading("Action removed","Choose an action above or open Scenarios to review the saved steps.")
  const step=app.model.steps.find(item=>item.key===action)
  let fullPath:AppStep[]=[]
  let pathError=""
  if (step) try { fullPath=pathTo(app,step) } catch(error) { pathError=error instanceof Error?error.message:"Connect this action to the starting stage." }
  const earlier=step?fullPath.slice(0,-1):[]
  f.panel.decisions=decisionRows(app,action)
  f.heading("Test inputs","Try “"+(step?.label ?? (action==="edit"?"Edit":"Create"))+"” on a separate sample record.")
  if (pathError) f.note(pathError,"Connect this action to the starting stage before testing it.")
  const people=peopleWithRoles(ctx)
  if (!people.length) return f.note("Enroll a workspace person before running a what-if test.")
  if (step&&pathError) return f.note("The decision table is available. The native action cannot be tested until its route is connected.")
  let example:ScenarioAction[]=[]
  try { example=sampleScenario(app,people.map(({id,roles})=>({id,roles})),step) } catch {}
  const generated=new Map(example.map(item=>[item.action,item.user]))
  const values=defaults(app,action,fullPath)
  if (action==="create") selectActor(f,"user","Act as",people,generated.get("create")??defaultActor(people,app.model.roles.filter(role=>role.create).map(role=>role.key)))
  else {
    selectActor(f,"actor0","Created by",people,generated.get("create")??defaultActor(people,app.model.roles.filter(role=>role.create).map(role=>role.key)))
    if (action==="edit") selectActor(f,"user","Act as · Edit",people,generated.get("edit")??defaultActor(people,app.model.roles.filter(role=>role.edit).map(role=>role.key),generated.get("create")??""))
    else {
      for (const [index,prior] of earlier.entries()) selectActor(f,"actor"+(index+1),"Act as · "+prior.label,people,generated.get(prior.key)??defaultActor(people,[prior.role]))
      selectActor(f,"user","Act as · "+(step?.label??"Action"),people,generated.get(action)??defaultActor(people,step?[step.role]:[],generated.get(earlier.at(-1)?.key??"create")??""))
    }
  }
  function sample(field:AppField,prefix:string,label:string) {
    if (field.kind==="bool") f.select(prefix+field.key,label,[choice("true","Yes"),choice("false","No")],values[field.key])
    else f.field(prefix+field.key,label,values[field.key]??"",[],field.kind==="date"?"YYYY-MM-DD":"")
  }
  if (action==="edit") for (const field of app.model.fields) sample(field,"before_","Before · "+field.label)
  for (const field of app.model.fields) sample(field,"in_",field.label)
  function steps(input:Values) {
    const fields=(prefix:string)=>Object.fromEntries(app.model.fields.map(field=>[field.key,input[prefix+field.key]??""]))
    const created={reference:"decision-sample",...fields(action==="edit"?"before_":"in_")}
    const cases:ScenarioAction[]=[]
    if (action==="create") cases.push({action:"create",user:input.user!,expect:"ok",values:created})
    else {
      cases.push({action:"create",user:input.actor0!,expect:"ok",values:created})
      if (action==="edit") cases.push({action:"edit",user:input.user!,expect:"ok",values:{previous:"1",...fields("in_")}})
      else {
        for (const [index,prior] of earlier.entries()) cases.push({action:prior.key,user:input["actor"+(index+1)]!,expect:"ok",values:{previous:String(index+1)}})
        cases.push({action,user:input.user!,expect:"ok",values:{previous:String(fullPath.length)}})
      }
    }
    return cases
  }
  if (saved) {
    const original=saved.steps
    const values:Values=Object.create(null)
    original.forEach((step,i)=>{
      values[i===original.length-1?"user":"actor"+i]=step.user
      if (step.action==="create"||step.action==="edit") {
        const prefix=action==="edit"&&i===0?"before_":"in_"
        for (const [field,value] of Object.entries(step.values))
          if (field!=="previous"&&field!=="reference") values[prefix+field]=value
      }
    })
    const compatible=f.panel.fields.every(item=>Object.hasOwn(values,item.key)&&(!item.options.length||item.options.some(o=>o.id===values[item.key]))) &&
      hash(steps(values))===hash(original.map(step=>({...step,expect:"ok"})))
    if (!compatible) {
      f.panel.fields=[]
      return f.note("This test no longer fits the current people, inputs or pathway. Review it in Scenarios or choose an action above to try new values.")
    }
    for (const field of f.panel.fields) field.value=values[field.key]!
  }
  async function tryCase(input:Values) {
    const cases=steps(input)
    const result=await run(f.panel.stamp,app.id,cases)
    const expected=result.outcome==="allowed"?"ok":result.stopped
    const observed=result.outcome==="earlier"?"":hash([f.panel.stamp,app.id,cases,expected])
    return {cases,result,observed,expected}
  }
  f.action("run","Test decision",async input=>{
    const {result,observed}=await tryCase(input)
    return {readOnly:true,observed,...result}
  })
  f.action("capture","Save test case",async (input,digest)=>{
    if (!digest) throw Error("Run the decision first and review the result.")
    const {cases,result,observed,expected}=await tryCase(input)
    if (!observed || digest!==observed) throw Error("The inputs or result changed. Test this decision again before saving.")
    cases.at(-1)!.expect=expected
    const key=hash(cases).slice(0,20)
    const item="case/"+key
    const tests=app.examples ?? []
    if (tests.some(test=>test.key===key))
      return {section:"scenarios",item,readOnly:true,message:"This case is already saved. Run it against the current draft."}
    const label=(step?.label ?? (action==="edit"?"Edit":"Create"))+" · "+(people.find(p=>p.id===input.user)?.name ?? input.user)
    app.examples=[...tests,{key,label:label.slice(0,96),steps:cases}]
    return {section:"scenarios",item,message:"Saved the "+(result.outcome==="allowed"?"allowed action":"refusal")+" as a test. Run it again after changing the draft."}
  },"quiet")
}
