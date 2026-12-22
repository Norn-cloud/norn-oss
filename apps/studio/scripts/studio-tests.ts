import type { AppStep, DecisionCase, ScenarioAction } from "../exact/blueprint.ts"
import type { TestDecision } from "./studio-decision-run.ts"
import { objectGrants } from "./studio-permissions.ts"
import { safeName } from "./studio-project.ts"
import { explainDecision, sampleScenario, runScenario } from "./studio-scenario.ts"
import { choice, entry, fieldValue, names, option, type Active, type Form } from "./studio-form.ts"

function participants({app,project,people}: Active) {
  const effective = objectGrants(project)
  return people.map(person => ({
    id:person.id,name:person.name,roles:effective.filter(g => g.source === app.source && g.user === person.id).map(g => g.role),
  }))
}

export function testPath(ctx: Active, target: AppStep) {
  const {app} = ctx
  const actors = participants(ctx)
  const cases = sampleScenario(app,actors,target)
  const lines = runScenario(app,cases,actors)
  const input = cases[0]!.values
  return {readOnly:true,lines:[app.model.fields.map(f => f.label + " = " + input[f.key]).join(" · "),...lines],
    message:"Reached " + names(target.to) + " using the draft assignments. No records saved."}
}

export function scenarios(f: Form, ctx: Active, run:TestDecision, observed:(key:string,state:"matched"|"changed"|"unavailable")=>void) {
  const {app,people} = ctx
  const cases = app.scenario ?? []
  const actions = [choice("create","Create"),choice("edit","Edit"),...app.model.steps.map(option)]
  const peopleWithDuties = participants(ctx)
  const title = (action: string) => actions.find(a => a.id === action)?.label ?? action
  const tests = app.examples ?? []
  const last = (test:DecisionCase) => test.steps.at(-1)!
  const expected = (test:DecisionCase) => last(test).expect === "ok" ? "Allowed" :
    last(test).expect === "action.permission_denied" ? "Missing role" : "Refused · "+explainDecision(app,last(test).expect)
  async function replay(test:DecisionCase) {
    const result = await run(f.panel.stamp,app.id,test.steps).catch(error=>{
      observed(test.key,"unavailable")
      throw error
    })
    const actual = result.outcome === "allowed" ? "ok" : result.stopped
    const passed = result.outcome !== "earlier" && actual === last(test).expect
    const detail = passed ? expected(test) : "Expected " + expected(test) + ". " +
      (result.outcome === "allowed" ? "The action is now allowed." : result.message)
    observed(test.key,passed?"matched":"changed")
    return {passed,detail,lines:result.lines,checks:result.checks,stopped:result.stopped}
  }
  const key = f.list("Scenarios","Exercise real actions in order on one sample record. Each step must match the outcome you choose.","Test sequence",[
    ...(tests.length ? [entry("saved","Saved tests",tests.length+(tests.length===1?" case":" cases")),
      ...tests.map(test=>entry("case/"+test.key,test.label,expected(test)))] : []),
    entry("@","Run scenario",cases.length + (cases.length===1?" step":" steps")),
    ...cases.map((c,i) => entry(String(i),(i+1) + ". " + title(c.action),
      people.find(p => p.id === c.user)?.name ?? c.user,c.expect === "ok" ? "Allowed" : "Refused")),
    ...actions.map(a => entry("+" + a.id,"+ " + a.label)),
  ],tests.length ? "saved" : "@")
  if (key === "saved") {
    f.heading("Saved decision tests","Compare the current draft with the exact outcomes you saved. Each case starts with a fresh record in a separate test workspace.")
    f.action("run","Run saved tests",async ()=>{
      const checks:ReturnType<typeof entry>[]=[]
      for (const test of tests) {
        try {
          const result=await replay(test)
          checks.push(entry("case/"+test.key,test.label,result.detail,result.passed?"Matched":"Changed"))
        } catch {
          checks.push(entry("case/"+test.key,test.label,"Open the test to check its steps, people and values.","Could not run"))
        }
      }
      const passed=checks.filter(check=>check.tag==="Matched").length
      return {readOnly:true,checks,outcome:passed===tests.length?"matched":"changed",
        message:passed+" of "+tests.length+" saved results matched."+(passed!==tests.length?" Open a case to investigate.":"")}
    })
    return
  }
  const test = tests.find(test=>"case/"+test.key===key)
  if (test) {
    f.heading(test.label,"Expected result · "+expected(test))
    f.note(...test.steps.map((step,i)=>{
      const fields=Object.entries(step.values).filter(([field])=>field!=="previous"&&field!=="reference")
        .map(([key,value])=>(app.model.fields.find(field=>field.key===key)?.label ?? key)+" = "+(value||"(blank)"))
      const person=people.find(person=>person.id===step.user)
      return [(i+1)+". "+title(step.action),person?person.name+" ("+person.id+")":"Former member",...fields].join(" · ")
    }))
    f.field("label","Case name",test.label)
    f.action("run","Run saved test",async ()=>{
      const result=await replay(test)
      return {readOnly:true,lines:result.lines,checks:result.checks,stopped:result.stopped,outcome:result.passed?"matched":"changed",message:(result.passed?"Matched · ":"Changed · ")+result.detail}
    })
    f.action("open","Open in decision table",()=>({readOnly:true,section:"decisions",item:key,message:""}),"quiet")
    f.action("rename","Rename",v=>{
      test.label=safeName(fieldValue(v,"label"),"test name",96)
      return {message:"Updated the test name."}
    },"quiet")
    f.action("remove","Remove test",()=>{
      app.examples=tests.filter(item=>item!==test)
      if (!app.examples.length) delete app.examples
      return {item:app.examples?"saved":"@",message:"Test removed from this draft. Historical releases are unchanged."}
    },"danger")
    return
  }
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
        const step = app.model.steps.find(step => step.key === fieldValue(v,"target"))
        app.scenario = sampleScenario(app,peopleWithDuties,step)
        return {item:"@",message:"Test steps added. Review the inputs or run the scenario."}
      })
    }
    return
  }
  const index = key.startsWith("+") ? -1 : Number(key)
  const before = cases[index]
  const action = before?.action ?? key.slice(1)
  const code = (key: string) => app.source + "." + key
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
    const next: ScenarioAction = {action,user:fieldValue(v,"user"),expect:fieldValue(v,"expect"),values}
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
