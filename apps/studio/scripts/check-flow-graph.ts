import { starterModel } from "./model-source.ts"
import { layoutGraph, type Graph } from "../exact/graph.ts"
import { lifecycleGraph, workflowDiagnostics, type FlowGraph } from "../exact/flow-graph.ts"
import { dataGraph } from "../exact/data-graph.ts"
import { modelGraph } from "../exact/model-graph.ts"
import { link, pill } from "../exact/graph.ts"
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
    assert(edge.arrow ? edge.startY === from.bottom && [to.y,to.bottom].includes(edge.endY) && edge.endX > to.x && edge.endX < to.right : edge.startX === from.right && edge.endX === to.x,"a line leaves on the right and arrives on the left, and a return line leaves below and arrives on its own side")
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
const data = dataGraph(app)
for (const room of [Infinity,837,560]) tidy(layoutGraph(data,room))
const rowsOf = (graph: typeof data, id: string) => graph.cards.find(card => card.id === id)?.facts ?? []
assert(rowsOf(data,"map").map(row => row.press).join() === app.pipeline!.fields.map(item => "field/" + item.field).join(),"every matched column opens its own settings")
assert(rowsOf(data,"step/normalize").some(row => row.label === "Sample" && row.value.includes("Alice") && row.next === "Alice"),"a step shows what it did to the saved sample")
assert(data.links.some(line => line.insert === "+" && line.to === "records"),"a data step can be added before the records")
assert(["Matched rows","Held rows"].every(label => rowsOf(data,"records").some(row => row.label === label)),"the result says how many sample rows matched and how many are held")
const origin: AppDesign = {...app,id:"source",title:"Expenses",views:[{key:"open",label:"Unpaid",stage:"",combine:"all",conditions:[]}]}
const fed = dataGraph({...app,feed:{app:"source",view:"open",columns:[{column:"name",field:"name"}]}},origin)
tidy(layoutGraph(fed))
assert(fed.cards.find(card => card.id === "feed")?.title === "Expenses" && rowsOf(fed,"feed")[0]?.value === "Unpaid" && fed.links.filter(line => line.to === "map").length === 2,"a file and a record source both reach the columns")
const bare = structuredClone(app)
bare.pipeline!.fields = []
bare.pipeline!.steps = []
delete bare.sampleCsv
const empty = dataGraph(bare)
tidy(layoutGraph(empty))
assert(!empty.cards.some(card => card.facts.some(row => row.label.endsWith(" rows"))),"no row counts are shown before a sample is saved")
const conditional = structuredClone(app)
conditional.model.fields.push({key:"active",label:"Active",kind:"bool",required:false})
conditional.pipeline!.fields.push({column:"active",field:"active",transform:"copy"})
conditional.pipeline!.steps = [{key:"conditional",label:"Require Alice when active",field:"name",operation:"require",value:"Alice",replacement:"",when:[{field:"active",operator:"eq",value:"true"}]}]
conditional.sampleCsv = "reference,name,active\nrow-1,Alice,true\nrow-2,Bob,false\nrow-3,Bob,true"
const gated = Object.fromEntries(rowsOf(dataGraph(conditional),"step/conditional").map(row => [row.label,row.value]))
assert(gated["Only if"] === "Active = Yes" && gated["Skipped rows"] === "1" && gated["Held rows"] === "1","a conditional step shows its condition and its skipped and held rows")

const field = (name: string) => ({name,type:{kind:"date" as const}})
const object = (name: string, links: [string, string][] = []) => ({name,fields:[field("site_name")],links:links.map(([name,target]) => ({name,target,cardinality:"one" as const})),unique:[],ownedRows:[],implements:[]})
const drawnModel = modelGraph({objects:[],apps:[],domains:[{namespace:"quality",version:"1.0.0",scope:["org"],access:"quality.reader",interfaces:[],settings:[],declarations:[],
  objects:[object("Site",[["last_inspection","Inspection"]]),object("Inspection",[["site","quality.Site"],["follow_up","Inspection"]]),object("CorrectiveAction",[["inspection","Inspection"],["owner","people.Person"]]),object("Calendar")]}]})
assert(drawnModel.cards.map(card => card.title).join() === "Site,Inspection,Corrective action,Calendar","objects show plain names")
assert(drawnModel.links.length === 4 && drawnModel.links[0]!.label === "Last inspection · One","each link between two drawn objects is one labelled line")
assert(rowsOf(drawnModel,"quality/object/CorrectiveAction").some(row => row.label === "Owner" && row.value === "Person"),"a link to an object outside the draft stays visible as a row")
for (const room of [Infinity,837,560]) {
  const laid = layoutGraph(drawnModel,room)
  tidy(laid)
  assert(laid.edges.length === 4 && laid.edges.filter(line => line.arrow).length === 2,"loops are drawn as return lines")
  for (const a of laid.edges.filter(line => line.arrow)) assert(!laid.edges.some(b => b !== a && b.endX === a.endX && b.endY === a.endY),"a return line does not arrive where another line does")
  for (const [index, a] of laid.labels.entries()) for (const b of laid.labels.slice(index + 1))
    assert(a.x + a.width <= b.x || b.x + b.width <= a.x || a.y + a.height <= b.y || b.y + b.height <= a.y,`${a.text} and ${b.text} do not overlap`)
  for (const label of laid.labels) for (const box of boxes(laid)) assert(label.x + label.width <= box.x || box.right <= label.x || label.y + label.height <= box.y || box.bottom <= label.y,`${label.text} does not cover ${box.title}`)
}
const process = layoutGraph({forks:[],cards:["a","b","c"].map(id => pill(id,{title:id,press:id})),links:[link("ab","a","b",{label:"12 · 2 d",weight:0.8,press:"ab"}),link("bc","b","c"),link("ca","c","a",{back:true,label:"3 went back",press:"ca"})]})
assert(process.edges.find(line => line.id === "ab")?.weight === 0.8 && process.labels.filter(label => label.reads && label.press).length === 2,"a line keeps its weight and can be opened from its label")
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
assert(orphanFindings.some(note=>note.includes("no assigned role")),"missing role assignment is diagnosed without computing authorization")
assert(workflowDiagnostics(analysis,"approved").some(note=>note.includes("stopping point")),"stages without outgoing transitions are identified")
const manyRoutes=structuredClone(app)
manyRoutes.model.steps=Array.from({length:20},(_,index)=>({key:`route_${index}`,label:`Route ${index}`,from:"draft",to:`stage_${index}`,role:"reviewer",independent:false}))
const wideBranches=layoutGraph(workflowGraph(manyRoutes,true),837)
tidy(wideBranches)
assert(wideBranches.edges.filter(edge=>edge.from==="@").every(edge=>edge.startY===wideBranches.edges[0]!.startY),"many branches leave the start at one point")
function arrowheadsFaceEdges(edges: FlowGraph["edges"]) {
  for (const edge of edges) {
    const [tipX,tipY,leftX,leftY,rightX,rightY] = edge.arrow.match(/-?\d+(?:\.\d+)?/g)!.map(Number)
    const [startX,startY] = edge.d.match(/-?\d+(?:\.\d+)?/g)!.slice(0,2).map(Number)
    assert(startX !== undefined && startY !== undefined,"edge starts at a parsed point")
    const baseX=(leftX!+rightX!)/2,baseY=(leftY!+rightY!)/2
    assert((tipX!-startX)*(tipX!-baseX)+(tipY!-startY)*(tipY!-baseY)>0,"arrowhead faces from the source toward the destination")
  }
}
type Point = { x:number; y:number }
function pathPoints(d: string): Point[] {
  const points: Point[] = []
  for (const [,kind,text] of d.matchAll(/([MLQ])([^MLQ]+)/g)) {
    const values = text!.trim().split(/\s+/).map(Number)
    if (kind === "Q") points.push({x:values[0]!,y:values[1]!})
    points.push({x:values.at(-2)!,y:values.at(-1)!})
  }
  return points
}
function readable(graph: FlowGraph) {
  const lines = graph.edges.map(edge => {
    const points = pathPoints(edge.d)
    return {edge,legs:points.slice(1).map((point,at) => [points[at]!,point] as const)}
  })
  for (const card of graph.nodes) {
    assert(card.x >= 0 && card.x+card.width <= graph.width && card.y >= 0 && card.y+card.height <= graph.height,"every card fits on the diagram")
    for (const other of graph.nodes) if (other !== card)
      assert(card.x+card.width <= other.x || other.x+other.width <= card.x || card.y+card.height+10 <= other.y || other.y+other.height+10 <= card.y,"cards do not overlap")
    for (const {edge,legs} of lines) for (const [a,b] of legs)
      assert(Math.max(a.x,b.x) <= card.x || Math.min(a.x,b.x) >= card.x+card.width || Math.max(a.y,b.y) <= card.y || Math.min(a.y,b.y) >= card.y+card.height,
        `${edge.id} runs behind ${card.id}`)
  }
  const labels = lines.filter(({edge}) => edge.label !== "").map(({edge,legs}) => ({edge,legs,x:edge.labelX+edge.labelSpan/2,y:edge.labelY+13}))
  for (const {edge,legs,x,y} of labels) {
    assert(edge.labelSpan > 0 && legs.some(([a,b]) => a.x === b.x && Math.abs(a.x-x) < 1 && Math.min(a.y,b.y) <= y && Math.max(a.y,b.y) >= y),`${edge.id} carries its own label`)
    for (const other of lines) if (other.edge !== edge) assert(!other.legs.some(([a,b]) => Math.min(a.x,b.x) < x+40 && Math.max(a.x,b.x) > x-40 && Math.min(a.y,b.y) < y+13 && Math.max(a.y,b.y) > y-13),
      `${other.edge.id} runs behind the label of ${edge.id}`)
    for (const card of graph.nodes) assert(edge.labelX+edge.labelSpan <= card.x || edge.labelX >= card.x+card.width || edge.labelY+26 <= card.y || edge.labelY >= card.y+card.height,"route labels clear every card")
  }
  let crossed = 0
  for (const [at,first] of lines.entries()) for (const second of lines.slice(at+1)) for (const [a,b] of first.legs) for (const [c,d] of second.legs) {
    const [level,upright] = a.y === b.y ? [[a,b] as const,[c,d] as const] : [[c,d] as const,[a,b] as const]
    if (level[0].y !== level[1].y || upright[0].x !== upright[1].x) continue
    if (Math.min(level[0].x,level[1].x) < upright[0].x-1 && Math.max(level[0].x,level[1].x) > upright[0].x+1 &&
      Math.min(upright[0].y,upright[1].y) < level[0].y-1 && Math.max(upright[0].y,upright[1].y) > level[0].y+1) crossed++
  }
  return crossed
}
const flow = (...routes: string[]) => {
  const moves = routes.map((route,index) => ({from:route.split(">")[0]!,to:route.split(">")[1]!,action:`Step ${index}`,refusal:index%2 ? "The record is closed" : ""}))
  const graph = lifecycleGraph("shop.Order",[...new Set(moves.flatMap(move => [move.from,move.to]))],moves[0]!.from,moves,"shop.Order/transition/1")
  arrowheadsFaceEdges(graph.edges)
  return graph
}
assert(flow("draft>pending","pending>approved").edges.filter(edge => edge.active).length === 2,"the chosen transition marks its own path")
for (const routes of [
  ["draft>submitted","submitted>approved","submitted>declined","submitted>withdrawn","approved>closed"],
  ["draft>submitted","submitted>approved","submitted>declined","submitted>draft","approved>paid"],
  ["draft>review","review>approved","review>declined","declined>draft","approved>paid"],
  ["draft>review","draft>cancelled","review>cancelled","review>approved","approved>paid"],
  ["draft>review","review>review","review>approved","approved>closed","closed>draft"],
]) assert(readable(flow(...routes)) === 0,`five steps read without a crossing: ${routes.join(", ")}`)
let seed = 7
const roll = (limit: number) => { seed = seed*48271%2147483647; return seed%limit }
for (let trial = 0; trial < 300; trial++) {
  const names = Array.from({length:2+roll(6)},(_,index) => `stage_${index}`)
  readable(flow(...Array.from({length:1+roll(9)},() => `${names[roll(names.length)]}>${names[roll(names.length)]}`)))
}
console.log(`structural · ${workflow.nodes.length} workflow nodes · ${data.cards.length} data cards · ${drawnModel.cards.length} objects`)
