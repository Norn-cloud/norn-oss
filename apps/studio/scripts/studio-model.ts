import type { AppField } from "../exact/blueprint.ts"
import { compared } from "../exact/formula.ts"
import { defaultPipeline } from "../exact/pipeline.ts"
import { bool, choice, entry, fieldValue, stableKey, yesNo, type Active, type Form, type Values } from "./studio-form.ts"

const kinds = [choice("text","Text"),choice("int","Whole number"),choice("bool","Yes or no"),choice("date","Date")]
const describe = (options: {id:string;label:string}[], key: string) => options.find(o => o.id === key)?.label ?? key
const id = (v: Values, existing?: {key:string}) => existing?.key ?? (fieldValue(v,"key") || stableKey(fieldValue(v,"label")))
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

export function modelFields(f: Form, {app,project,live}: Active) {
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
  f.select("required","Required",yesNo,bool(target?.required ?? !live?.objects.some(object => object.source === app.source)),"Dates are always required. Blank optional numbers become zero and switches default to no.")
  const sync = () => {
    const defaults=defaultPipeline(app).fields
    for (const page of project.apps) if (page.source===app.source && page.pipeline) {
      const saved=page.pipeline.fields
      page.pipeline.fields=defaults.map(map=>saved.find(m=>m.field===map.field) ?? {...map})
    }
  }
  const published = live?.objects.find(object => object.source === app.source)?.model.fields ?? []
  f.action("save",target ? "Save field" : "Add field",v => {
    const next: AppField = {key:id(v,target),label:fieldValue(v,"label"),kind:fieldValue(v,"kind") as AppField["kind"],required:v.required === "yes"}
    const kept = published.find(field => field.key === next.key)
    if (next.kind !== "date" && (kept ? kept.nullable : !next.required)) next.nullable = true
    const saved = put(fields,target,next)
    sync()
    return saved
  })
  if (target) {
    f.reorder(fields,target,"Field")
    remove(f,fields,target,"field",sync)
    const uses = (c: {field:string;value?:string | undefined;other?:boolean | undefined}) => c.field === target.key || compared({field:c.field,value:c.value ?? "",other:c.other}).includes(target.key)
    const rules = app.model.rules.filter(r => uses(r) || r.conditions?.some(uses) || r.when?.some(uses))
    const actions = app.model.steps.filter(s => s.when?.some(uses))
    const transforms = app.pipeline?.steps?.filter(s => uses(s) || s.when?.some(uses) || (s.operation==="copy" && s.value===target.key))
    if (transforms?.length) f.note("Used in data steps · " + transforms.map(step=>step.label).join(", "))
    if (actions.length) f.note("Routing for " + actions.map(s => s.label).join(", "))
    if (rules.length) f.note("Used by " + rules.map(r => r.label).join(", "))
  }
}
