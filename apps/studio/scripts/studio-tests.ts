import type { AppStep, ScenarioAction } from "../exact/blueprint.ts"
import { effectiveAssignments, namespaceOf } from "./studio-project.ts"
import { sampleScenario, runScenario } from "./studio-scenario.ts"
import { choice, entry, names, option, type Active, type Form } from "./studio-form.ts"

function participants({app,project,people}: Active) {
  const effective = effectiveAssignments(project)
  return people.map(person => ({
    id:person.id,roles:effective.filter(g => g.app === app.id && g.user === person.id).map(g => g.role),
  }))
}

export function testPath(ctx: Active, target: AppStep) {
  const {app} = ctx
  const actors = participants(ctx)
  const cases = sampleScenario(app,actors,target)
  const lines = runScenario(app,cases,actors)
  const input = cases[0]!.values
  return {readOnly:true,lines:[app.model.fields.map(f => f.label + " = " + input[f.key]).join(" · "),...lines],
    message:"Reached " + target.to + " using the draft assignments. No records saved."}
}

export function scenarios(f: Form, ctx: Active) {
  const {app,people} = ctx
  const cases = app.scenario ?? []
  const actions = [choice("create","Create"),choice("edit","Edit"),...app.model.steps.map(option)]
  const peopleWithDuties = participants(ctx)
  const title = (action: string) => actions.find(a => a.id === action)?.label ?? action
  const key = f.list("Scenarios","Exercise real actions in order on one sample record. Each step must match the outcome you choose.","Test sequence",[
    entry("@","Run scenario",cases.length + " steps"),
    ...cases.map((c,i) => entry(String(i),(i+1) + ". " + title(c.action),
      people.find(p => p.id === c.user)?.name ?? c.user,c.expect === "ok" ? "Allowed" : "Refused")),
    ...actions.map(a => entry("+" + a.id,"+ " + a.label)),
  ])
  if (key === "@") {
    f.heading("Workflow test","Uses the current model, rules and assignments. Test values are stored with this draft and its releases. Use invented data.")
    if (cases.length) {
      f.action("run","Run scenario",() => ({
        readOnly:true,lines:runScenario(app,cases,peopleWithDuties),message:"All " + cases.length + " expectations matched.",
      }))
      f.action("clear","Clear scenario",() => {
        delete app.scenario
        return {item:"@"}
      },"danger")
    } else {
      f.note("Generate a starting sequence from the workflow, or add steps individually. Assign people before generating a sequence.")
      f.select("target","Test through",[choice("","Default path"),...app.model.steps.map(option)])
      f.action("generate","Generate scenario",v => {
        const step = app.model.steps.find(step => step.key === v.target)
        app.scenario = sampleScenario(app,peopleWithDuties,step)
        return {item:"@",message:"Test steps added. Review the inputs or run the scenario."}
      })
    }
    return
  }
  const index = key.startsWith("+") ? -1 : Number(key)
  const before = cases[index]
  const action = before?.action ?? key.slice(1)
  const code = (key: string) => namespaceOf(app) + "." + key
  const outcomes = [
    choice("ok","Allowed"),choice("denied","Permission denied"),
    ...app.model.rules.filter(r => r.on === "all" || r.on === action).map(r => choice(code(r.key),r.label)),
    ...["route_condition","independent_step","stale_revision","wrong_stage","edit_locked","missing_field"].map(key => choice(code(key),names(key))),
  ]
  f.heading((before ? "Test " : "Add ") + title(action),"Choose who runs the action and what should happen.")
  f.select("user","Act as",people.map(p => choice(p.id,p.name)),before?.user)
  f.select("expect","Expected result",outcomes,before?.expect)
  const field = (name:string,label:string,value:string) => f.field("in_" + name,label,before?.values[name] ?? value)
  if (action === "create") field("reference","Reference","EX-" + (cases.length+1))
  else field("previous","Expected record version",String(Math.max(1,cases.filter(c => c.expect === "ok").length)))
  if (action === "create" || action === "edit") for (const data of app.model.fields) {
    const value = {text:"Example",int:"1",bool:"true",date:"2026-01-15"}[data.kind]
    field(data.key,data.label,value)
  }
  f.action("save",before ? "Save test step" : "Add test step",v => {
    const values = Object.fromEntries(Object.entries(v).filter(([k]) => k.startsWith("in_")).map(([k,value]) => [k.slice(3),value]))
    const next: ScenarioAction = {action,user:v.user,expect:v.expect,values}
    if (before) cases[index] = next
    else cases.push(next)
    if (cases.length > 64) throw Error("Use up to 64 test steps.")
    app.scenario = cases
    return {item:"@"}
  })
  if (before) {
    f.reorder(cases,before,"Test step")
    f.action("remove","Remove step",() => {
      cases.splice(index,1)
      return { item:"@" }
    },"danger")
  }
}
