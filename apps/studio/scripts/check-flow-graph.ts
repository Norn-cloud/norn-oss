import { starterModel } from "./model-source.ts"
import { layoutGraph, type Graph } from "../exact/graph.ts"
import { pipelineGraph, workflowDiagnostics } from "../exact/flow-graph.ts"
import { workflowGraph } from "../exact/workflow-graph.ts"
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
const boxes = (graph: Graph) => graph.nodes.map(node => ({ ...node, right: node.x + node.width, bottom: node.y + node.height }))
function tidy(graph: Graph) {
  const placed = boxes(graph)
  assert(new Set(placed.map(node => node.id)).size === placed.length,"every card is drawn once")
  for (const [index, a] of placed.entries()) {
    assert(a.x >= 0 && a.y >= 0 && a.right <= graph.width && a.bottom <= graph.height,"every card fits on the canvas")
    for (const b of placed.slice(index + 1)) assert(a.right <= b.x || b.right <= a.x || a.bottom <= b.y || b.bottom <= a.y,`${a.id} and ${b.id} do not overlap`)
  }
  for (const edge of graph.edges) {
    const from = placed.find(node => node.id === edge.from)!, to = placed.find(node => node.id === edge.to)!
    assert(edge.startX === from.right && edge.endX === to.x,"a line leaves on the right and arrives on the left")
  }
}
const drawn = workflowGraph(app,true)
const workflow = layoutGraph(drawn)
tidy(workflow)
const cardFor = (id: string) => drawn.cards.find(card => card.id === id)
const factOf = (id: string, label: string) => cardFor(id)?.facts.find(fact => fact.label === label)
assert(["@",...model.steps.map(step => step.key)].every(id => cardFor(id)?.facts.length),"the start and every step have a card with facts")
assert(factOf("approve","Status")?.value === "Pending" && factOf("approve","Status")?.next === "Approved","a card shows where the record goes")
assert(factOf("approve","Requester")?.value === "Excluded","a card shows that the requester is excluded")
assert(factOf("approve","Only if")?.value === "Name = Ready","a card shows its condition")
assert(cardFor("approve")?.footValue === "Pending" && cardFor("@")?.foot === "If refused, nothing is saved","each step says what a refusal leaves behind")
const columnOf = (graph: Graph, id: string) => graph.nodes.find(node => node.id === id)!.x
assert(columnOf(workflow,"@") < columnOf(workflow,"submit") && columnOf(workflow,"submit") < columnOf(workflow,"approve"),"the path runs from left to right")
assert(new Set(["@","submit","approve"].map(id => workflow.nodes.find(node => node.id === id)!.y)).size === 1,"one path stays on one row")
assert(workflow.inserts.some(insert => insert.id === "insert/@") && workflow.inserts.some(insert => insert.id === "insert/submit"),"a step can be added on every line")
const observer = workflowGraph(app,false)
assert(!observer.links.some(link => link.insert) && !observer.forks.some(fork => fork.insert) && !observer.cards.some(card => card.icon === "plus"),"a read-only graph offers no edits")
const folded = layoutGraph(drawn,760)
tidy(folded)
assert(folded.width <= 760 && folded.nodes.find(node => node.id === "approve")!.y > folded.nodes.find(node => node.id === "submit")!.y,"a long path continues on the next row instead of shrinking")
function arrowheadsFaceEdges(edges: ReturnType<typeof pipelineGraph>["edges"]) {
  for (const edge of edges) {
    const [tipX,tipY,leftX,leftY,rightX,rightY] = edge.arrow.match(/-?\d+(?:\.\d+)?/g)!.map(Number)
    const [startX,startY] = edge.d.match(/-?\d+(?:\.\d+)?/g)!.slice(0,2).map(Number)
    assert(startX !== undefined && startY !== undefined,"edge starts at a parsed point")
    const baseX=(leftX!+rightX!)/2,baseY=(leftY!+rightY!)/2
    assert((tipX!-startX)*(tipX!-baseX)+(tipY!-startY)*(tipY!-baseY)>0,"arrowhead faces from the source toward the destination")
  }
}
model.steps.push({key:"send_back",label:"Return this record to the owner for a detailed correction",from:"pending",to:"draft",role:"reviewer",independent:true,
  when:[{field:"name",operator:"ne",value:"Ready after detailed validation"}]})
const forked = workflowGraph(app,true)
for (const room of [Infinity,1100,837,640]) tidy(layoutGraph(forked,room))
const branched = layoutGraph(forked)
assert(forked.links.filter(link => link.from === "submit").length === 2 && forked.links.filter(link => link.insert.startsWith("before/")).length === 2,"both outcomes leave the same step as branches")
assert(forked.cards.find(card => card.id === "end/send_back")?.lead === "Back to","a path that returns says where it goes instead of drawing a line back")
assert(branched.nodes.find(node => node.id === "send_back")!.y > branched.nodes.find(node => node.id === "approve")!.y,"the way back hangs under the way forward")
const inserted = structuredClone(app)
const draft = {key:"studio_draft",label:"",from:"approved",to:"",role:"",independent:false}
inserted.model.steps.push(draft)
const pending = workflowGraph(inserted,true,{step:draft,id:"path/approved"})
assert(pending.cards.some(card => card.id === "path/approved" && card.form === "open") && pending.cards.some(card => card.lead === "Choose where it goes"),"a new step shows on the path before it is saved")
const pipeline = pipelineGraph(app,"field/name")
arrowheadsFaceEdges(pipeline.edges)
const selectedCsv = pipelineGraph(app,"@")
assert(selectedCsv.edges.filter(edge => edge.active).length === 1 && selectedCsv.edges.find(edge => edge.active)?.id === `map/${model.fields[0]!.key}`,
  "selecting the CSV source highlights its first outgoing mapping")
const origin: AppDesign = {...app,id:"source",title:"Expenses",views:[{key:"open",label:"Unpaid",stage:"",combine:"all",conditions:[]}]}
const connected = pipelineGraph({...app,feed:{app:"source",view:"open",columns:[{column:"name",field:"name"}]}},"field/name",origin)
const linked = connected.nodes.find(node => node.id === "feed")
assert(linked?.title === "Expenses" && linked.detail === "Unpaid","record sources retain the selected app and view")
const selectedFeed = pipelineGraph({...app,feed:{app:"source",view:"open",columns:[{column:"name",field:"name"}]}},"feed",origin)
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
assert(pipelineGraph(changedSchema,"?").nodes.some(node => node.id === "records"),"stale saved input does not block Data")
const selectedTransform = pipelineGraph(app,"step/normalize")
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
const gated=pipelineGraph(conditional,"step/conditional")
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
const wideBranches=layoutGraph(workflowGraph(manyRoutes,true),837)
tidy(wideBranches)
assert(wideBranches.edges.filter(edge=>edge.from==="@").every(edge=>edge.startY===wideBranches.edges[0]!.startY),"many branches leave the start at one point")
console.log(`structural · ${workflow.nodes.length} workflow nodes · ${pipeline.nodes.length} pipeline nodes`)
