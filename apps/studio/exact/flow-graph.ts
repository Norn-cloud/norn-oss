import { formatNotice } from "./behavior-locale.ts"
import type { AppDesign, AppField, AppStep, Comparison, DataStep, FieldMap } from "./blueprint.ts"
import { conditionMatches, stageLabel } from "./record-model.ts"
import { pipelineTrace } from "./pipeline.ts"

export type FlowNode = {
  id: string
  key?: string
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
export type FlowGraph = { title: string; caption: string; facts: FlowFact[]; width: number; height: number; selected: string; empty: boolean; canConnect: boolean; nodes: FlowNode[]; edges: FlowEdge[] }

const transformLabels: Record<FieldMap["transform"], string> = {
  copy: "Copy",
  trim: "Trim spaces",
  upper: "Uppercase",
  lower: "Lowercase",
  constant: "Fixed value",
}

const operationLabels: Record<DataStep["operation"], string> = {
  trim: "Trim spaces",
  upper: "Uppercase",
  lower: "Lowercase",
  replace: "Replace",
  prefix: "Add a prefix",
  suffix: "Add a suffix",
  require: "Require value",
  reject: "Reject value",
  copy: "Copy field",
}

const formatSampleValue = (value: unknown): string => {
  if (value === "" || value === undefined || value === null) return "(empty)"
  if (typeof value === "boolean") return value ? "Yes" : "No"
  return String(value).slice(0, 32)
}

const comparison = (condition: Comparison, app: AppDesign) => {
  const field = app.model.fields.find(item => item.key === condition.field)
  const fieldName = field?.label ?? stageLabel(condition.field)
  const operator: Record<string,string> = {eq:"=",ne:"≠",gt:">",ge:"≥",lt:"<",le:"≤",present:"has a value"}
  if (condition.operator === "present") return `${fieldName} ${operator.present}`
  const rendered = field?.kind === "bool"
    ? (condition.value === "true" ? "Yes" : condition.value === "false" ? "No" : condition.value)
    : condition.value === "" ? "(empty)" : condition.value
  return `${fieldName} ${operator[condition.operator] ?? condition.operator} ${rendered}`
}

const conditions = (values: Comparison[] | undefined, app: AppDesign) => values?.length ? values.map(value => comparison(value,app)).join(" · ") : ""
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
export function workflowConnection(item: string, stages: string[]) {
  const match = /^connect\/([a-z][a-z0-9_]{0,23})\/([a-z][a-z0-9_]{0,23})$/.exec(item)
  if (!match?.[1] || !match[2] || match[1] === match[2] || !stages.includes(match[1]) || !stages.includes(match[2])) return undefined
  return { from:match[1], to:match[2] }
}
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

const labelWidth = 90, labelHeight = 28
const labelFits = (x:number,y:number,cards:FlowNode[]) => x >= 4 && y >= 4 && cards.every(card => x+labelWidth <= card.x || x >= card.x+card.width || y+labelHeight <= card.y || y >= card.y+card.height)
function branchLabel(gate: FlowNode,port: number,direction: number,cards: FlowNode[],branch?: FlowEdge): { x:number; y:number } {
  const beside = { x:direction > 0 ? gate.x+gate.width+6 : gate.x-labelWidth-6, y:gate.y+gate.height/2+port-labelHeight/2 }
  const corner = { x:direction > 0 ? gate.x+gate.width-labelWidth : gate.x, y:port < 0 ? gate.y-labelHeight-6 : gate.y+gate.height+6 }
  const centered = { x:gate.x+Math.round((gate.width-labelWidth)/2), y:port < 0 ? gate.y-labelHeight-6 : gate.y+gate.height+6 }
  const midpoint = branch
    ? { x:Math.round((branch.startX+branch.endX)/2-labelWidth/2), y:Math.round((branch.startY+branch.endY)/2-labelHeight/2) }
    : corner
  const found = [beside,corner,midpoint,centered].find(place => labelFits(place.x,place.y,cards))
  return found ?? { x:Math.max(4,corner.x), y:Math.max(4,corner.y) }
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
  const stageHeight = new Map(stages.map(stage => {
    const title = stageLabel(stage)
    const detail = stage === app.model.initial ? "New record" : "Record stage"
    return [stage,Math.max(96,cardHeight(title,detail,"",252),28+(Math.max(branchCount.get(stage) ?? 0,incomingCount.get(stage) ?? 0)-1)*20)]
  }))
  const stageY = new Map<string,number>()
  let nextStageY=42
  for (const stage of stages) { stageY.set(stage,nextStageY); nextStageY+=stageHeight.get(stage)!+72 }
  const stageId = (stage: string) => stage === app.model.initial ? "@" : `path/${stage}`
  const nodes: FlowNode[] = stages.map(stage => node(
    stageId(stage),"state",stageLabel(stage),stage === app.model.initial ? "New record" : "Record stage","",
    stage === app.model.initial ? "indigo" : "sky",24,stageY.get(stage)!,252,stageHeight.get(stage)!,stage,
  ))
  const roles = new Map(app.model.roles.map(role => [role.key,role.label]))
  const edges: FlowEdge[] = []
  const occupied: { y:number; height:number }[] = []
  const placedLabels: { y:number; height:number }[] = []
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
    const roleLabel = roles.get(step.role) ?? stageLabel(step.role)
    const context = [roleLabel,step.task === false ? "On record only" : "",step.independent ? "Independent review" : "",app.destinations[app.source+"."+step.key] === "queue" ? "Queue next work" : "Return to record",conditionsText || persisted].filter(Boolean).join(" · ")
    const detail = `${stageLabel(step.from)} → ${stageLabel(step.to)}`
    const height = cardHeight(step.label,detail,context,304)
    const candidates = Array.from({length:steps.length*5+12},(_,slot)=>[Math.max(36,ideal-slot*18),Math.max(36,ideal+slot*18)]).flat().sort((a,b)=>Math.abs(a-ideal)-Math.abs(b-ideal))
    const y = candidates.find(candidate => occupied.every(previous => candidate+height+10 <= previous.y || previous.y+previous.height+10 <= candidate)) ?? (Math.max(36,...occupied.map(previous=>previous.y+previous.height+12)))
    occupied.push({y,height})
    const action = node(step.key,"action",step.label,detail,context,"violet",492,y,304,height,step.key)
    nodes.push(action)
    const source = nodes.find(candidate => candidate.id === stageId(step.from))!
    const target = nodes.find(candidate => candidate.id === stageId(step.to))!
    const fromPort=(n-(branches-1)/2)*18
    const toPort=(incoming-(arrivals-1)/2)*18
    const entry=sourceCenter <= targetCenter ? -12 : 12
    const routeLabel = conditionsText ? `${roleLabel} · ${conditionsText}` : roleLabel
    const fromEdge = edge(`${step.key}/from`,source,action,"neutral",fromPort,entry,step.key === item)
    if (routeLabel) {
      const idealLabelY = Math.max(12,Math.round((fromEdge.startY+fromEdge.endY)/2-labelHeight/2))
      const labelCandidates = Array.from({length:steps.length*4+12},(_,slot)=>[Math.max(12,idealLabelY-slot*16),Math.max(12,idealLabelY+slot*16)]).flat().sort((a,b)=>Math.abs(a-idealLabelY)-Math.abs(b-idealLabelY))
      const labelY = labelCandidates.find(candidate => placedLabels.every(prev => candidate+labelHeight+6 <= prev.y || prev.y+prev.height+6 <= candidate))
        ?? (Math.max(12,...placedLabels.map(prev => prev.y+prev.height+8)))
      placedLabels.push({y:labelY,height:labelHeight})
      fromEdge.label = routeLabel
      fromEdge.labelX = 310
      fromEdge.labelY = labelY
    }
    edges.push(fromEdge)
    edges.push(edge(`${step.key}/to`,action,target,"neutral",-entry,toPort,step.key === item))
  }
  const last = Math.max(36,...nodes.map(candidate => candidate.y + candidate.height))
  const provisional = editable && workflowConnection(item,stages)
  let addY = last+24
  if (provisional) {
    const source = nodes.find(candidate => candidate.id === stageId(provisional.from))!
    const target = nodes.find(candidate => candidate.id === stageId(provisional.to))!
    const draftDetail = `${stageLabel(provisional.from)} → ${stageLabel(provisional.to)}`
    const draft = node(item,"action","New step",draftDetail,"Unsaved connection","emerald",492,addY,304,cardHeight("New step",draftDetail,"Unsaved connection",304),item)
    nodes.push(draft)
    const entry=source.y <= target.y ? -12 : 12
    edges.push(edge(item+"/from",source,draft,"neutral",0,entry,true))
    edges.push(edge(item+"/to",draft,target,"neutral",-entry,0,true))
    addY += draft.height+24
  }
  const add = node("+","add","Add transition","Create a new state change","","neutral",492,addY,304,cardHeight("Add transition","Create a new state change","",304),"+")
  if (editable) nodes.push(add)
  const maxBottom = Math.max(
    36,
    ...nodes.map(candidate => candidate.y + candidate.height),
    ...edges.filter(candidate => candidate.label !== "").map(candidate => candidate.labelY + labelHeight),
  )
  return {title:"Workflow",facts:[],caption:"Follow each labeled route from its starting stage to the next stage",width:840,height:maxBottom+48,selected:item,empty:editable && steps.length===0,canConnect:editable && stages.length>1,nodes,edges}
}

function pipeline(app: AppDesign,item: string,origin?: AppDesign): FlowGraph {
  const flow = app.pipeline!
  const steps: DataStep[] = flow.steps ?? []
  const nodes: FlowNode[] = []
  const edges: FlowEdge[] = []
  const gates: { key:string; gate:FlowNode; direction:number }[] = []
  const feed = app.feed
  const columns = 4, width = 224, pitch = 304, left = 32
  const view = origin?.views?.find(view => view.key === feed?.view)
  const linkedTitle=origin?.title ?? feed?.app ?? ""
  const linkedDetail=view?.label || "All readable records"
  const linkedContext=feed?.inbox ? "Review in My work" : "Review before import"
  const linkedHeight = feed ? cardHeight(linkedTitle,linkedDetail,linkedContext,width) : 0
  let row = 0, rowY = feed ? Math.max(144,24+linkedHeight+28) : 24, direction = 1, firstColumn = 0, slot = 1
  let bottom = rowY
  const trace = app.sampleCsv ? pipelineTrace(app,app.sampleCsv) : undefined
  const sampleRows = trace?.rows ?? []
  const heldRows = sampleRows.filter(row => row.held)
  const selectedIndex = item === "records" ? flow.fields.length + steps.length :
    item.startsWith("field/") ? flow.fields.findIndex(mapping => `field/${mapping.field}` === item) :
    item.startsWith("step/") ? flow.fields.length + steps.findIndex(step => `step/${step.key}` === item) : -1
  const sourcePreview = trace ? `Mapping sample · ${sampleRows.length} rows · ${heldRows.length} held` : "Check or save a sample"
  const sourceTitle=flow.name,sourceDetail=`CSV source · key ${flow.keyColumn}`
  const source = node("@","source",sourceTitle,sourceDetail,sourcePreview,"indigo",left+firstColumn*pitch,rowY,width,cardHeight(sourceTitle,sourceDetail,sourcePreview,width),"@")
  nodes.push(source)
  bottom=Math.max(bottom,source.y+source.height)
  const linked = feed ? node("feed","source",linkedTitle,linkedDetail,linkedContext,"indigo",left,24,width,linkedHeight,"feed") : undefined
  if (linked) {
    nodes.push(linked)
    bottom=Math.max(bottom,linked.y+linked.height)
  }
  let previous = source
  let segment = 0
  const cell = () => {
    const nextColumn = firstColumn + direction * slot
    if (nextColumn < 0 || nextColumn >= columns) {
      row++
      rowY = Math.max(rowY + 216, bottom + 48)
      direction = -direction
      firstColumn = direction > 0 ? 0 : columns - 1
      slot = 0
    }
    const column = firstColumn + direction*slot++
    return { column, x:left+column*pitch, y:rowY }
  }
  const traceByField = new Map(flow.fields.map(mapping => [mapping.field,
    sampleRows.find(row => row.mappings.some(item => item.field === mapping.field))?.mappings.find(item => item.field === mapping.field)]))
  for (const mapping of flow.fields) {
    const position=cell()
    const field = app.model.fields.find(candidate => candidate.key === mapping.field)
    const example = traceByField.get(mapping.field)
    const from = mapping.transform === "constant" ? "" : feed?.columns.find(column => column.column === mapping.column)?.field
    const label = origin?.model.fields.find(field => field.key === from)?.label ?? (from ? stageLabel(from) : "")
    const transformLabel = transformLabels[mapping.transform] ?? stageLabel(mapping.transform)
    const preview = example ? `CSV sample · ${formatSampleValue(example.input)} → ${formatSampleValue(example.output)}` :
      label && origin ? `${origin.title} · ${label}` : `Column mapping · ${transformLabel}`
    const targetLabel = field?.label ?? stageLabel(mapping.field)
    const sourceLabel = mapping.transform === "constant"
      ? (mapping.column ? `Fixed value “${mapping.column}”` : "Fixed value")
      : (label || stageLabel(mapping.column))
    const detail = sourceLabel === targetLabel
      ? `${sourceLabel} · ${transformLabel}`
      : `${sourceLabel} → ${targetLabel}`
    const map = node(`field/${mapping.field}`,"mapping",targetLabel,detail,preview,"sky",position.x,position.y,width,cardHeight(targetLabel,detail,preview,width),mapping.field)
    const sourcePath=segment <= selectedIndex || (item === "@" && segment === 0)
    edges.push(edge(`map/${mapping.field}`,previous,map,"neutral",0,0,sourcePath))
    if (linked && from)
      edges.push(edge(`feed/${mapping.field}`,linked,map,"neutral",0,-36,segment <= selectedIndex || item === "feed"))
    segment++
    nodes.push(map)
    previous=map
    bottom=Math.max(bottom,map.y+map.height)
  }
  for (const step of steps) {
    const field = app.model.fields.find(candidate => candidate.key === step.field)
    const targetLabel = field?.label ?? stageLabel(step.field)
    const operationLabel = operationLabels[step.operation] ?? stageLabel(step.operation)
    const detail = `${targetLabel} · ${operationLabel}`
    const copySource = step.operation === "copy"
      ? (app.model.fields.find(candidate => candidate.key === step.value)?.label ?? stageLabel(step.value))
      : ""
    const configured = step.operation === "replace"
      ? `${formatSampleValue(step.value)} → ${formatSampleValue(step.replacement)}`
      : step.operation === "copy"
        ? `${copySource} → ${targetLabel}`
        : step.value
    const observed=sampleRows.flatMap(row=>row.steps.filter(item=>item.key===step.key))
    const stepExample=observed.find(item=>!item.skipped&&!item.error)
    const skipped=observed.filter(item=>item.skipped).length
    const heldHere=observed.filter(item=>item.error).length
    const ran=observed.length-skipped-heldHere
    const counts=trace&&step.when?.length ? `Saved sample · ${ran} ran · ${skipped} skipped · ${heldHere} held here` : ""
    const context = counts || (stepExample ? `Sample · ${formatSampleValue(stepExample.input)} → ${formatSampleValue(stepExample.output)}` : configured)
    const stepActive=segment++ <= selectedIndex
    const stepTone=heldHere ? "rose" : "violet"
    if (step.when?.length) {
      if (slot > 0) {
        row++
        rowY = bottom + 64
        direction = -1
        firstColumn = columns-1
        slot = 0
      }
      const previousColumn=Math.max(0,Math.min(columns-1,Math.round((previous.x-left)/pitch)))
      const branchDirection=previousColumn < 2 ? 1 : -1
      const gateColumn=previousColumn
      const branchColumn=gateColumn+branchDirection
      const joinColumn=branchColumn+branchDirection
      const transformHeight = cardHeight(step.label,detail,context,width)
      const skipY = Math.max(rowY+240,rowY+transformHeight+36)
      const gateY = Math.round((rowY+skipY)/2)
      const gateTitle="Run this step?",gateDetail=conditions(step.when,app),gateContext="Match every condition"
      const gate=node(`condition/${step.key}`,"condition",gateTitle,gateDetail,gateContext,"amber",left+gateColumn*pitch,gateY,width,cardHeight(gateTitle,gateDetail,gateContext,width),step.key)
      const transform=node(`step/${step.key}`,"transform",step.label,detail,context,stepTone,left+branchColumn*pitch,rowY,width,transformHeight,step.key)
      const skipTitle="Skip this step",skipDetail=step.label,skipContext="Conditions do not match"
      const skip=node(`skip/${step.key}`,"condition",skipTitle,skipDetail,skipContext,"neutral",left+branchColumn*pitch,skipY,width,cardHeight(skipTitle,skipDetail,skipContext,width),step.key)
      const joinTitle="Continue pipeline",joinDetail="Both paths rejoin here"
      const join=node(`join/${step.key}`,"join",joinTitle,joinDetail,"","neutral",left+joinColumn*pitch,gateY,width,cardHeight(joinTitle,joinDetail,"",width),step.key)
      edges.push(edge(`gate/${step.key}`,previous,gate,"neutral",0,0,stepActive))
      edges.push(edge(`true/${step.key}`,gate,transform,"emerald",-38,0,stepActive))
      edges.push(edge(`false/${step.key}`,gate,skip,"amber",38,0,stepActive))
      gates.push({key:step.key,gate,direction:branchDirection})
      edges.push(edge(`run/${step.key}`,transform,join,"neutral",0,-38,stepActive))
      edges.push(edge(`bypass/${step.key}`,skip,join,"neutral",0,38,stepActive))
      nodes.push(gate,transform,skip,join)
      previous=join
      bottom=Math.max(bottom,gate.y+gate.height,transform.y+transform.height,skip.y+skip.height,join.y+join.height)
      row++
      rowY=bottom+64
      firstColumn=joinColumn
      direction=joinColumn < 2 ? 1 : -1
      slot=0
    } else {
      const position=cell()
      const transform=node(`step/${step.key}`,"transform",step.label,detail,context,stepTone,position.x,position.y,width,cardHeight(step.label,detail,context,width),step.key)
      edges.push(edge(`data/${step.key}`,previous,transform,"neutral",0,0,stepActive))
      nodes.push(transform)
      previous=transform
      bottom=Math.max(bottom,transform.y+transform.height)
    }
  }
  const recordPosition=cell()
  const recordPreview = trace ? `Mapping sample · ${sampleRows.length-heldRows.length} pass · ${heldRows.length} held` : "Preview only"
  const recordsTitle="Typed records",recordsDetail="Check rows and rules before saving"
  const records = node("records","records",recordsTitle,recordsDetail,recordPreview,heldRows.length ? "amber" : "emerald",recordPosition.x,recordPosition.y,width,cardHeight(recordsTitle,recordsDetail,recordPreview,width),"records")
  edges.push(edge("records",previous,records,"neutral",0,0,item === "records"))
  nodes.push(records)
  bottom=Math.max(bottom,records.y+records.height)
  const addPosition=cell()
  const addNode = node("+","add","Add data step","Insert a transformation","","neutral",addPosition.x,addPosition.y,width,cardHeight("Add data step","Insert a transformation","",width),"+")
  nodes.push(addNode)
  bottom=Math.max(bottom,addNode.y+addNode.height)
  const testPosition=cell()
  const testNode = node("?","test","Test mapping","Preview rows without writing","","neutral",testPosition.x,testPosition.y,width,cardHeight("Test mapping","Preview rows without writing","",width),"?")
  nodes.push(testNode)
  bottom=Math.max(bottom,testNode.y+testNode.height)
  for (const {key,gate,direction} of gates) for (const [id,port,label] of [[`true/${key}`,-38,"Yes"],[`false/${key}`,38,"No"]] as const) {
    const branch=edges.find(candidate => candidate.id === id)
    if (branch) {
      const place=branchLabel(gate,port,direction,nodes,branch)
      Object.assign(branch,{label,labelX:place.x,labelY:place.y})
      bottom=Math.max(bottom,place.y+labelHeight)
    }
  }
  const graphWidth=Math.max(left+(columns-1)*pitch+width+32,...nodes.map(candidate => candidate.x+candidate.width+32))
  const graphHeight=Math.max(bottom,...nodes.map(candidate => candidate.y+candidate.height))+48
  return {title:"Data pipeline",facts:[],caption:"Source columns → typed fields → ordered transformations",width:graphWidth,height:graphHeight,selected:item,empty:flow.fields.length===0,canConnect:false,nodes,edges}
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
    .map(field=>`${field.label} = ${formatSampleValue(values[field.key])}`).join(", ") || "unconditional"
}

export function workflowDiagnostics(app:AppDesign,stage:string):string[] {
  const steps=app.model.steps
  const outgoing=steps.filter(step=>step.from===stage)
  const notes:string[]=[]
  if (!outgoing.length) notes.push("No outgoing transitions are defined. This stage is currently a stopping point.")
  for (const step of outgoing) {
    if (!step.role || !app.model.roles.some(role=>role.key===step.role)) notes.push(formatNotice("Transition {first} has no assigned duty. Choose an existing role.",[step.label]))
  }
  const reachable=new Set<string>([app.model.initial])
  for (let pass=0;pass<steps.length;pass++) for (const step of steps) if (reachable.has(step.from)) reachable.add(step.to)
  if (outgoing.length > 0 && !reachable.has(stage)) {
    notes.push(formatNotice("Stage {first} is an unreachable stage. Connect a route from {second}, or keep this as an intentional future stage.",[stageLabel(stage), stageLabel(app.model.initial)]))
  }
  const pairs:Array<[AppStep,AppStep]>=[]
  for (let left=0;left<outgoing.length;left++) for (let right=left+1;right<outgoing.length;right++) pairs.push([outgoing[left]!,outgoing[right]!])
  for (const [left,right] of pairs.slice(0,6)) {
    const conditions=[...(left.when ?? []),...(right.when ?? [])]
    const sample=sampleFor(app.model.fields,conditions)
    if (sample) notes.push(formatNotice("Possible branch overlap: {first} and {second} both match {third}. Add distinguishing conditions, or keep these as intentional parallel options.",[left.label, right.label, exampleText(app,sample)]))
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
      if (explore(0,{})) notes.push(formatNotice("Possible branch gap: no listed transition matches {first}. Add a fallback branch or broaden a condition.",[exampleText(app,gap!)]))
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
  return {title:"Lifecycle",caption:initial,facts:transitions.map(t=>({label:t.action,value:t.from+" → "+t.to})),width:780,height:Math.max(states.length,transitions.length)*160+40,selected,empty:false,canConnect:false,nodes,edges}
}
