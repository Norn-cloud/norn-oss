import type { AppField, Blueprint, Comparison } from "../exact/blueprint.ts"
import { currencies, isTyped } from "../exact/record-fields.ts"
import { defaultPipeline } from "../exact/pipeline.ts"
import { bool, choice, entry, fieldValue, stableKey, yesNo, type Active, type Form, type Values } from "./studio-form.ts"

const kinds = [choice("text","Text"),choice("int","Whole number"),choice("money","Money"),choice("bool","Yes or no"),choice("date","Date"),choice("person","Person"),choice("link","Link to a record")]
const currencyNames = new Intl.DisplayNames(["en"],{type:"currency"})
const currencyChoices = [choice("","Chosen on each record"),...currencies.map(code => choice(code,code + " · " + (currencyNames.of(code) ?? code)))]
const amounts = [choice("one","One"),choice("many","Several")]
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

function summary(field: AppField, project: Blueprint) {
  if (field.kind === "money") return "Money · " + (field.currency || "currency chosen on each record")
  if (field.kind !== "link") return describe(kinds,field.kind)
  return (field.many ? "Links to several · " : "Links to one · ") + (project.objects.find(object => object.source === field.target)?.name ?? field.target)
}

function chosenField(v: Values, target: AppField | undefined): AppField {
  const kind = fieldValue(v,"kind") as AppField["kind"]
  return {key:id(v,target),label:fieldValue(v,"label"),kind,required:v.required === "yes",
    ...(kind === "money" && v.currency ? {currency:v.currency} : {}),
    ...(kind === "link" ? {target:fieldValue(v,"target"),...(v.amount === "many" ? {many:true} : {})} : {})}
}

export function modelFields(f: Form, {app,project}: Active, live?: Blueprint, undo?: Blueprint) {
  const {fields} = app.model, released = live?.objects.find(object => object.source === app.source)?.model.fields
  const key = f.list("Model","Choose what each record stores and which fields someone must fill in.","Fields",[
    ...fields.map(field => entry(field.key,field.label,summary(field,project),field.required ? "Required" : "Optional")),
    entry("+","+ Add field"),
  ])
  f.action("ontology","Open domain model",()=>({readOnly:true,section:"ontology",item:"",message:""}),"quiet")
  const target = fields.find(x => x.key === key)
  f.heading(target ? target.label : "New field",target ? "Field key · " + target.key : "New fields also appear on the form and in the data mapping.")
  identify(f,"Field label",target)
  const settled = released?.find(field => field.key === target?.key), kept = (choices: ReturnType<typeof choice>[], chosen: string) => settled ? choices.filter(item => item.id === chosen) : choices
  const records = project.objects.filter(object => object.kind === "records").map(object => choice(object.source,object.name))
  f.select("kind","Type",kept(kinds,settled?.kind ?? ""),target?.kind,settled ? "Released records use this type, so it stays. Add another field to store something else." : "")
  f.select("currency","Currency",kept(currencyChoices,settled?.currency ?? ""),target?.currency ?? "","Amounts in different currencies are never added together.")
  f.select("target","Record type",kept(records,settled?.target ?? records[0]!.id),target?.target ?? records.find(item => item.id !== app.source)?.id,"The other record lists every record that links to it. Records are never deleted here, so a link always has a record to open.")
  f.select("amount","How many",kept(amounts,settled?.many ? "many" : "one"),target?.many ? "many" : "one")
  f.select("required","Required",yesNo,bool(target?.required ?? !released),released && !target ? "Existing records have no value yet, so start with an optional field." : settled && isTyped(settled) ? "" : "Dates are always required. Blank optional numbers become zero and switches default to no.")
  const sync = () => {
    const defaults=defaultPipeline(app).fields
    for (const page of project.apps) if (page.source===app.source && page.pipeline) {
      const saved=page.pipeline.fields
      page.pipeline.fields=defaults.map(map=>saved.find(m=>m.field===map.field) ?? {...map})
    }
  }
  f.action("save",target ? "Save field" : "Add field",v => {
    const saved = put(fields,target,chosenField(v,target))
    sync()
    return saved
  })
  if (target) {
    f.reorder(fields,target,"Field")
    remove(f,fields,target,"field",sync)
    const uses = (c: Pick<Comparison,"field"|"other"|"value">) => c.field === target.key || (!!c.other && c.value === target.key)
    const rules = app.model.rules.filter(r => uses(r) || r.conditions?.some(uses) || r.when?.some(uses))
    const actions = app.model.steps.filter(s => s.when?.some(uses))
    const transforms = app.pipeline?.steps?.filter(s => uses(s) || s.when?.some(uses) || (s.operation==="copy" && s.value===target.key))
    if (transforms?.length) f.note("Used in data steps · " + transforms.map(step=>step.label).join(", "))
    if (actions.length) f.note("Routing for " + actions.map(s => s.label).join(", "))
    if (rules.length) f.note("Used by " + rules.map(r => r.label).join(", "))
  }
  const incoming = project.objects.flatMap(object => object.model.fields.filter(field => field.kind === "link" && field.target === app.source).map(field => object.name + " (" + field.label + ")"))
  if (incoming.length) f.note("Linked from · " + incoming.join(", "))
  if (undo) f.action("undo","Undo last change",() => {
    for (const key of Object.keys(project)) Reflect.deleteProperty(project,key)
    Object.assign(project,structuredClone(undo))
    return {item:"",message:"Last change undone."}
  },"quiet")
}
