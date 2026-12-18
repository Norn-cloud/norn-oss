import { modelNamespace, type AppDesign, type ScenarioAction } from "../exact/blueprint.ts"
import type { Entry } from "../exact/studio-view.ts"
import { installedAction } from "../exact/installed.ts"
import { bindCommand } from "../exact/work-pages.ts"
import type { Send } from "../exact/work-session.ts"
import { assignedRoles, type Installation, type Person } from "./studio-project.ts"
import { nativeInput } from "./studio-scenario.ts"

type DecisionResult = { checks:Entry[]; message:string; lines:string[]; outcome:"allowed"|"blocked"|"earlier"; stopped:string }
export type TestDecision = (stamp:string, app:string, cases:ScenarioAction[]) => Promise<DecisionResult>

export function explainDecision(app:AppDesign, code:string) {
  const builtins = new Map([
    ["action.permission_denied","The selected person does not have the duty for this action."],
    ["independent_step","The reviewer must be different from the creator and last editor."],
    ["route_condition","These values do not match the conditions for this route."],
    ["missing_field","A required field has no value."],
    ["edit_locked","Editing is only available in the initial stage."],
    ["wrong_stage","The record has not reached the required stage."],
    ["stale_revision","The record has a different revision."],
  ])
  const prefix = modelNamespace(app.id)+"."
  const key = code.startsWith(prefix) ? code.slice(prefix.length) : code
  return app.model.rules.find(rule=>rule.key===key)?.label ?? builtins.get(key) ?? "Check the action and its input."
}

export async function testDecision(trial:Installation, people:Person[], appId:string, cases:ScenarioAction[],
  requestAs:(person:Person,roles:string[])=>Send):Promise<DecisionResult> {
  const app = trial.blueprint.apps.find(app=>app.id===appId)
  const page = trial.pages.find(page=>page.id===appId)
  if (app?.kind !== "records" || !page || !cases.length || cases.length > 64 || cases[0]?.action !== "create")
    throw Error("Choose an action on a record app with a connected path.")
  const reference = cases[0].values.reference
  if (reference !== "decision-sample") throw Error("Start this decision with a fresh sample record.")
  const checks:Entry[]=[]
  const trace=()=>({checks,lines:checks.map(step=>step.id+". "+step.label+" · "+step.tag+" · "+step.detail)})
  for (const [index,entry] of cases.entries()) {
    const person = people.find(person=>person.id===entry.user)
    if (!person || (index && entry.action==="create")) throw Error("Choose an enrolled person for each action on this sample.")
    const roles = assignedRoles(trial.blueprint,person.id)
    const name = entry.action==="create" ? "Create" : entry.action==="edit" ? "Edit" :
      app.model.steps.find(step=>step.key===entry.action)?.label
    if (!name) throw Error("Choose a step in the current workflow.")
    const action = modelNamespace(app.id)+"."+entry.action
    const step = {id:String(index+1),label:name+" · "+person.name+" ("+person.id+")"}
    const refuse = (code:string,source:string):DecisionResult => {
      const earlier = index+1 !== cases.length
      const detail=explainDecision(app,code)
      checks.push({...step,tag:source,detail})
      return {...trace(),outcome:earlier ? "earlier" : "blocked",stopped:code,
        message:(earlier ? "Stopped before the selected action. " : "")+detail}
    }
    const binding = page.bindings.find(binding=>binding.action===action)
    if (!binding?.roles.some(role=>roles.includes(role))) return refuse("action.permission_denied","Missing duty")
    const command = nativeInput(app,entry.action,entry.values,reference,"decision")
    bindCommand(page,entry.action==="create" ? "setup" : "record",{...command,action})
    const result = await installedAction(requestAs(person,roles),action,command.ids,command.input,"decision-step-"+index)
    if (result.kind==="unknown") throw Error("The test did not return a confirmed result. Try it again.")
    if (result.kind==="refused") return refuse(result.code,"Refused")
    checks.push({...step,tag:"Allowed",detail:"Test receipt "+result.receipt.slice(7,19)})
  }
  return {...trace(),outcome:"allowed",stopped:"",message:"All steps succeeded in an isolated test. No live records changed."}
}
