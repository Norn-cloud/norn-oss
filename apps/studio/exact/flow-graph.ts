import type { AppDesign, AppField, AppStep, Comparison, DataStep } from "./blueprint.ts"
import { conditionMatches } from "./record-model.ts"
import { pipelineTrace } from "./pipeline.ts"

export type FlowNode = {
  id: string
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

export type FlowEdge = { id: string; d: string; arrow: string; tone: string; active: boolean; label:string; labelX:number; labelY:number }
export type FlowGraph = { title: string; caption: string; width: number; height: number; selected: string; empty: boolean; canConnect: boolean; nodes: FlowNode[]; edges: FlowEdge[] }

const comparison = (condition: Comparison, app: AppDesign) => {
  const field = app.model.fields.find(item => item.key === condition.field)?.label ?? condition.field
  const operator: Record<string,string> = {eq:"=",ne:"≠",gt:">",ge:"≥",lt:"<",le:"≤",present:"has a value"}
  return `${field} ${operator[condition.operator] ?? condition.operator}${condition.operator === "present" ? "" : ` ${condition.value}`}`
}

const conditions = (values: Comparison[] | undefined, app: AppDesign) => values?.length ? values.map(value => comparison(value,app)).join(" · ") : ""
const node = (id: string,kind: FlowNode["kind"],title: string,detail: string,context: string,tone: string,x: number,y: number,width = 220,height = 72): FlowNode => ({id,kind,title,detail,context,tone,x,y,width,height})
export function workflowConnection(item: string, stages: string[]) {
  const match = /^connect\/([a-z][a-z0-9_]{0,23})\/([a-z][a-z0-9_]{0,23})$/.exec(item)
  if (!match || match[1] === match[2] || !stages.includes(match[1]) || !stages.includes(match[2])) return undefined
  return { from:match[1], to:match[2] }
}
const arrow = (tip: {x:number;y:number},direction: {x:number;y:number}) => {
  const length=Math.hypot(direction.x,direction.y)||1,x=direction.x/length,y=direction.y/length
  const base={x:tip.x-12*x,y:tip.y-12*y},side={x:-y*5,y:x*5}
  return `M${tip.x} ${tip.y} L${base.x+side.x} ${base.y+side.y} L${base.x-side.x} ${base.y-side.y} Z`
}
const edge = (id: string,from: FlowNode,to: FlowNode,tone: string,fromPort = 0,toPort = 0,active = false,label = "",labelX = 0,labelY = 0): FlowEdge => {
  let start: {x:number;y:number},end: {x:number;y:number},control: string,tangent: {x:number;y:number}
  if (from.x === to.x || from.kind === "source" || from.kind === "condition" || to.kind === "join") {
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
  return {id,tone,active,label,labelX,labelY,d:`M${start.x} ${start.y} ${control} ${end.x} ${end.y}`,arrow:arrow(end,tangent)}
}

function workflow(app: AppDesign,item: string,editable: boolean): FlowGraph {
  const steps = app.model.steps
  const stages = [...new Set([app.model.initial,...steps.flatMap(step => [step.from,step.to])])]
  const branchCount = new Map<string,number>()
  const incomingCount = new Map<string,number>()
  for (const step of steps) {
    branchCount.set(step.from,(branchCount.get(step.from) ?? 0)+1)
    incomingCount.set(step.to,(incomingCount.get(step.to) ?? 0)+1)
  }
  const stageHeight = new Map(stages.map(stage => [stage,Math.max(96,24+(Math.max(branchCount.get(stage) ?? 0,incomingCount.get(stage) ?? 0)-1)*18)]))
  const stageY = new Map<string,number>()
  let nextStageY=42
  for (const stage of stages) { stageY.set(stage,nextStageY); nextStageY+=stageHeight.get(stage)!+72 }
  const stageId = (stage: string) => stage === app.model.initial ? "@" : `path/${stage}`
  const nodes: FlowNode[] = stages.map(stage => node(stageId(stage),"state",stage,stage === app.model.initial ? "New record" : "Record stage",editable ? "Add branch" : "",stage === app.model.initial ? "indigo" : "sky",24,stageY.get(stage)!,252,stageHeight.get(stage)!))
  const roles = new Map(app.model.roles.map(role => [role.key,role.label]))
  const edges: FlowEdge[] = []
  const occupied: { y:number; height:number }[] = []
  const branchIndex = new Map<string,number>()
  const incomingIndex = new Map<string,number>()
  for (const step of steps) {
    const sourceY = stageY.get(step.from) ?? 36
    const targetY = stageY.get(step.to) ?? sourceY+154
    const n = branchIndex.get(step.from) ?? 0
    branchIndex.set(step.from,n+1)
    const incoming = incomingIndex.get(step.to) ?? 0
    incomingIndex.set(step.to,incoming+1)
    const branches = branchCount.get(step.from) ?? 1
    const arrivals = incomingCount.get(step.to) ?? 1
    const sourceCenter=sourceY+(stageHeight.get(step.from) ?? 96)/2
    const targetCenter=targetY+(stageHeight.get(step.to) ?? 96)/2
    const ideal = Math.max(36,Math.round((sourceCenter+targetCenter)/2 + (n-(branches-1)/2)*56))
    const persisted = app.model.rules.filter(rule => rule.on === step.key).map(rule => rule.label).join(" · ")
    const conditionsText = conditions(step.when,app)
    const context = [roles.get(step.role) ?? step.role,step.task === false ? "On record only" : "",step.independent ? "Independent review" : "",step.after === "queue" ? "Queue next work" : "Return to record",conditionsText || persisted].filter(Boolean).join(" · ")
    const detail = `${step.from} → ${step.to}`
    const lines = Math.ceil(step.label.length/22)+Math.ceil(detail.length/30)+Math.ceil(context.length/30)
    const height = Math.max(84,42+lines*17)
    const candidates = Array.from({length:steps.length*5+12},(_,slot)=>[Math.max(36,ideal-slot*18),Math.max(36,ideal+slot*18)]).flat().sort((a,b)=>Math.abs(a-ideal)-Math.abs(b-ideal))
    const y = candidates.find(candidate => occupied.every(previous => candidate+height+10 <= previous.y || previous.y+previous.height+10 <= candidate)) ?? (Math.max(36,...occupied.map(previous=>previous.y+previous.height+12)))
    occupied.push({y,height})
    const action = node(step.key,"action",step.label,detail,context,"violet",492,y,304,height)
    nodes.push(action)
    const source = nodes.find(candidate => candidate.id === stageId(step.from))!
    const target = nodes.find(candidate => candidate.id === stageId(step.to))!
    const fromPort=(n-(branches-1)/2)*18
    const toPort=(incoming-(arrivals-1)/2)*18
    const fullLabel=conditionsText ? `When ${conditionsText}` : "Always"
    const routeLabel=fullLabel.length>56 ? fullLabel.slice(0,53)+"…" : fullLabel
    edges.push(edge(`${step.key}/from`,source,action,"indigo",fromPort,0,step.key === item,routeLabel,300,y+height/2-12))
    edges.push(edge(`${step.key}/to`,action,target,"sky",0,toPort,step.key === item))
  }
  const last = Math.max(36,...nodes.map(candidate => candidate.y + candidate.height))
  const provisional = editable && workflowConnection(item,stages)
  let addY = last+24
  if (provisional) {
    const source = nodes.find(candidate => candidate.id === stageId(provisional.from))!
    const target = nodes.find(candidate => candidate.id === stageId(provisional.to))!
    const draft = node(item,"action","New step",provisional.from + " → " + provisional.to,"Unsaved connection","emerald",492,addY,304,98)
    nodes.push(draft)
    edges.push(edge(item+"/from",source,draft,"emerald",0,0,true,"From stage",300,addY+8))
    edges.push(edge(item+"/to",draft,target,"emerald",0,0,true,"To stage",300,addY+40))
    addY += draft.height+24
  }
  const add = node("+","add","Add transition","Create a new state change","","neutral",492,addY,304,76)
  if (editable) nodes.push(add)
  return {title:"Workflow",caption:"Follow each labeled route from its starting stage to the next stage",width:840,height:addY+(editable ? 94 : 0),selected:item,empty:editable && steps.length===0,canConnect:editable && stages.length>1,nodes,edges}
}

function pipeline(app: AppDesign,item: string,origin?: AppDesign): FlowGraph {
  const flow = app.pipeline!
  const steps: DataStep[] = flow.steps ?? []
  const nodes: FlowNode[] = []
  const edges: FlowEdge[] = []
  const feed = app.feed
  const branched = steps.some(step=>step.when?.length)
  const canvas = branched ? 736 : 520
  const width = 250, x = (canvas-width)/2, gap = 126, top = 28, start = feed ? top+44 : top
  const trace = app.sampleCsv ? pipelineTrace(app,app.sampleCsv) : undefined
  const sampleRows = trace?.rows ?? []
  const heldRows = sampleRows.filter(row => row.held)
  const selectedIndex = item === "records" ? flow.fields.length + steps.length :
    item.startsWith("field/") ? flow.fields.findIndex(mapping => `field/${mapping.field}` === item) :
    item.startsWith("step/") ? flow.fields.length + steps.findIndex(step => `step/${step.key}` === item) : -1
  let segment = 0
  const sourcePreview = trace ? `Mapping sample · ${sampleRows.length} rows · ${heldRows.length} held` : "Check or save a sample"
  const source = node("@","source",flow.name,`CSV source · key ${flow.keyColumn}`,sourcePreview,"indigo",feed ? x-121 : x,top,feed ? 234 : width,98)
  nodes.push(source)
  const view = origin?.views?.find(view => view.key === feed?.view)
  const linked = feed ? node("feed","source",origin?.title ?? feed.app,view?.label || "All readable records",
    feed.inbox ? "Review in My work" : "Review before import","emerald",x+137,top,234,98) : undefined
  if (linked) nodes.push(linked)
  let prev = source
  function connect(id:string,next:FlowNode,tone:string,active:boolean) {
    if (linked && prev === source) edges.push(edge("feed",linked,next,"emerald",0,56,active))
    edges.push(edge(id,prev,next,tone,0,linked && prev===source ? -56 : 0,active))
    nodes.push(next)
    prev=next
  }
  for (const [index,mapping] of flow.fields.entries()) {
    const field = app.model.fields.find(candidate => candidate.key === mapping.field)
    const example = sampleRows.find(row => row.mappings.some(item => item.field === mapping.field))?.mappings.find(item => item.field === mapping.field)
    const from = mapping.transform === "constant" ? "" : feed?.columns.find(column => column.column === mapping.column)?.field
    const label = origin?.model.fields.find(field => field.key === from)?.label ?? from
    const preview = example ? `CSV sample · ${example.input.slice(0,42)} → ${example.output.slice(0,42)}` :
      label && origin ? `${origin.title} · ${label}` : `Column mapping · ${mapping.transform}`
    const map = node(`field/${mapping.field}`,"mapping",field?.label ?? mapping.field,`${mapping.column} → ${mapping.field}`,preview,"violet",x,start+(index+1)*gap,width,98)
    connect(`map/${mapping.field}`,map,"violet",segment++ <= selectedIndex)
  }
  let nextY=start+(flow.fields.length+1)*gap
  for (const [index,step] of steps.entries()) {
    const field = app.model.fields.find(candidate => candidate.key === step.field)
    const detail = `${field?.label ?? step.field} · ${step.operation}`
    const configured = step.operation === "replace" ? `${step.value} → ${step.replacement}` : step.value
    const observed=sampleRows.flatMap(row=>row.steps.filter(item=>item.key===step.key))
    const stepExample=observed.find(item=>!item.skipped&&!item.error)
    const skipped=observed.filter(item=>item.skipped).length
    const heldHere=observed.filter(item=>item.error).length
    const ran=observed.length-skipped-heldHere
    const counts=trace&&step.when?.length ? `Saved sample · ${ran} ran · ${skipped} skipped · ${heldHere} held here` : ""
    const context = counts || (stepExample ? `Sample · ${stepExample.input.slice(0,26)} → ${stepExample.output.slice(0,26)}` : configured)
    const stepActive=segment++ <= selectedIndex
    const transformY=nextY
    if (step.when?.length) {
      const conditionId=`condition/${step.key}`,skipId=`skip/${step.key}`,joinId=`join/${step.key}`
      const gate=node(conditionId,"condition","Run this step?",conditions(step.when,app),"Match every condition","violet",x,transformY,width,96)
      const transform=node(`step/${step.key}`,"transform",step.label,detail,context,"amber",49,transformY+168,width,120)
      const skip=node(skipId,"condition","Skip this step",step.label,"Conditions do not match","neutral",canvas-49-width,transformY+168,width,120)
      const join=node(joinId,"join","Continue pipeline","Both paths rejoin here","","sky",x,transformY+350,width,72)
      connect(`gate/${step.key}`,gate,"violet",stepActive)
      edges.push(edge(`true/${step.key}`,gate,transform,"amber",-48,0,stepActive,"Yes · run",100,transformY+111))
      edges.push(edge(`false/${step.key}`,gate,skip,"neutral",48,0,stepActive,"No · skip",535,transformY+111))
      edges.push(edge(`run/${step.key}`,transform,join,"amber",0,-48,stepActive))
      edges.push(edge(`bypass/${step.key}`,skip,join,"neutral",0,48,stepActive))
      nodes.push(transform,skip,join)
      prev=join
      nextY=join.y+join.height+48
    } else {
      const transform=node(`step/${step.key}`,"transform",step.label,detail,context,"amber",x,transformY,width,98)
      connect(`data/${step.key}`,transform,"amber",stepActive)
      nextY=transformY+gap
    }
  }
  const recordPreview = trace ? `Mapping sample · ${sampleRows.length-heldRows.length} pass · ${heldRows.length} held` : "Preview only"
  const records = node("records","records","Typed records","Check rows and rules before saving",recordPreview,"emerald",x,nextY,width,98)
  connect("records",records,"emerald",item === "records")
  const addY = nextY+gap
  nodes.push(node("+","add","Add data step","Insert a transformation","","neutral",x,addY,width,68))
  nodes.push(node("?","test","Test mapping","Preview rows without writing","","indigo",x,addY+84,width,68))
  return {title:"Data pipeline",caption:"Source columns → typed fields → ordered transformations",width:canvas,height:addY+176,selected:item,empty:flow.fields.length===0,canConnect:false,nodes,edges}
}

export function workflowGraph(app: AppDesign,section: string,item: string,origin?: AppDesign,editable=true): FlowGraph {
  return section.toLowerCase() === "data" ? pipeline(app,item,origin) : workflow(app,item,editable)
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
    .map(field=>`${field.label} = ${String(values[field.key]).slice(0,32)}`).join(", ") || "unconditional"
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
  for (const step of outgoing) if (!reachable.has(step.from)) notes.push(`Transition ${step.label} starts at an unreachable stage (${stage}). Connect a route from ${app.model.initial}, or keep this as an intentional future stage.`)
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
