import type { AppDesign, AppField, AppStep, Comparison, PageBlock } from "./blueprint.ts"
import { recordBlocks, type BlockRow } from "./record-blocks.ts"
import type { Input } from "./studio-view.ts"

export type LayoutField = { id:string; label:string; kind:string; required:boolean }
export type LayoutCondition = { field:string; operator:string; value:string }
export type LayoutStep = { id:string; label:string; from:string; to:string; when:LayoutCondition[] }
export type LayoutDatum = { id:string; value:string }
export type LayoutBlock = { id:string; key:string; kind:string; label:string; value:string; detail:string; field:string; stage:string; text:string; selected:boolean; location:string }
export type LayoutRow = { id:string; title:string; stage:string; amount:string; reason:string; selected:boolean; values:LayoutDatum[] }
export type LayoutFact = { id:string; label:string; value:string }
export type LayoutAction = { id:string; label:string }
export type LayoutQuickAdd = { id:string; label:string }
export type LayoutPreview = { title:string; subtitle:string; selected:string; initial:string; fields:LayoutField[]; steps:LayoutStep[]; blocks:LayoutBlock[]; rows:LayoutRow[]; facts:LayoutFact[]; actions:LayoutAction[]; quickAdds:LayoutQuickAdd[]; ghost:string; empty:boolean }
export type LayoutScreen = { blocks:LayoutBlock[]; rows:LayoutRow[]; facts:LayoutFact[]; actions:LayoutAction[]; selectedRecord:string }

function comparisons(app:AppDesign,field:string) {
  return [...app.model.rules.flatMap(rule => [rule,...rule.conditions ?? [],...rule.when ?? []]),...app.model.steps.flatMap(step => step.when ?? [])]
    .filter(test => test.field === field && test.operator !== "present")
}

function comparison(field:AppField,value:unknown,test:{operator:string;value:string}) {
  if (test.operator === "eq" || test.operator === "ne") {
    const expected=field.kind === "int" ? Number(test.value) : field.kind === "bool" ? test.value === "true" : test.value
    return test.operator === "eq" ? value === expected : value !== expected
  }
  const left=Number(value),right=Number(test.value)
  return test.operator === "gt" ? left > right : test.operator === "ge" ? left >= right : test.operator === "lt" ? left < right : test.operator === "le" ? left <= right : false
}

function samples(field:AppField,app:AppDesign):unknown[] {
  if (field.kind === "bool") return [false,true]
  if (field.kind === "int") {
    const values=new Set<number>([1,0,-1])
    for (const test of comparisons(app,field.key)) {
      const limit=Number(test.value)
      if (Number.isSafeInteger(limit)) { values.add(limit); values.add(limit-1); values.add(limit+1) }
    }
    const candidates=[...values].filter(value => Number.isSafeInteger(value) && Math.abs(value) <= 1_000_000_000)
    const universal=app.model.rules.filter(rule => rule.on === "all" && (!rule.kind || rule.kind === "condition"))
    return candidates.filter(candidate => universal.every(rule => {
      const tests=[rule,...rule.conditions ?? []]
      if (!tests.every(test => test.field === field.key)) return true
      if ((rule.when ?? []).length && !rule.when!.every(test => test.field === field.key && comparison(field,candidate,test))) return true
      const matches=tests.map(test => comparison(field,candidate,test))
      return (rule.combine === "any" ? matches.some(Boolean) : matches.every(Boolean))
    })).sort((a,b) => a-b)
  }
  if (field.kind === "date") return ["2026-03-01","2026-03-02","2026-03-03"]
  const names=["Sample 1","Sample 2","Sample 3"]
  return names
}

function sampleValue(field:AppField,index:number,app:AppDesign):unknown {
  const domain=samples(field,app)
  const rank=Math.min(domain.length-1,Math.floor(index*(domain.length-1)/2))
  return domain[Math.max(0,rank)] ?? (field.kind === "int" ? 1 : field.kind === "bool" ? false : field.kind === "date" ? "2026-03-01" : `Sample ${index+1}`)
}
const quickKinds = ["field","total","count","list","instruction"] as const
const labelFor = (kind:string) => ({field:"Field value",total:"Whole-number total",count:"Record count",list:"Field values",instruction:"Instruction"}[kind] ?? "Page block")

function previewRows(app:AppDesign): BlockRow[] {
  const stages = [...new Set([app.model.initial,...app.model.steps.flatMap(step => [step.from,step.to])])]
  return Array.from({length:3},(_,index) => {
    const values:Record<string,unknown> = {stage:stages[index % stages.length] ?? app.model.initial}
    for (const field of app.model.fields) values[field.key] = sampleValue(field,index,app)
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
  const field = kind === "total" ? app.model.fields.find(candidate => candidate.kind === "int") : app.model.fields[0]
  return {key:safeKey(configured),label:labelFor(kind),kind:kind as PageBlock["kind"],field:kind === "count" || kind === "instruction" ? "" : field?.key ?? "",
    stage:"",text:kind === "instruction" ? "A concise instruction for this team." : ""}
}

function minimalDesign(layout:LayoutPreview,blocks:PageBlock[]):AppDesign {
  const steps:AppStep[] = layout.steps.map(step => ({key:step.id,label:step.label,from:step.from,to:step.to,role:"",independent:false,after:"record",
    ...(step.when.length ? {when:step.when as Comparison[]} : {})}))
  const fields:AppField[] = layout.fields.map(field => ({key:field.id,label:field.label,kind:field.kind as AppField["kind"],required:field.required}))
  return {id:"layout-preview",title:layout.title,space:"sample",accent:"indigo",size:3,kind:"records",model:{fields,roles:[],rules:[],initial:layout.initial,steps},pipeline:null,destinations:{},blocks}
}

function rawRows(layout:LayoutPreview):BlockRow[] {
  return layout.rows.map(row => ({id:row.id,values:Object.fromEntries(row.values.map(datum => {
    const field=layout.fields.find(candidate => candidate.id === datum.id)
    const value=field?.kind === "int" ? Number(datum.value) : field?.kind === "bool" ? datum.value === "true" : datum.value
    return [datum.id,value]
  }))}))
}

function conditionMatches(condition:LayoutCondition,values:Record<string,unknown>,fields:LayoutField[]) {
  const actual=values[condition.field]
  const field=fields.find(candidate => candidate.id === condition.field)
  if (!field || actual === undefined || actual === null) return false
  if (condition.operator === "present") return field.kind === "text" ? typeof actual === "string" && actual.trim() !== "" : field.required || (field.kind === "bool" ? actual === true : actual !== 0)
  const expected=field.kind === "int" ? Number(condition.value) : field.kind === "bool" ? condition.value === "true" : condition.value
  if (condition.operator === "eq") return actual === expected
  if (condition.operator === "ne") return actual !== expected
  const left=Number(actual),right=Number(expected)
  if (!Number.isFinite(left) || !Number.isFinite(right)) return false
  return condition.operator === "gt" ? left > right : condition.operator === "ge" ? left >= right : condition.operator === "lt" ? left < right : condition.operator === "le" ? left <= right : false
}

export function layoutPreview(app:AppDesign,item:string):LayoutPreview {
  const rows=previewRows(app),configured=app.blocks ?? [],ghost=ghostBlock(app,item,configured)
  const fields:LayoutField[]=app.model.fields.map(field => ({id:field.key,label:field.label,kind:field.kind,required:field.required}))
  const steps:LayoutStep[]=app.model.steps.map(step => ({id:step.key,label:step.label,from:step.from,to:step.to,
    when:(step.when ?? []).map(condition => ({field:condition.field,operator:condition.operator,value:condition.value}))}))
  const definitions=[...configured,...(ghost ? [ghost] : [])]
  const baseLayout={title:app.title,initial:app.model.initial,fields,steps,rows:[],blocks:[],facts:[],actions:[],quickAdds:[],selected:item,ghost:"",empty:false,subtitle:""}
  const preview=recordBlocks(minimalDesign(baseLayout,configured),rows,false,rows[0]?.id ?? "")
  const ghostValues=ghost ? recordBlocks(minimalDesign(baseLayout,[ghost]),rows,false,rows[0]?.id ?? "") : []
  const blocks:LayoutBlock[]=[...preview,...ghostValues].map(value => {
    const source=definitions.find(block => block.key === value.id)!
    const id=source.key === ghost?.key ? item : source.key
    return {...value,id,key:source.key,field:source.field,stage:source.stage,text:source.text,selected:id === item,location:source.kind === "field" ? "Record details" : "Queue and record"}
  })
  const sampleRows:LayoutRow[]=rows.map(row => ({id:row.id,title:String(row.values[app.titleField ?? app.model.fields[0]?.key ?? ""] ?? "Sample record"),
    stage:String(row.values.stage ?? ""),amount:String(row.values[app.summaryField ?? ""] ?? ""),reason:"Synthetic sample · select to inspect",selected:false,
    values:Object.entries(row.values).map(([id,value]) => ({id,value:String(value ?? "—")}))}))
  const quickAdds:LayoutQuickAdd[]=quickKinds.filter(kind => kind !== "total" || app.model.fields.some(field => field.kind === "int"))
    .map(kind => ({id:"+"+kind,label:labelFor(kind)}))
  return {title:app.title,subtitle:"Sample preview · values generated from field types",selected:item,initial:app.model.initial,fields,steps,blocks,rows:sampleRows,
    facts:[],actions:[],quickAdds,ghost:ghost?.kind ?? "",empty:configured.length === 0 && !ghost}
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
    else if (kind === "total" && layout.fields.find(candidate => candidate.id === field)?.kind !== "int") invalid="Choose a whole-number field for a total."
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
  const savedValues=recordBlocks(minimalDesign(layout,savedDefs),rows,false,recordKey)
  const ghostValues=selected && isNew && invalid === "" && edited ? recordBlocks(minimalDesign(layout,[edited]),rows,false,recordKey) : []
  const projected=new Map([...savedValues,...ghostValues].map(value => [value.id,value]))
  const blocks:LayoutBlock[]=layout.blocks.map(view => {
    const isSelected=view === selected
    const definition=isSelected && edited ? edited : view
    const value=projected.get(definition.key)
    return value ? {...value,id:view.id,key:definition.key,field:definition.field,stage:definition.stage,text:definition.text,selected:isSelected,location:definition.kind === "field" ? "Record details" : "Queue and record"} :
      {id:view.id,key:view.key,kind:edited?.kind ?? view.kind,label:edited?.label ?? view.label,value:"Unavailable",detail:invalid || "Choose a supported field before saving.",field:edited?.field ?? view.field,stage:edited?.stage ?? view.stage,text:edited?.text ?? view.text,selected:isSelected,location:view.kind === "field" ? "Record details" : "Queue and record"}
  })
  const facts:LayoutFact[]=layout.fields.slice(0,6).map(field => ({id:field.id,label:field.label,value:String(record?.values[field.id] ?? "—")}))
  const stage=String(record?.values.stage ?? "")
  const actions:LayoutAction[]=layout.steps.filter(step => step.from === stage && step.when.every(condition => conditionMatches(condition,record?.values ?? {},layout.fields)))
    .map(step => ({id:step.id,label:step.label}))
  return {blocks,rows:layout.rows.map(row => ({...row,selected:row.id === recordKey})),facts,actions,selectedRecord:recordKey}
}
