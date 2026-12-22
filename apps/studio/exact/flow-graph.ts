import type { AppDesign, AppField, AppStep, Comparison } from "./blueprint.ts"
import { isTyped, typedSamples, typedText } from "./record-fields.ts"
import { matchesRecord, stageLabel } from "./record-model.ts"
import { layoutFlow, type FlowStep } from "./flow-layout.ts"

export type FlowNode = {
  id: string
  key: string
  kind: "state" | "action" | "source" | "mapping" | "transform" | "condition" | "join" | "records" | "add" | "test"
  title: string
  detail: string
  context: string
  tone: string
  x: number
  y: number
  width: number
  height: number
}

export type FlowEdge = { id: string; d: string; arrow: string; tone: string; active: boolean; label:string; labelX:number; labelY:number; labelSpan:number; startX:number; startY:number; endX:number; endY:number }
export type FlowFact = { label:string; value:string }
export type FlowGraph = { title: string; caption: string; facts: FlowFact[]; width: number; height: number; selected: string; empty: boolean; nodes: FlowNode[]; edges: FlowEdge[] }

const formatSampleValue = (value: unknown): string => {
  if (value === "" || value === undefined || value === null) return "(empty)"
  if (typeof value === "boolean") return value ? "Yes" : "No"
  return String(value).slice(0, 32)
}

const node = (id: string,kind: FlowNode["kind"],title: string,detail: string,context: string,tone: string,x: number,y: number,width = 220,height = 72,key = id): FlowNode => ({id,key,kind,title,detail,context,tone,x,y,width,height})
const cardHeight = (title:string,detail:string,context:string,width:number) => {
  const lines = (value:string,available:number) => {
    if (!value) return 0
    const charWidth = /[\u0600-\u06FF\u0750-\u077F\u08A0-\u08FF]/.test(value) ? 9 : 7.5
    return Math.max(1,Math.ceil(value.length/Math.max(10,Math.floor(available/charWidth))))
  }
  const titleLines=Math.max(1,lines(title,width-68)),detailLines=Math.max(1,lines(detail,width-68)),contextLines=context ? lines(context,width-48) : 0
  return Math.max(92,26+8+Math.max(28,titleLines*22+detailLines*19)+(contextLines ? 8+contextLines*19 : 0)+24)
}

const stageWidth = 204, actionWidth = 236
const snugHeight = (title:string,detail:string,context:string,width:number) => Math.max(68,cardHeight(title,detail,context,width)-36)
function placed(nodes: FlowNode[],steps: { step:FlowStep; card:FlowNode }[]) {
  const plan = layoutFlow(nodes,steps.map(({step}) => step))
  const all = [...nodes,...steps.map(({card}) => card)].map(card => ({...card,...plan.places.get(card.id)!}))
  return {nodes:all,edges:plan.edges,width:plan.width,height:plan.bottom+28}
}

const chosen=(field:AppField,values:Record<string,unknown>)=>values[field.key]
const names=(condition:Comparison,key:string)=>condition.field===key || (!!condition.other && condition.value===key)

function candidates(field:AppField,tests:Comparison[]):unknown[] {
  const conditions=tests.filter(test=>!test.other)
  if (isTyped(field)) return typedSamples(field,conditions.flatMap(test=>test.value || []))
  if (field.kind === "bool") return [false,true]
  if (field.kind === "int") {
    const values=new Set<number>([0,1,-1])
    for (const condition of conditions) {
      const value=Number(condition.value)
      if (Number.isSafeInteger(value) && Math.abs(value)<=1_000_000_000) for (const candidate of [value-1,value,value+1])
        if (Number.isSafeInteger(candidate) && Math.abs(candidate)<=1_000_000_000) values.add(candidate)
    }
    return [...values].sort((a,b)=>a-b)
  }
  if (field.kind === "date") {
    const values=new Set(conditions.map(condition=>condition.value))
    for (let day=1;day<=conditions.length+2;day++) {
      const candidate=`2026-01-${String(day).padStart(2,"0")}`
      if (!values.has(candidate)) { values.add(candidate); if (values.size>conditions.length) break }
    }
    return [...values]
  }
  const values=new Set<string>(["",...conditions.map(condition=>condition.value)])
  let sample="Example"
  while (values.has(sample)) sample += " value"
  values.add(sample)
  return [...values]
}

function sampleFor(fields:AppField[],conditions:Comparison[]):Record<string,unknown>|undefined {
  const values:Record<string,unknown>={}
  for (const field of fields) {
    const relevant=conditions.filter(condition=>condition.field===field.key)
    const candidate=candidates(field,relevant).find(value=>relevant.every(condition=>condition.other || matchesRecord(fields,{[field.key]:value},condition,chosen)))
    if (candidate===undefined) return undefined
    values[field.key]=candidate
  }
  if (conditions.some(condition=>condition.other && !matchesRecord(fields,values,condition,chosen))) return undefined
  return values
}

function exampleText(app:AppDesign,values:Record<string,unknown>) {
  return app.model.fields.filter(field=>Object.hasOwn(values,field.key)).slice(0,3)
    .map(field=>`${field.label} = ${formatSampleValue(isTyped(field) ? typedText(field,values[field.key]) : values[field.key])}`).join(", ") || "unconditional"
}

export function workflowDiagnostics(app:AppDesign,stage:string):string[] {
  const steps=app.model.steps
  const outgoing=steps.filter(step=>step.from===stage)
  const notes:string[]=[]
  if (!outgoing.length) notes.push("No outgoing transitions are defined. This stage is currently a stopping point.")
  for (const step of outgoing) {
    if (!step.role || !app.model.roles.some(role=>role.key===step.role)) notes.push(`Transition ${step.label} has no assigned role. Choose an existing role.`)
  }
  const reachable=new Set<string>([app.model.initial])
  for (let pass=0;pass<steps.length;pass++) for (const step of steps) if (reachable.has(step.from)) reachable.add(step.to)
  if (outgoing.length > 0 && !reachable.has(stage)) {
    notes.push(`Stage ${stageLabel(stage)} is an unreachable stage. Connect a route from ${stageLabel(app.model.initial)}, or keep this as an intentional future stage.`)
  }
  const pairs:Array<[AppStep,AppStep]>=[]
  for (let left=0;left<outgoing.length;left++) for (let right=left+1;right<outgoing.length;right++) pairs.push([outgoing[left]!,outgoing[right]!])
  for (const [left,right] of pairs.slice(0,6)) {
    const conditions=[...(left.when ?? []),...(right.when ?? [])]
    const sample=sampleFor(app.model.fields,conditions)
    if (sample) notes.push(`Possible branch overlap: ${left.label} and ${right.label} both match ${exampleText(app,sample)}. Add distinguishing conditions, or keep these as intentional parallel options.`)
  }
  if (pairs.length>6) notes.push("Additional branch pairs were not analyzed in this preview.")
  if (outgoing.length>1 && outgoing.every(step=>(step.when ?? []).length>0)) {
    const conditions=outgoing.flatMap(step=>step.when ?? [])
    const used=app.model.fields.filter(field=>conditions.some(condition=>names(condition,field.key)))
    let checks=1
    for (const field of used) checks*=candidates(field,conditions.filter(condition=>condition.field===field.key)).length
    if (checks>4096) notes.push("Branch coverage is unclear: the candidate space exceeds this preview's analysis bound.")
    else {
      const options=used.map(field=>candidates(field,conditions.filter(condition=>condition.field===field.key)))
      let gap:Record<string,unknown>|undefined
      const explore=(index:number,values:Record<string,unknown>):boolean=>{
        if (index===used.length) { if (!outgoing.some(step=>(step.when ?? []).every(condition=>matchesRecord(app.model.fields,values,condition,chosen)))) { gap={...values}; return true } return false }
        const field=used[index]!
        for (const value of options[index]!) { values[field.key]=value; if (explore(index+1,values)) return true }
        delete values[field.key]
        return false
      }
      if (explore(0,{})) notes.push(`Possible branch gap: no listed transition matches ${exampleText(app,gap!)}. Add a fallback branch or broaden a condition.`)
      else notes.push("No uncovered example appeared in the bounded branch sample. This is static guidance, not an authorization or exhaustive proof.")
    }
  }
  return notes.slice(0,8)
}

export function lifecycleGraph(base:string,states:string[],initial:string,transitions:{from:string;to:string;action:string;refusal:string}[],selected:string):FlowGraph {
  const nodes=states.map(state=>node(base+"/state/"+state,"state",stageLabel(state),state===initial?"Initial state":"State","",state===initial?"indigo":"sky",0,0,stageWidth,snugHeight(stageLabel(state),"State","",stageWidth),state))
  const steps=transitions.map((t,i)=>{
    if (!states.includes(t.from) || !states.includes(t.to)) throw Error("Unknown transition state.")
    const id=base+"/transition/"+i,detail=t.from+" → "+t.to
    const card=node(id,"action",t.action,detail,t.refusal,"violet",0,0,actionWidth,snugHeight(t.action,detail,t.refusal,actionWidth))
    return {card,step:{id,width:card.width,height:card.height,from:base+"/state/"+t.from,to:base+"/state/"+t.to,label:"",active:selected===id}}
  })
  return {title:"Lifecycle",caption:initial,facts:transitions.map(t=>({label:t.action,value:t.from+" → "+t.to})),...placed(nodes,steps),selected,empty:false}
}
