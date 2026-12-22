import type { AppField, AppStep } from "../exact/blueprint.ts"
import { defaultPipeline } from "../exact/pipeline.ts"
import { workflowConnection, workflowDiagnostics } from "../exact/flow-graph.ts"
import { testPath } from "./studio-tests.ts"
import { additional } from "./studio-rules.ts"
import { bool, choice, directions, entry, fieldValue, keyFor, names, option, yesNo, type Active, type Form, type Values } from "./studio-form.ts"

const kinds = [choice("text","Text"),choice("int","Whole number"),choice("bool","Yes or no"),choice("date","Date")]
const describe = (options: {id:string;label:string}[], key: string) => options.find(o => o.id === key)?.label ?? key
const id = (v: Values, existing?: {key:string}) => existing?.key ?? (fieldValue(v,"key") || keyFor(fieldValue(v,"label")))
const identify = (f: Form, label: string, existing?: {label:string;key:string}) => {
  f.field("label",label,existing?.label)
  if (!existing) f.field("key","Stable key","",[],"Optional. Starts with a letter. Use lowercase letters, digits and underscores.")
}
function put<T extends {key:string}>(items: T[], before: T | undefined, after: T) {
  if (before) items[items.indexOf(before)] = after
  else items.push(after)
  return { item:after.key }
}
function remove<T>(f: Form, items: T[], target: T, label: string, cleanup?: () => void) {
  f.action("remove","Remove " + label,() => {
    items.splice(items.indexOf(target),1)
    cleanup?.()
    return { item:"",message:"Removed from draft." }
  },"danger")
}

export function modelFields(f: Form, {app,project}: Active) {
  const {fields} = app.model
  const key = f.list("Model","Choose what each record stores and which fields someone must fill in.","Fields",[
    ...fields.map(field => entry(field.key,field.label,describe(kinds,field.kind),field.required ? "Required" : "Optional")),
    entry("+","+ Add field"),
  ])
  f.action("ontology","Open domain model",()=>({readOnly:true,section:"ontology",item:"",message:""}),"quiet")
  const target = fields.find(x => x.key === key)
  f.heading(target ? target.label : "New field",target ? "Field key · " + target.key : "New fields also appear on the form and in the data mapping.")
  identify(f,"Field label",target)
  f.select("kind","Type",kinds,target?.kind)
  f.select("required","Required",yesNo,bool(target?.required ?? true),"Dates are always required. Blank optional numbers become zero and switches default to no.")
  const sync = () => {
    const defaults=defaultPipeline(app).fields
    for (const page of project.apps) if (page.source===app.source && page.pipeline) {
      const saved=page.pipeline.fields
      page.pipeline.fields=defaults.map(map=>saved.find(m=>m.field===map.field) ?? {...map})
    }
  }
  f.action("save",target ? "Save field" : "Add field",v => {
    const saved = put(fields,target,{key:id(v,target),label:fieldValue(v,"label"),kind:fieldValue(v,"kind") as AppField["kind"],required:v.required === "yes"})
    sync()
    return saved
  })
  if (target) {
    f.reorder(fields,target,"Field")
    remove(f,fields,target,"field",sync)
    const uses = (c: {field:string}) => c.field === target.key
    const rules = app.model.rules.filter(r => uses(r) || r.conditions?.some(uses) || r.when?.some(uses))
    const actions = app.model.steps.filter(s => s.when?.some(uses))
    const transforms = app.pipeline?.steps?.filter(s => uses(s) || s.when?.some(uses) || (s.operation==="copy" && s.value===target.key))
    if (transforms?.length) f.note("Used in data steps · " + transforms.map(step=>step.label).join(", "))
    if (actions.length) f.note("Routing for " + actions.map(s => s.label).join(", "))
    if (rules.length) f.note("Used by " + rules.map(r => r.label).join(", "))
  }
}

export function modelWorkflow(f: Form, ctx: Active) {
  const {app,editor} = ctx
  const {steps,initial,roles} = app.model
  const roleOptions = roles.map(option)
  const stages = [...new Set([initial,...steps.flatMap(s => [s.from,s.to])])]
  const connect = editor.assign ? workflowConnection(f.panel.item,stages) : undefined
  if (f.panel.item.startsWith("connect/") && !connect) throw Error("Choose two existing stages to connect.")
  const key = f.list("Workflow","Each step moves a record to a new stage. Multiple steps can start at the same stage.","Path",[
    ...(connect ? [entry(f.panel.item,"Connect stages",connect.from + " → " + connect.to)] : []),
    entry("@","New record","Starts in " + initial),
    ...stages.slice(1).map(stage => entry("path/" + stage,stage,"Outgoing steps")),
    ...steps.map(s => entry(s.key,s.label,s.from + " → " + s.to,describe(roleOptions,s.role))),
    ...(editor.assign ? [entry("+","+ Add step")] : []),
  ],steps[0]?.key)
  if (key === "@") {
    f.heading("Starting stage","New records begin here. Renaming this stage updates the matching steps in the draft.")
    const starts = steps.filter(step => step.from === initial)
    f.note(starts.length ? "Next · " + starts.map(step => step.label).join(" · ") : "No steps yet.")
    for (const note of workflowDiagnostics(app,initial)) f.note(note)
    if (!editor.assign) return
    f.action("branch","Add branch",() => ({readOnly:true,item:"+",message:""}),"quiet")
    f.field("initial","Stage key",initial)
    if (app.history) f.note("Each completed change is recorded with its revision, time and actor in the record history.")
    else f.select("history","Record step history",yesNo,"no","Adds a timeline for new changes. Earlier steps cannot be reconstructed.")
    f.action("save","Save starting stage",v => {
      if (initial !== fieldValue(v,"initial") && steps.some(s => s.to === fieldValue(v,"initial") || s.from === fieldValue(v,"initial")))
        throw Error("Choose a stage name that is not already in use.")
      for (const step of steps) {
        if (step.from === initial) step.from = fieldValue(v,"initial")
        if (step.to === initial) step.to = fieldValue(v,"initial")
      }
      if (v.history === "yes") app.history = true
      app.model.initial = fieldValue(v,"initial")
      return {}
    })
    return
  }
  const step = steps.find(s => s.key === key)
  const branch = connect?.from ?? (key.startsWith("path/") ? key.slice(5) : "")
  if (branch && !connect) {
    const outgoing = steps.filter(s => s.from === branch)
    f.note(branch === initial ? "Starting stage" : "Arrives via " + steps.filter(s => s.to === branch).map(s => s.label).join(" · "),
      outgoing.length ? "Next · " + outgoing.map(s => s.label).join(" · ") : "Final stage")
    for (const note of workflowDiagnostics(app,branch)) f.note(note)
    if (!editor.assign) return f.heading(branch,"This stage is part of the current draft.")
  }
  if (connect) f.heading("Connect " + connect.from + " → " + connect.to,"Name the step and choose who can run it. The connection is only a preview until you add the step.")
  else f.heading(step?.label ?? (branch ? "Add branch from " + branch : "New step"),step ? "Action key · " + step.key : "Choose the current stage and name the next one.")
  identify(f,"Action label",step)
  f.select("from","From stage",(connect ? [connect.from] : stages).map(stage => choice(stage,names(stage))),step?.from ?? (branch || initial))
  if (connect) f.select("to","Next stage",[choice(connect.to,names(connect.to))],connect.to)
  else f.field("to","Next stage",step?.to,[],"Use a lowercase key such as approved or needs_changes.")
  f.select("role","Who can run this step",roleOptions,step?.role)
  f.select("independent","Require a different person",yesNo,bool(step?.independent),"The creator and the last person to change this record cannot run an independent step.")
  f.select("task","Show this step as a task",yesNo,bool(step?.task !== false),
    "Choose No to keep the action on the record without adding it to My work or Needs attention. The same duties and rules apply.")
  if (!ctx.objectOnly) f.select("after","After completion",directions,step ? app.destinations[app.source+"."+step.key] ?? "record" : undefined,"Applies to this app only.")
  const when = additional(f,app.model.fields,"when",step?.when)
  if (step) f.note(...app.model.rules.filter(r => r.on === key || r.on === "all").map(r => "Rule · " + r.label))
  if (!editor.assign) return f.note("Changing duties requires access management permission.")
  function prepare(v: Values): AppStep {
    const key = id(v,step)
    const destination=app.source+"."+key
    if (!ctx.objectOnly) {
      if (fieldValue(v,"after")==="queue") app.destinations[destination]="queue"
      else delete app.destinations[destination]
    }
    const guards = when(v)
    const next = {key,...(fieldValue(v,"task") === "no" ? {task:false} : {}),...(guards.length ? {when:guards} : {}),label:fieldValue(v,"label"),from:fieldValue(v,"from"),to:fieldValue(v,"to"),
      role:fieldValue(v,"role"),independent:fieldValue(v,"independent") === "yes"}
    put(steps,step,next)
    return next
  }
  f.action("save",step ? "Save step" : "Add step",v => ({item:prepare(v).key}))
  f.action("check","Test this path",v => testPath(ctx,prepare(v)),"quiet")
  if (step) {
    f.reorder(steps,step,"Step")
    remove(f,steps,step,"step",() => {
      for (const page of ctx.project.apps) if (page.source===app.source) delete page.destinations[app.source+"."+step.key]
    })
  }
}
