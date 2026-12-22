import { projectOf } from "./studio-ontology.ts"
import assert from "node:assert/strict"
import { join } from "node:path"
import { templateWorkflow } from "./studio-template-flow.ts"
import { form } from "./studio-form.ts"
import { makeDesign, pack } from "./studio-project.ts"
import { declaredPage } from "./work-admission.ts"
import { pageActions } from "./studio-compile.ts"
import type { StudioPanel } from "../exact/studio-view.ts"

const dir=join(process.cwd(),"exact")
const people=[{id:"cashier",name:"Cashier"},{id:"supervisor",name:"Supervisor"}]
function makePanel(app:ReturnType<typeof makeDesign>,item:string):StudioPanel {
  return {app:app.id,section:"workflow",item,stamp:"",release:"Unpublished",state:"Private draft",stale:false,saved:true,
    apps:[],tools:[],title:"",caption:"",group:"",rows:[],heading:"",description:"",fields:[],controls:[],notes:[],review:"",testing:"",
    matrices:[],graphs:[],layouts:[],terms:[],vocabulary:[]}
}
function context(app:ReturnType<typeof makeDesign>) {
  return {dir,project:projectOf([app]),people,editor:{id:"supervisor",publish:true,assign:true},app}
}
for (const kind of ["receivables","cash-count"]) {
  const app=makeDesign(kind,kind,"Finance","")
  const ctx=context(app),panel=makePanel(app,""),editor=form(panel)
  templateWorkflow(editor,ctx)
  const page=declaredPage(dir,pack(kind))
  const actions=pageActions(dir,app)
  assert.deepEqual(actions.map(action=>action.action),page.actions.map(action=>action.action))
  assert.deepEqual(panel.rows.map(row=>row.id),actions.map(action=>action.action))
  assert.deepEqual(panel.graphs[0]?.nodes.map(node=>node.id),actions.map(action=>action.action))
  assert(panel.graphs[0]!.nodes.every(node=>node.key!==""&&typeof node.key==="string"),"every workflow card carries the key the screen reads")
  assert(panel.graphs[0]!.edges.every(edge=>edge.label!==""),"handoff edges label their declared object type")
  assert(panel.graphs[0]!.caption.includes("engine determines what can run"),"graph identifies template control without inventing execution order")
  assert(panel.graphs[0]!.caption.includes("Template-defined actions and checks"),"fixed template definitions are clearly labeled")
  assert.equal(actions.length,kind==="receivables"?10:5)
  const graph=panel.graphs[0]!
  assert(graph.edges.some(edge=>edge.active))
  function touches(id:string,x:number,y:number) {
    const node=graph.nodes.find(item=>item.id===id)
    assert(node)
    const right=node.x+node.width,bottom=node.y+node.height
    return (x===node.x||x===right)&&y>=node.y&&y<=bottom||(y===node.y||y===bottom)&&x>=node.x&&x<=right
  }
  for (const edge of graph.edges) {
    const [from,to]=edge.id.split("/handoff/")
    assert(from !== undefined && to !== undefined,"handoff edge names both actions")
    assert(touches(from,edge.startX,edge.startY),"handoff starts on its source action")
    assert(touches(to,edge.endX,edge.endY),"handoff ends on its destination action")
  }
  for (const {labelX:x,labelY:y} of graph.edges) {
    assert(!graph.nodes.some(node=>x+100>node.x&&x<node.x+node.width&&y+25>node.y&&y<node.y+node.height),"handoff labels clear action cards")
  }
}
const cash=makeDesign("cash-count","Cash count","Finance","")
cash.model.rules.push({key:"shift_cap",label:"Maximum opening",on:"open_shift",field:"amount",operator:"le",value:"12.50"})
const cashPanel=makePanel(cash,"treasury.open_shift"),cashForm=form(cashPanel)
templateWorkflow(cashForm,context(cash))
assert(cashPanel.fields.some(field=>field.key==="after"),"record actions can edit their declared destination")
const cashFacts=new Map(cashPanel.graphs[0]!.facts.map(fact=>[fact.label,fact.value]))
assert(cashFacts.get("Required records")?.includes("Account · Cash account"),"inspector exposes typed pinned objects")
assert(cashFacts.get("Effect")?.includes("Updates Cash account · Status, Shift number, Expected balance, Closed by."),"inspector explains state writes")
assert(cashFacts.get("Checks before saving")?.includes("Open shift · amount at most 12.50 in the till currency"),"amount limits use the shared business-readable condition")
assert(!cashFacts.get("Checks before saving")?.includes("Limit shift cap"),"internal refusal identifiers are replaced by the rule description")
const destinationValues=cashPanel.fields.map(field=>field.key==="after"?"queue":field.value)
await cashForm.submit({command:"save",digest:"",values:destinationValues})
assert.equal(cash.destinations["treasury.open_shift"],"queue")
const setupPanel=makePanel(cash,"treasury.register_account"),setupForm=form(setupPanel)
templateWorkflow(setupForm,context(cash))
assert(!setupPanel.fields.some(field=>field.key==="after"),"fixed setup destinations are not offered as editable")
const submitPanel=makePanel(cash,"treasury.submit_count"),submitForm=form(submitPanel)
templateWorkflow(submitForm,context(cash))
const submitFacts=new Map(submitPanel.graphs[0]!.facts.map(fact=>[fact.label,fact.value]))
assert.equal(submitFacts.get("Who can act"),"Cashier","native policy roles are surfaced")
assert(submitFacts.get("Checks before saving"),"native refusal checks are surfaced")
assert(submitFacts.get("Effect")?.includes("Creates Cash count."),"produced evidence is surfaced")
const assignedCash=structuredClone(cash)
assignedCash.bindings.cashier="duty_front_desk"
const assigned=context(assignedCash)
assigned.project.duties.find(duty=>duty.id==="duty_front_desk")!.label="Opening team"
const customPanel=makePanel(assignedCash,"treasury.submit_count")
templateWorkflow(form(customPanel),assigned)
const customFacts=new Map(customPanel.graphs[0]!.facts.map(fact=>[fact.label,fact.value]))
assert.equal(customFacts.get("Who can act"),"Opening team")
assert.equal(customFacts.get("Company duty IDs"),"duty_front_desk")
assert(customPanel.graphs[0]!.nodes.find(node=>node.id==="treasury.submit_count")?.detail.includes("Opening team"))
const cashEdges=cashPanel.graphs[0]!.edges
for (const [from,to] of [["register_account","open_shift"],["open_shift","submit_count"],["submit_count","reconcile_count"],["reconcile_count","close_shift"]] as const)
  assert(cashEdges.some(edge=>edge.id.includes(from)&&edge.id.includes(to)),"the next declared action consumes the typed output")
const receivables=makeDesign("receivables","Receivables","Finance","")
const receivablesGraph=form(makePanel(receivables,""))
templateWorkflow(receivablesGraph,context(receivables))
const edges=receivablesGraph.panel.graphs[0]!.edges
assert(edges.some(edge=>edge.id.includes("request_evidence")&&edge.id.includes("resolve_evidence_request")&&edge.label==="Evidence request"),"evidence request handoff is grounded in pins and production")
assert(edges.some(edge=>edge.id.includes("propose_allocation")&&edge.id.includes("decide_allocation")&&edge.label==="Allocation proposal"),"proposal approval handoff is grounded in pins and production")
assert(edges.some(edge=>edge.id.includes("correct_credit")&&edge.id.includes("choose_credit")&&edge.label.includes("Bank credit")),"credit correction output feeds declared credit pins")
assert(edges.some(edge=>edge.id.includes("record_credit")&&edge.id.includes("choose_credit")),"a current statement credit can be matched without correction")
assert(!edges.some(edge=>edge.id.includes("resolve_evidence_request")&&edge.id.includes("choose_credit")),"request resolution writes no credit")
process.stdout.write("Template workflow checks passed for declared actions, roles, pins, checks, effects, destinations and handoffs.\n")
