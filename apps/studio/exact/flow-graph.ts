import type { AppDesign, AppField, AppStep, Comparison } from "./blueprint.ts"
import { conditionMatches, stageLabel } from "./record-model.ts"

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

export type FlowEdge = { id: string; d: string; arrow: string; tone: string; active: boolean; label:string; labelX:number; labelY:number; startX:number; startY:number; endX:number; endY:number }
export type FlowFact = { label:string; value:string }
export type FlowGraph = { title: string; caption: string; facts: FlowFact[]; width: number; height: number; selected: string; empty: boolean; nodes: FlowNode[]; edges: FlowEdge[] }

const formatSampleValue = (value: unknown): string => {
  if (value === "" || value === undefined || value === null) return "(empty)"
  if (typeof value === "boolean") return value ? "Yes" : "No"
  return String(value).slice(0, 32)
}

const node = (id: string,kind: FlowNode["kind"],title: string,detail: string,context: string,tone: string,x: number,y: number,width = 220,height = 72,key = id): FlowNode => ({id,key,kind,title,detail,context,tone,x,y,width,height})
const arrow = (tip: {x:number;y:number},direction: {x:number;y:number}) => {
  const length=Math.hypot(direction.x,direction.y)||1,x=direction.x/length,y=direction.y/length
  const base={x:tip.x-12*x,y:tip.y-12*y},side={x:-y*5,y:x*5}
  return `M${tip.x} ${tip.y} L${base.x+side.x} ${base.y+side.y} L${base.x-side.x} ${base.y-side.y} Z`
}
const edge = (id: string,from: FlowNode,to: FlowNode,tone: string,fromPort = 0,toPort = 0,active = false,label = "",labelX = 0,labelY = 0): FlowEdge => {
  let start: {x:number;y:number},end: {x:number;y:number},control: string,tangent: {x:number;y:number}
  if (from.x === to.x) {
    start={x:from.x+from.width/2+fromPort,y:from.y+from.height}; end={x:to.x+to.width/2+toPort,y:to.y-9}
    const bend=Math.max(26,(end.y-start.y)*0.42)
    control=`C${start.x} ${start.y+bend} ${end.x} ${end.y-bend}`; tangent={x:0,y:1}
  } else if (from.x < to.x) {
    start={x:from.x+from.width,y:from.y+from.height/2+fromPort}; end={x:to.x-9,y:to.y+to.height/2+toPort}
    const bend=Math.max(34,(end.x-start.x)*0.45)
    control=`C${start.x+bend} ${start.y} ${end.x-bend} ${end.y}`; tangent={x:1,y:0}
  } else {
    start={x:from.x,y:from.y+from.height/2+fromPort}; end={x:to.x+to.width+9,y:to.y+to.height/2+toPort}
    const bend=Math.max(34,(start.x-end.x)*0.45)
    control=`C${start.x-bend} ${start.y} ${end.x+bend} ${end.y}`; tangent={x:-1,y:0}
  }
  return {id,tone,active,label,labelX,labelY,startX:start.x,startY:start.y,endX:end.x,endY:end.y,d:`M${start.x} ${start.y} ${control} ${end.x} ${end.y}`,arrow:arrow(end,tangent)}
}

function candidates(field:AppField,conditions:Comparison[]):unknown[] {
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
    const candidate=candidates(field,relevant).find(value=>relevant.every(condition=>conditionMatches(value,field,condition)))
    if (candidate===undefined) return undefined
    values[field.key]=candidate
  }
  return values
}

function exampleText(app:AppDesign,values:Record<string,unknown>) {
  return app.model.fields.filter(field=>Object.hasOwn(values,field.key)).slice(0,3)
    .map(field=>`${field.label} = ${formatSampleValue(values[field.key])}`).join(", ") || "unconditional"
}

export function workflowDiagnostics(app:AppDesign,stage:string):string[] {
  const steps=app.model.steps
  const outgoing=steps.filter(step=>step.from===stage)
  const notes:string[]=[]
  if (!outgoing.length) notes.push("No outgoing transitions are defined. This stage is currently a stopping point.")
  for (const step of outgoing) {
    if (!step.role || !app.model.roles.some(role=>role.key===step.role)) notes.push(`Transition ${step.label} has no assigned duty. Choose an existing role.`)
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
    const used=app.model.fields.filter(field=>conditions.some(condition=>condition.field===field.key))
    let checks=1
    for (const field of used) checks*=candidates(field,conditions.filter(condition=>condition.field===field.key)).length
    if (checks>4096) notes.push("Branch coverage is unclear: the candidate space exceeds this preview's analysis bound.")
    else {
      const options=used.map(field=>candidates(field,conditions.filter(condition=>condition.field===field.key)))
      let gap:Record<string,unknown>|undefined
      const explore=(index:number,values:Record<string,unknown>):boolean=>{
        if (index===used.length) { if (!outgoing.some(step=>(step.when ?? []).every(condition=>conditionMatches(values[condition.field],app.model.fields.find(field=>field.key===condition.field)!,condition)))) { gap={...values}; return true } return false }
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
  const edges:FlowEdge[]=[]
  const nodes=states.map((state,i)=>node(base+"/state/"+state,"state",stageLabel(state),state===initial?"Initial state":"State","",state===initial?"indigo":"sky",24,24+160*i,252,116,state))
  const positions=new Map(nodes.map(n=>[n.key,n]))
  for (const [i,t] of transitions.entries()) {
    const source=positions.get(t.from), target=positions.get(t.to)
    if (!source || !target) throw Error("Unknown transition state.")
    const id=base+"/transition/"+i
    const action=node(id,"action",t.action,t.from+" → "+t.to,t.refusal,"violet",442,24+160*i,304,132)
    nodes.push(action)
    edges.push(edge(id+"/from",source,action,"neutral",0,-14,selected===id),edge(id+"/to",action,target,"neutral",14,0,selected===id))
  }
  return {title:"Lifecycle",caption:initial,facts:transitions.map(t=>({label:t.action,value:t.from+" → "+t.to})),width:780,height:Math.max(states.length,transitions.length)*160+40,selected,empty:false,nodes,edges}
}
