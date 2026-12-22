import { starterModel } from "./model-source.ts"
import { workflowDiagnostics, workflowGraph } from "../exact/flow-graph.ts"
import type { AppDesign } from "../exact/blueprint.ts"

function assert(ok: unknown, detail: string): asserts ok {
  if (!ok) throw Error(detail)
}

const model = starterModel()
model.steps[1]!.when = [{field:"name",operator:"eq",value:"Ready"}]
const app: AppDesign = {
  id:"flow-check",source:"company_flow",name:"Flow",bindings:{editor:"company_flow_editor",reviewer:"company_flow_reviewer"},title:"Flow check",space:"Operations",accent:"violet",size:0,kind:"records",model,
  pipeline:{name:"Import",keyColumn:"id",fields:model.fields.map(field => ({column:field.key,field:field.key,transform:"copy" as const})),
    steps:[{key:"normalize",label:"Normalize name",field:"name",operation:"trim" as const,value:"",replacement:""}]},
  destinations:{},
}
app.sampleCsv = "reference,name\nrow-1,  Alice  \nrow-2"
const workflow = workflowGraph(app,"workflow",model.steps[0]?.key ?? "@")
assert(workflow.nodes.some(node => node.kind === "state"),"workflow states are rendered")
assert(workflow.nodes.some(node => node.kind === "action"),"workflow transitions are rendered")
assert(workflow.edges.length >= model.steps.length*2,"workflow transitions connect source and destination states")
assert(workflow.edges.filter(edge => edge.active).length === 2,"selected transition highlights its configured path")
assert(workflow.canConnect,"the author can connect two existing stages")
const connectionId="connect/draft/pending"
const observer = workflowGraph(app,"workflow",connectionId,undefined,false)
assert(!observer.canConnect && !observer.nodes.some(n => n.kind==="add" || n.id===connectionId || n.context==="Add branch"),"read-only graphs do not advertise draft actions")
const provisional=workflowGraph(app,"workflow",connectionId)
assert(provisional.selected===connectionId,"provisional route selection remains visible")
assert(provisional.nodes.some(node=>node.id===connectionId && node.detail==="Draft → Pending"),"a valid route renders a provisional action card")
assert(provisional.edges.filter(edge=>edge.active).length===2,"provisional source and destination edges are highlighted")
assert(provisional.edges.filter(edge=>edge.id.startsWith(connectionId+"/")).every(edge=>edge.label === ""),"provisional routes do not show ambiguous floating endpoint labels")
assert(provisional.edges.some(edge=>edge.id===connectionId+"/from") && provisional.edges.some(edge=>edge.id===connectionId+"/to"),"the provisional action connects both existing stages")
assert(provisional.nodes.find(node=>node.id==="+")!.y>=provisional.nodes.find(node=>node.id===connectionId)!.y+76,"the add-step card follows the provisional route")
const invalidConnection=workflowGraph(app,"workflow","connect/draft/absent")
assert(!invalidConnection.nodes.some(node=>node.id==="connect/draft/absent"),"a route to a nonexistent stage is not drawn")
const sameStage=workflowGraph(app,"workflow","connect/draft/draft")
assert(!sameStage.nodes.some(node=>node.id==="connect/draft/draft"),"a route cannot connect a stage to itself")
function arrowheadsFaceEdges(edges: typeof workflow.edges) {
  for (const edge of edges) {
    const [tipX,tipY,leftX,leftY,rightX,rightY] = edge.arrow.match(/-?\d+(?:\.\d+)?/g)!.map(Number)
    const [startX,startY] = edge.d.match(/-?\d+(?:\.\d+)?/g)!.slice(0,2).map(Number)
    assert(startX !== undefined && startY !== undefined,"edge starts at a parsed point")
    const baseX=(leftX!+rightX!)/2,baseY=(leftY!+rightY!)/2
    assert((tipX!-startX)*(tipX!-baseX)+(tipY!-startY)*(tipY!-baseY)>0,"arrowhead faces from the source toward the destination")
  }
}
arrowheadsFaceEdges(workflow.edges)
assert(workflow.nodes.some(node => node.id === workflow.selected),"workflow selection is retained")
assert(workflow.nodes.some(node => node.id === "@"),"new record maps to the initial state")
assert(workflow.width >= 800,"workflow graph provides a wider route lane")
assert(workflow.edges.filter(edge => edge.id.endsWith("/to")).every(edge => edge.label === ""),"destination edges do not repeat floating endpoint labels")
assert(workflow.edges.some(edge => edge.id === "approve/from" && edge.label.includes("Name = Ready")),"route edges label role and guard conditions")
assert(workflow.nodes.find(node => node.id === "approve")?.context.includes("Name = Ready"),"conditions appear on the transition")
model.steps.push({key:"send_back",label:"Return this record to the owner for a detailed correction",from:"pending",to:"draft",role:"reviewer",independent:true,
  when:[{field:"name",operator:"ne",value:"Ready after detailed validation"}]})
const branched = workflowGraph(app,"workflow","send_back")
arrowheadsFaceEdges(branched.edges)
assert(branched.edges.some(edge => edge.id === "send_back/from" && edge.label.includes("Name ≠ Ready after detailed validation")),"guard conditions label the outgoing route edge")
const actions = branched.nodes.filter(node => node.kind === "action")
for (let i=0;i<actions.length;i++) for (let j=i+1;j<actions.length;j++) {
  const a=actions[i]!,b=actions[j]!
  assert(a.x+a.width <= b.x || b.x+b.width <= a.x || a.y+a.height+10 <= b.y || b.y+b.height+10 <= a.y,"workflow action cards do not overlap")
}
assert(branched.height >= Math.max(...branched.nodes.map(node => node.y+node.height)),"canvas contains long action cards")
const pipeline = workflowGraph(app,"data","field/name")
arrowheadsFaceEdges(pipeline.edges)
const selectedCsv = workflowGraph(app,"data","@")
assert(selectedCsv.edges.filter(edge => edge.active).length === 1 && selectedCsv.edges.find(edge => edge.active)?.id === `map/${model.fields[0]!.key}`,
  "selecting the CSV source highlights its first outgoing mapping")
const origin: AppDesign = {...app,id:"source",title:"Expenses",views:[{key:"open",label:"Unpaid",stage:"",combine:"all",conditions:[]}]}
const connected = workflowGraph({...app,feed:{app:"source",view:"open",columns:[{column:"name",field:"name"}]}},"data","field/name",origin)
const linked = connected.nodes.find(node => node.id === "feed")
assert(linked?.title === "Expenses" && linked.detail === "Unpaid","record sources retain the selected app and view")
const selectedFeed = workflowGraph({...app,feed:{app:"source",view:"open",columns:[{column:"name",field:"name"}]}},"data","feed",origin)
assert(selectedFeed.edges.filter(edge => edge.active).length === 1 && selectedFeed.edges.find(edge => edge.active)?.id === "feed/name",
  "selecting a record source highlights its linked mapping")
assert(connected.edges.filter(edge => edge.active).length === 2,"both inputs reach the selected mapping")
assert(connected.nodes[0]!.y+connected.nodes[0]!.height <= linked.y || linked.y+linked.height <= connected.nodes[0]!.y,"the two sources remain distinct")
assert(connected.edges[0]!.arrow !== connected.edges[1]!.arrow,"record and file input ports are distinct")
arrowheadsFaceEdges(connected.edges)
assert(pipeline.nodes.some(node => node.id === "field/name"),"pipeline mappings retain inspector ids")
assert(pipeline.nodes.some(node => node.id === "step/normalize"),"pipeline transformations retain inspector ids")
assert(pipeline.nodes.some(node => node.id === "?"),"pipeline test mapping action remains available")
assert(pipeline.nodes.find(node => node.id === "field/name")?.context.includes("Alice"),"saved sample previews mapped values in the field node")
assert(pipeline.nodes.find(node => node.id === "records")?.context.includes("Mapping sample"),"preview rows are labeled as mapping samples, not native test results")
assert(pipeline.edges.filter(edge => edge.active).length === 1,"selected mapping highlights the path through that mapping")
const changedSchema = structuredClone(app)
changedSchema.pipeline!.fields = []
assert(workflowGraph(changedSchema,"data","?").nodes.some(node => node.id === "records"),"stale saved input does not block Data")
const selectedTransform = workflowGraph(app,"data","step/normalize")
assert(selectedTransform.edges.filter(edge => edge.active).length === model.fields.length + 1,"selected transform highlights the pipeline through itself")
assert(selectedTransform.nodes.find(node => node.id === "step/normalize")?.id === selectedTransform.selected,"selected off-screen transform remains identifiable")
assert(pipeline.nodes.some(node => node.kind === "records"),"pipeline shows checked typed records")
assert(pipeline.edges.length === pipeline.nodes.length-3,"pipeline stages are connected")
const conditional=structuredClone(app)
conditional.model.fields.push({key:"active",label:"Active",kind:"bool",required:false})
conditional.pipeline!.fields.push({column:"active",field:"active",transform:"copy"})
conditional.pipeline!.steps=[{key:"conditional",label:"Require Alice when active",field:"name",operation:"require",value:"Alice",replacement:"",
  when:[{field:"active",operator:"eq",value:"true"}]}]
conditional.sampleCsv="reference,name,active\nrow-1,Alice,true\nrow-2,Bob,false\nrow-3,Bob,true"
const gated=workflowGraph(conditional,"data","step/conditional")
const ids=gated.nodes.map(node=>node.id)
assert(new Set(ids).size===ids.length,"conditional branch nodes have unique IDs")
for(const id of ["condition/conditional","step/conditional","skip/conditional","join/conditional"])
  assert(gated.nodes.some(node=>node.id===id),`conditional pipeline includes ${id}`)
for(const id of ["true/conditional","false/conditional","run/conditional","bypass/conditional"])
  assert(gated.edges.some(edge=>edge.id===id),`conditional pipeline connects ${id}`)
const checked=gated.nodes.find(node=>node.id==="step/conditional")!
assert(checked.context.includes("1 ran · 1 skipped · 1 held here"),"step summary counts observed run, skip and hold outcomes")
assert(gated.nodes.find(node=>node.id==="condition/conditional")?.detail==="Active = Yes","the gate shows its typed condition")
assert(gated.nodes.find(node=>node.id==="skip/conditional")?.context==="Conditions do not match","the bypass explains why it runs")
assert(gated.selected==="step/conditional"&&gated.nodes.find(node=>node.id==="step/conditional")?.id===gated.selected,"existing step selection remains stable and editable")
assert(gated.edges.filter(edge=>edge.active).length===conditional.pipeline!.fields.length+5,"selecting a conditional step highlights the gate and both possible lanes")
const skippedNode=gated.nodes.find(node=>node.id==="skip/conditional")!
assert(checked.x===skippedNode.x && (checked.y+checked.height<=skippedNode.y || skippedNode.y+skippedNode.height<=checked.y),"branch outcomes occupy separate vertical lanes")
assert(gated.nodes.every(node=>node.x>=0&&node.x+node.width<=gated.width),"every branch card fits on the diagram")
assert(gated.width===connected.width && gated.height>pipeline.height,"conditional paths use a taller compact grid without widening the canvas")
for(const edge of gated.edges) for(const node of gated.nodes) if(edge.label){
  const end=edge.labelX+90
  assert(end<=node.x||edge.labelX>=node.x+node.width||edge.labelY+28<=node.y||edge.labelY>=node.y+node.height,
    "branch labels do not cover pipeline cards")
}
arrowheadsFaceEdges(gated.edges)
const analysis=structuredClone(app)
analysis.model.fields.push({key:"amount",label:"Amount",kind:"int",required:true})
analysis.model.steps=analysis.model.steps.filter(step=>step.from!=="draft")
analysis.model.steps.push(
  {key:"high",label:"High value",from:"draft",to:"approved",role:"reviewer",independent:false,when:[{field:"amount",operator:"ge",value:"10"}]},
  {key:"middle",label:"Review value",from:"draft",to:"pending",role:"reviewer",independent:false,when:[{field:"amount",operator:"ge",value:"5"}]},
  {key:"low",label:"Low value",from:"draft",to:"pending",role:"reviewer",independent:false,when:[{field:"amount",operator:"le",value:"-1"}]},
  {key:"orphan",label:"Orphan route",from:"orphan_stage",to:"approved",role:"missing",independent:false},
)
const findings=workflowDiagnostics(analysis,"draft")
assert(findings.some(note=>note.includes("Possible branch overlap") && note.includes("High value") && note.includes("Review value") && note.includes("Amount = 10")),"overlapping predicates include a concrete sample")
assert(findings.some(note=>note.includes("Possible branch gap") && note.includes("Amount = 0")),"uncovered branch sample is called out")
assert(findings.some(note=>note.includes("intentional parallel options")),"overlap is advisory and permits intentional parallel transitions")
const orphanFindings=workflowDiagnostics(analysis,"orphan_stage")
assert(orphanFindings.some(note=>note.includes("unreachable stage")),"routes from unreachable stages are diagnosed")
assert(orphanFindings.some(note=>note.includes("no assigned duty")),"missing duty assignment is diagnosed without computing authorization")
assert(workflowDiagnostics(analysis,"approved").some(note=>note.includes("stopping point")),"stages without outgoing transitions are identified")
const manyRoutes=structuredClone(app)
manyRoutes.model.steps=Array.from({length:20},(_,index)=>({key:`route_${index}`,label:`Route ${index}`,from:"draft",to:`stage_${index}`,role:"reviewer",independent:false}))
const wideBranches=workflowGraph(manyRoutes,"workflow","")
const start=wideBranches.nodes.find(node=>node.id==="@")!
for (const edge of wideBranches.edges.filter(edge=>edge.id.endsWith("/from"))) {
  const startY=Number(edge.d.match(/M\s*[-\d.]+\s+([-\d.]+)/)?.[1])
  assert(startY>=start.y && startY<=start.y+start.height,"high-branch-count ports remain on the state card")
}
console.log(`structural · ${workflow.nodes.length} workflow nodes · ${pipeline.nodes.length} pipeline nodes`)
