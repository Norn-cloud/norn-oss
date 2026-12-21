import type { StudioPanel } from "../exact/studio-view.ts"
import type { Blueprint } from "../exact/blueprint.ts"
import { makeDesign } from "./studio-project.ts"
import { dutyOf, projectOf } from "./studio-ontology.ts"
import { form, type Active } from "./studio-form.ts"
import { accessMatrix, inspectPerson, modelRoles, people } from "./studio-access.ts"

function assert(value:unknown,message:string):asserts value { if(!value) throw Error(message) }
function panel(app:string,section:string,item=""):StudioPanel { return {app,section,item,stamp:"test",release:"",state:"Draft",stale:false,saved:false,apps:[],tools:[],title:"",caption:"",group:"",rows:[],heading:"",description:"",matrices:[],graphs:[],layouts:[],terms:[],vocabulary:[],fields:[],controls:[],notes:[],review:"",testing:""} }
const directory=[{id:"u1",name:"Rae Kim"},{id:"u2",name:"Sam Lee"},{id:"u3",name:"Sam Lee"}]
const first=makeDesign("records","Requests","Operations","requests")
const second=makeDesign("records","Reviews","Compliance","reviews")
const project:Blueprint=projectOf([first,second])
const secondDuty=dutyOf(second,"reviewer"), shared=dutyOf(first,"reviewer"), secondObject=project.objects.find(object=>object.source===second.source)!
secondObject.bindings.reviewer=shared
project.duties=project.duties.filter(duty=>duty.id!==secondDuty)
project.assignments=[{user:"u1",duty:shared}]
project.groups=[{key:"review_team",label:"Review team",members:["u2"],duties:[shared]}]
const ctx:Active={dir:"/tmp",project,people:directory,editor:{id:"u1",publish:true,assign:true},app:first}
const rows=accessMatrix(ctx,"people").rows
const direct=rows.find(row=>row.id==="user:u1")!,inherited=rows.find(row=>row.id==="user:u2")!
const approve=accessMatrix(ctx,"people").actions.findIndex(action=>action.id==="company_requests.approve")
assert(approve>=0 && direct.cells[approve]?.state==="granted" && direct.cells[approve]!.detail.includes("Independent step"),"native action cells resolve the company duty to the object's bound capability and name its native checks")
assert(inherited.tag==="Group" && inherited.detail.includes("Review team"),"effective person access reports the company group source")
const secondCtx={...ctx,app:second}
assert(accessMatrix(secondCtx,"people").rows.find(row=>row.id==="user:u1")?.cells[approve]?.state==="granted","one company duty grants actions on every object bound to it")
const projections=project.apps;project.apps=[]
const objectOnly={...second,id:"object/"+second.source,title:second.name,space:"Company"}
const withoutProjection=accessMatrix({...ctx,app:objectOnly},"people")
assert(withoutProjection.rows.find(row=>row.id==="user:u1")?.cells[approve]?.state==="granted","object access matrix derives grants directly from company object bindings without a page projection")
project.apps=projections
assert(inspectPerson(project,"grant:"+JSON.stringify(["u2",shared]))==="u2" && inspectPerson(project,"company:"+shared)===undefined,"person inspection resolves grant selections only")
const assign=form(panel(first.id,"people","+"));people(assign,ctx)
let ambiguous=false
try { await assign.submit({command:"save",digest:"",values:["u3",shared,"Sam Lee"]}) } catch(error) { ambiguous=error instanceof Error&&error.message.includes("matches more than one person") }
assert(ambiguous&&project.assignments.length===1,"bulk assignment rejects ambiguous names atomically")
const role=form(panel(first.id,"roles","role:reviewer"));modelRoles(role,ctx)
assert(role.panel.fields.find(field=>field.key==="binding")?.value===shared,"local capability editor selects a company duty by stable ID")
assert(role.panel.notes.some(note=>note.includes("Company duty impact")),"binding editor previews company-wide assignment impact")
const addDuty=form(panel(first.id,"roles","company:"+shared));modelRoles(addDuty,ctx)
assert(addDuty.panel.description.includes("Company-wide duty")&&addDuty.panel.notes.some(note=>note.includes("Used by")),"global duty editor lists all object bindings")
const noManager:Active={...ctx,editor:{...ctx.editor,assign:false}}
const readOnly=form(panel(first.id,"people","+"));people(readOnly,noManager)
assert(!readOnly.panel.controls.some(control=>control.id==="save"),"assignment controls require access management permission")
const cash=makeDesign("cash-count","Cash count","Finance","")
const cashProject=projectOf([cash],[{user:"u1",duty:dutyOf(cash,"cashier")}])
const cashCtx={...ctx,app:cash,project:cashProject}
const cashForm=form(panel(cash.id,"people","+"));people(cashForm,cashCtx)
let separated=false
try { await cashForm.submit({command:"save",digest:"",values:["u1","supervisor",""]}) } catch(error) { separated=error instanceof Error&&error.message.includes("different people") }
assert(separated,"native cash authority still enforces separation across global duties")
console.log("Studio access checks passed for global duty bindings, direct and group grants, impact preview, identity selection and native separation.")
