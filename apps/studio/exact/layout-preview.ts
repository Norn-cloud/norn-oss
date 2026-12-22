import type { AppDesign, AppField, AppStep, Comparison, PageBlock } from "./blueprint.ts"
import { appIcon, modelNamespace } from "./blueprint.ts"
import { recordInitials, type WorkProgress } from "./work-items.ts"
import { amountOf, isTyped, storedValue, typedSamples } from "./record-fields.ts"
import { canTotal } from "./record-blocks.ts"
import { conditionMatches, displayValue, enforcedRules, matchesRecord, progressForRecord, recordDisplayFields, recordHighlights, stageLabel } from "./record-model.ts"
import { recordBlocks, type BlockRow } from "./record-blocks.ts"
import type { Input } from "./studio-view.ts"

export type LayoutField = { id:string; label:string; kind:string; required:boolean }
export type LayoutCondition = { field:string; operator:string; value:string; other:boolean }
export type LayoutStep = { id:string; target:string; label:string; from:string; to:string; when:LayoutCondition[] }
export type LayoutDatum = { id:string; value:string }
export type LayoutBlock = { id:string; key:string; kind:string; label:string; value:string; detail:string; field:string; stage:string; text:string; selected:boolean; location:string }
export type LayoutRow = { id:string; title:string; initials:string; status:string; stage:string; amount:string; amountLabel:string; selected:boolean; values:LayoutDatum[] }
export type LayoutFact = { id:string; label:string; value:string }
export type LayoutAction = { id:string; target:string; label:string }
export type LayoutQuickAdd = { id:string; label:string }
export type LayoutPreview = { title:string; icon:string; accent:string; space:string; size:number; titleField:string; summaryField:string; subtitle:string; selected:string; initial:string; fields:LayoutField[]; steps:LayoutStep[]; blocks:LayoutBlock[]; rows:LayoutRow[]; quickAdds:LayoutQuickAdd[]; ghost:string }
export type LayoutScreen = { title:string; icon:string; accent:string; space:string; size:number; blocks:LayoutBlock[]; rows:LayoutRow[]; facts:LayoutFact[]; highlights:LayoutFact[]; progress:WorkProgress[]; actions:LayoutAction[]; start:number; previous:string; next:string }

function comparisons(app:AppDesign,field:string) {
  return [...app.model.rules.flatMap(rule => [rule,...rule.conditions ?? [],...rule.when ?? []]),...app.model.steps.flatMap(step => step.when ?? [])]
    .filter(test => test.field === field && test.operator !== "present" && !test.other)
}

function samples(field:AppField,app:AppDesign):unknown[] {
  if (field.kind === "bool") return [false,true]
  if (field.kind === "int") {
    const limits=comparisons(app,field.key)
    if (!limits.length) return [1,2,3]
    const values=new Set<number>([1,0,-1])
    for (const test of limits) {
      const limit=Number(test.value)
      if (Number.isSafeInteger(limit)) { values.add(limit); values.add(limit-1); values.add(limit+1) }
    }
    if (limits.length === 1 && (limits[0]!.operator === "ge" || limits[0]!.operator === "gt")) {
      const first=Number(limits[0]!.value)+(limits[0]!.operator==="gt" ? 1 : 0)
      values.add(first+1)
      values.add(first+2)
    }
    const candidates=[...values].filter(value => Number.isSafeInteger(value) && Math.abs(value) <= 1_000_000_000)
    const universal=enforcedRules(app.model).filter(rule => rule.on === "all" && (!rule.kind || rule.kind === "condition"))
    return candidates.filter(candidate => universal.every(rule => {
      const tests=[rule,...rule.conditions ?? []]
      if (!tests.every(test => test.field === field.key)) return true
      if ((rule.when ?? []).length && !rule.when!.every(test => test.field === field.key && conditionMatches(candidate,field,test))) return true
      const matches=tests.map(test => conditionMatches(candidate,field,test))
      return (rule.combine === "any" ? matches.some(Boolean) : matches.every(Boolean))
    })).sort((a,b) => a-b)
  }
  if (field.kind === "money" || field.kind === "link") return typedSamples({...field,required:true},comparisons(app,field.key).map(test => test.value))
  if (field.kind === "person") return ["user:Person 1","user:Person 2","user:Person 3"]
  if (field.kind === "date") return ["2026-03-01","2026-03-02","2026-03-03"]
  return ["Sample 1","Sample 2","Sample 3"]
}

function sampleValue(field:AppField,index:number,app:AppDesign):unknown {
  const domain=samples(field,app)
  const rank=Math.min(domain.length-1,Math.floor(index*(domain.length-1)/2))
  return domain[Math.max(0,rank)] ?? (field.kind === "int" ? 1 : field.kind === "bool" ? false : field.kind === "date" ? "2026-03-01" : `Sample ${index+1}`)
}
const quickKinds = ["field","total","count","list","instruction"] as const
const labelFor = (kind:string) => ({field:"Field value",total:"Total",count:"Record count",list:"Field values",instruction:"Instruction"}[kind] ?? "Page block")

function sampleColumns(field:AppField,value:unknown):Record<string,unknown> {
  const amount=field.kind === "money" ? amountOf(field,value) : undefined
  if (amount) return {[field.key]:String(value).split(" ")[0],[field.key+"_currency"]:amount.currency}
  return field.kind === "link" ? {[field.key+"_ref"]:value} : {[field.key]:value}
}

const plainFields = (app:AppDesign):AppDesign => ({...app,model:{...app.model,fields:app.model.fields.map(({currency:_,many:__,...field}) => field)}})
const shown = (field:AppField | undefined,row:BlockRow | undefined,fallback:string) =>
  field && isTyped(field) ? displayValue(field,storedValue(field,row?.values ?? {})) || fallback : String(row?.values[field?.key ?? ""] ?? fallback)

function previewRows(app:AppDesign): BlockRow[] {
  const stages = [...new Set([app.model.initial,...app.model.steps.flatMap(step => [step.from,step.to])])]
  return Array.from({length:3},(_,index) => {
    const values:Record<string,unknown> = {stage:stages[index % stages.length] ?? app.model.initial}
    for (const field of app.model.fields) Object.assign(values,sampleColumns(field,sampleValue(field,index,app)))
    return {id:`sample-${String(index+1).padStart(3,"0")}`,values}
  })
}

function safeKey(blocks:PageBlock[]) {
  let key="preview_new"
  while (blocks.some(block => block.key === key)) key += "_"
  return key
}

function ghostBlock(app:AppDesign,item:string,configured:PageBlock[]):PageBlock | undefined {
  const kind = item === "+" ? "field" : item.startsWith("+") ? item.slice(1) : ""
  if (!quickKinds.includes(kind as typeof quickKinds[number])) return undefined
  const field = kind === "total" ? app.model.fields.find(canTotal) : app.model.fields[0]
  return {key:safeKey(configured),label:labelFor(kind),kind:kind as PageBlock["kind"],field:kind === "count" || kind === "instruction" ? "" : field?.key ?? "",
    stage:"",text:kind === "instruction" ? "A concise instruction for this team." : ""}
}

function minimalDesign(layout:LayoutPreview,blocks:PageBlock[]):AppDesign {
  const steps:AppStep[] = layout.steps.map(step => ({key:step.id,label:step.label,from:step.from,to:step.to,role:"",independent:false,
    ...(step.when.length ? {when:step.when as Comparison[]} : {})}))
  const fields:AppField[] = layout.fields.map(field => ({key:field.id,label:field.label,kind:field.kind as AppField["kind"],required:field.required}))
  return {id:"layout-preview",source:"sample",name:layout.title,bindings:{},title:layout.title,space:"sample",accent:"indigo",size:3,kind:"records",model:{fields,roles:[],rules:[],initial:layout.initial,steps},pipeline:null,destinations:{},blocks}
}

function rawRows(layout:LayoutPreview):BlockRow[] {
  return layout.rows.map(row => ({id:row.id,values:Object.fromEntries(row.values.map(datum => {
    const field=layout.fields.find(candidate => candidate.id === datum.id)
    const value=field?.kind === "int" ? Number(datum.value) : field?.kind === "bool" ? datum.value === "true" : datum.value
    return [datum.id,value]
  }))}))
}

function previewIdentity(app:AppDesign) {
  return {title:app.title,icon:appIcon(app),accent:app.accent,space:app.space,size:app.size,titleField:app.titleField ?? "",summaryField:app.summaryField ?? ""}
}

const limitCurrency = (app:AppDesign,condition:Comparison) => {
  const field=app.model.fields.find(item => item.key === condition.field)
  return field?.kind === "money" && field.currency && condition.value ? " " + field.currency : ""
}

function queueRows(rows:BlockRow[],app:AppDesign) {
  const {titleField,summaryField}=recordDisplayFields(app)
  return rows.map(row => {
    const title=shown(titleField,row,"Sample record")
    return {title,initials:recordInitials(title),status:stageLabel(String(row.values.stage ?? app.model.initial)),
      amount:summaryField ? shown(summaryField,row,"") : "",amountLabel:summaryField?.label ?? ""}
  })
}

export function layoutPreview(design:AppDesign,item:string):LayoutPreview {
  const app=plainFields(design),rows=previewRows(design),configured=app.blocks ?? [],ghost=ghostBlock(app,item,configured)
  const fields:LayoutField[]=app.model.fields.map(field => ({id:field.key,label:field.label,kind:field.kind,required:field.required}))
  const steps:LayoutStep[]=app.model.steps.map(step => ({id:step.key,target:modelNamespace(app)+"."+step.key,label:step.label,from:step.from,to:step.to,
    when:(step.when ?? []).map(condition => ({field:condition.field,operator:condition.operator,other:!!condition.other,value:condition.other ? condition.value : condition.value + limitCurrency(design,condition)}))}))
  const definitions=[...configured,...(ghost ? [ghost] : [])]
  const baseLayout={...previewIdentity(app),initial:app.model.initial,fields,steps,rows:[],blocks:[],quickAdds:[],selected:item,ghost:"",subtitle:""}
  const preview=recordBlocks(minimalDesign(baseLayout,configured),rows,false,rows[0]?.id ?? "")
  const ghostValues=ghost ? recordBlocks(minimalDesign(baseLayout,[ghost]),rows,false,rows[0]?.id ?? "") : []
  const blocks:LayoutBlock[]=[...preview,...ghostValues].map(value => {
    const source=definitions.find(block => block.key === value.id)!
    const id=source.key === ghost?.key ? item : source.key
    return {...value,id,key:source.key,field:source.field,stage:source.stage,text:source.text,selected:id === item,location:source.kind === "field" ? "Record details" : "Queue and record"}
  })
  const display=queueRows(rows,app)
  const sampleRows:LayoutRow[]=rows.map((row,index) => ({id:row.id,...display[index]!,
    stage:String(row.values.stage ?? ""),selected:false,
    values:Object.entries(row.values).map(([id,value]) => ({id,value:String(value ?? "—")}))}))
  const quickAdds:LayoutQuickAdd[]=quickKinds.filter(kind => kind !== "total" || app.model.fields.some(canTotal))
    .map(kind => ({id:"+"+kind,label:labelFor(kind)}))
  return {...previewIdentity(app),subtitle:"Values generated from field types",selected:item,initial:app.model.initial,fields,steps,blocks,rows:sampleRows,
    quickAdds,ghost:ghost?.kind ?? ""}
}

export function studioLayout(layout:LayoutPreview,inputs:Input[],recordId:string):LayoutScreen {
  const values=new Map(inputs.map(input => [input.key,input.value]))
  const selected=layout.blocks.find(block => block.id === layout.selected)
  const isNew=Boolean(selected && (layout.selected === "+" || layout.selected.startsWith("+")))
  let edited:PageBlock | undefined
  let invalid=""
  if (selected) {
    const clean = (value:string) => value.replace(/[\x00-\x1f\x7f\u202a-\u202e\u2066-\u2069]/g,"")
    const label=clean(values.get("label") ?? selected.label)
    const kind=(values.get("kind") ?? selected.kind) as PageBlock["kind"]
    const field=values.get("field") ?? selected.field
    edited={key:selected.key,label:(label.trim() || "Untitled block").slice(0,80),kind,field,stage:values.get("stage") ?? selected.stage,text:clean(values.get("text") ?? selected.text).slice(0,240)}
    if (!["instruction","field","total","count","list"].includes(kind)) invalid="Choose a supported block type."
    else if (kind === "instruction") edited.field=""
    else if (kind === "count" && field === "") edited.field=""
    else if (kind === "total" && !["int","money"].includes(layout.fields.find(candidate => candidate.id === field)?.kind ?? "")) invalid="Choose a whole number or money field for a total."
    else if (["field","list"].includes(kind) && !layout.fields.some(candidate => candidate.id === field)) invalid="Choose a field for this block."
    else if (kind === "count" && field !== "" && !layout.fields.some(candidate => candidate.id === field)) invalid="Choose a field filter or no filter."
    if (edited.stage !== "" && !layout.steps.some(step => step.from === edited!.stage || step.to === edited!.stage) && edited.stage !== layout.initial)
      invalid="Choose a stage from this workflow."
  }
  const savedViews=layout.blocks.filter(block => !(selected && block === selected && (isNew || invalid !== "")))
  const savedDefs=savedViews.map(block => block === selected && edited ? edited : ({key:block.key,label:block.label,kind:block.kind as PageBlock["kind"],field:block.field,stage:block.stage,text:block.text}))
  const rows=rawRows(layout)
  const record=rows.find(row => row.id === recordId) ?? rows[0]
  const recordKey=record?.id ?? ""
  const model=minimalDesign(layout,savedDefs)
  const savedValues=recordBlocks(model,rows,false,recordKey)
  const ghostValues=selected && isNew && invalid === "" && edited ? recordBlocks(minimalDesign(layout,[edited]),rows,false,recordKey) : []
  const projected=new Map([...savedValues,...ghostValues].map(value => [value.id,value]))
  const blocks:LayoutBlock[]=layout.blocks.map(view => {
    const isSelected=view === selected
    const definition=isSelected && edited ? edited : view
    const value=projected.get(definition.key)
    return value ? {...value,id:view.id,key:definition.key,field:definition.field,stage:definition.stage,text:definition.text,selected:isSelected,location:definition.kind === "field" ? "Record details" : "Queue and record"} :
      {id:view.id,key:view.key,kind:edited?.kind ?? view.kind,label:edited?.label ?? view.label,value:"Unavailable",detail:invalid || "Choose a supported field before saving.",field:edited?.field ?? view.field,stage:edited?.stage ?? view.stage,text:edited?.text ?? view.text,selected:isSelected,location:view.kind === "field" ? "Record details" : "Queue and record"}
  })
  const facts:LayoutFact[]=layout.fields.map(field => ({id:field.id,label:field.label,value:shown(model.model.fields.find(item => item.key === field.id),record,"—")}))
  const stage=String(record?.values.stage ?? "")
  const actions:LayoutAction[]=layout.steps.filter(step => step.from === stage && step.when.every(condition =>
    matchesRecord(model.model.fields,record?.values ?? {},condition as Comparison))).map(step => ({id:step.id,target:step.target,label:step.label}))
  const display={...model,titleField:values.get("titleField") ?? layout.titleField,summaryField:values.get("summaryField") ?? layout.summaryField}
  const changed=values.has("titleField") || values.has("summaryField") ? queueRows(rows,display) : []
  const highlights=blocks.some(block=>block.kind==="field") ? [] : recordHighlights({...display,blocks:[]},record?.values ?? {},stage)
  const progress=progressForRecord(model,stage)
  const inputSize=values.get("size") ?? ""
  const size=/^[1-9][0-9]?$/.test(inputSize) && Number(inputSize)<=24 ? Number(inputSize) : layout.size
  const start=Math.floor(Math.max(0,rows.findIndex(row => row.id === recordKey))/size)*size
  const title=values.get("title")?.trim() || layout.title
  const space=values.get("space")?.trim() || layout.space
  const icon=values.get("icon") ?? layout.icon
  const accent=values.get("accent") ?? layout.accent
  return {title,icon,accent,space,size,blocks,start,previous:rows[start-size]?.id ?? "",next:rows[start+size]?.id ?? "",
    rows:layout.rows.slice(start,start+size).map((row,index) => ({...row,...changed[start+index],selected:row.id === recordKey})),facts,highlights,progress,actions}
}
