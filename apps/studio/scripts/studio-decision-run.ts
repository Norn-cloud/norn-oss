import { modelNamespace, type AppDesign, type ScenarioAction } from "../exact/blueprint.ts"
import type { Entry } from "../exact/studio-view.ts"
import { installedAction } from "../exact/installed.ts"
import { bindCommand } from "../exact/work-pages.ts"
import type { Send } from "../exact/work-session.ts"
import { assignedRoles, designFor, type Installation, type Person } from "./studio-project.ts"
import { objectGrants } from "./studio-permissions.ts"
import { resolveApps } from "./studio-ontology.ts"
import { explainDecision, nativeInput, sampleScenario } from "./studio-scenario.ts"

type DecisionResult = { checks:Entry[]; message:string; lines:string[]; outcome:"allowed"|"blocked"|"earlier"; stopped:string }
export type TestDecision = (stamp:string, app:string, cases:ScenarioAction[]) => Promise<DecisionResult>

async function linkedSamples(trial:Installation, people:Person[], app:AppDesign, values:Record<string,string>,
  requestAs:(person:Person,roles:string[])=>Send, made:Set<string>) {
  for (const field of app.model.fields) {
    const object = field.kind==="link" && values[field.key] ? trial.blueprint.objects.find(item=>item.source===field.target) : undefined
    if (!object) continue
    const target = designFor(object,object.name,"Company","")
    for (const id of values[field.key]!.split(",")) {
      if (made.has(object.source+"/"+id)) continue
      const grants = objectGrants(trial.blueprint).filter(grant=>grant.source===object.source)
      const sample = sampleScenario(target,people.map(person=>({id:person.id,roles:grants.filter(grant=>grant.user===person.id).map(grant=>grant.role)})),target.model.steps[0])[0]!
      const person = people.find(person=>person.id===sample.user)!
      await linkedSamples(trial,people,target,sample.values,requestAs,made)
      const command = nativeInput(target,"create",{...sample.values,reference:id},id,"decision")
      const result = await installedAction(requestAs(person,assignedRoles(trial.blueprint,person.id)),modelNamespace(target)+".create",command.ids,command.input,"decision-link-"+made.size)
      if (result.kind!=="committed") throw Error("This test needs a sample "+object.name+" for "+field.label+", and it was not created. "+(result.kind==="refused" ? explainDecision(target,result.code) : "Try it again."))
      made.add(object.source+"/"+id)
    }
  }
}

export async function testDecision(trial:Installation, people:Person[], appId:string, cases:ScenarioAction[],
  requestAs:(person:Person,roles:string[])=>Send):Promise<DecisionResult> {
  const app = resolveApps(trial.blueprint).find(app=>app.id===appId)
  const page = trial.pages.find(page=>page.id===appId)
  if (app?.kind !== "records" || !page || !cases.length || cases.length > 64 || cases[0]?.action !== "create")
    throw Error("Choose an action on a record app with a connected path.")
  const reference = cases[0].values.reference
  if (reference !== "decision-sample") throw Error("Start this decision with a fresh sample record.")
  const checks:Entry[]=[]
  const trace=()=>({checks,lines:checks.map(step=>step.id+". "+step.label+" · "+step.tag+" · "+step.detail)})
  const made=new Set<string>()
  for (const [index,entry] of cases.entries()) {
    await linkedSamples(trial,people,app,entry.values,requestAs,made)
    const person = people.find(person=>person.id===entry.user)
    if (!person || (index && entry.action==="create")) throw Error("Choose an enrolled person for each action on this sample.")
    const roles = assignedRoles(trial.blueprint,person.id)
    const name = entry.action==="create" ? "Create" : entry.action==="edit" ? "Edit" :
      app.model.steps.find(step=>step.key===entry.action)?.label
    if (!name) throw Error("Choose a step in the current workflow.")
    const action = modelNamespace(app)+"."+entry.action
    const step = {id:String(index+1),label:name+" · "+person.name+" ("+person.id+")"}
    const refuse = (code:string,source:string):DecisionResult => {
      const earlier = index+1 !== cases.length
      const detail=explainDecision(app,code)
      checks.push({...step,tag:source,detail})
      return {...trace(),outcome:earlier ? "earlier" : "blocked",stopped:code,
        message:(earlier ? "Stopped before the selected action. " : "")+detail}
    }
    const binding = page.bindings.find(binding=>binding.action===action)
    if (!binding?.roles.some(role=>roles.includes(role))) return refuse("action.permission_denied","Missing role")
    const command = nativeInput(app,entry.action,entry.values,reference,"decision")
    bindCommand(page,entry.action==="create" ? "setup" : "record",{...command,action})
    const result = await installedAction(requestAs(person,roles),action,command.ids,command.input,"decision-step-"+index)
    if (result.kind==="unknown" || result.kind==="sent") throw Error("The test did not return a confirmed result. Try it again.")
    if (result.kind==="refused") return refuse(result.code,"Refused")
    checks.push({...step,tag:"Allowed",detail:"Test receipt "+result.receipt.slice(7,19)})
  }
  return {...trace(),outcome:"allowed",stopped:"",message:"All steps succeeded in an isolated test. No live records changed."}
}
