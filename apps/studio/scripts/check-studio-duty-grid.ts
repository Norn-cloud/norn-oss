import type { StudioPanel } from "../exact/studio-view.ts"
import type { Blueprint } from "../exact/blueprint.ts"
import { makeDesign } from "./studio-project.ts"
import { dutyOf, projectOf } from "./studio-ontology.ts"
import { form, type Active } from "./studio-form.ts"
import { dutyGrid } from "./studio-duty-grid.ts"
function assert(value:unknown,message:string):asserts value { if(!value) throw Error(message) }
function panel():StudioPanel { return {app:"requests",section:"grants",item:"@",stamp:"test",release:"",state:"Draft",stale:false,saved:false,apps:[],tools:[],title:"",caption:"",group:"",rows:[],heading:"",description:"",matrices:[],graphs:[],layouts:[],terms:[],vocabulary:[],fields:[],controls:[],notes:[],review:"",testing:""} }
const users=[{id:"u1",name:"Rae Kim"},{id:"u2",name:"Sam Lee"}]
const app=makeDesign("records","Requests","Operations","requests"), other=makeDesign("records","Reviews","Compliance","reviews")
const project:Blueprint=projectOf([app,other]);const ctx:Active={dir:"/tmp",project,people:users,editor:{id:"u1",publish:true,assign:true},app}
const before=JSON.stringify(project.assignments),view=form(panel());dutyGrid(view,ctx)
assert(view.panel.matrices[0]?.rows.map(row=>row.id).join()==="u1,u2","matrix uses company identities")
assert(view.panel.matrices[0]?.actions.some(action=>action.id===dutyOf(app,"reviewer")),"columns are stable company duty IDs")
for(const person of view.panel.matrices[0]!.rows) assert(view.panel.fields.filter(item=>item.hint===person.id).length===project.duties.length,"every person row receives one control per duty")
const field=view.panel.fields.find(item=>item.key===JSON.stringify(["u2",dutyOf(app,"reviewer")]))!
const changed=view.panel.fields.map(item=>item.key===field.key?"yes":item.value)
const preview=await view.submit({command:"run",digest:"",values:changed})
assert(preview.readOnly&&JSON.stringify(project.assignments)===before,"impact preview does not mutate the draft")
assert(preview.lines?.some(line=>line.includes("Sam Lee")&&line.includes("Reviewer")),"preview names person and global duty")
const saved=await view.submit({command:"save",digest:"",values:changed})
assert(saved.lines?.some(line=>line.includes("Reviewer")&&line.includes("Requests")),"save reports bound object scope")
assert(project.assignments.some(grant=>grant.user==="u2"&&grant.duty===dutyOf(app,"reviewer")),"save writes one company assignment")
const groupDuty=dutyOf(app,"reviewer");project.groups=[{key:"reviewers",label:"Review team",members:["u1"],duties:[groupDuty]}]
const locked=form(panel());dutyGrid(locked,ctx)
const lockedField=locked.panel.fields.find(item=>item.key===JSON.stringify(["u1",groupDuty]))!
assert(lockedField.options.length===1&&lockedField.value==="no","group-provided assignment is locked in direct matrix")
const noManager:Active={...ctx,editor:{...ctx.editor,assign:false}},blocked=form(panel());dutyGrid(blocked,noManager)
assert(blocked.panel.fields.length===0&&blocked.panel.controls.length===0,"a reader cannot submit company access edits")
const cash=makeDesign("cash-count","Cash count","Finance","")
const cashProject=projectOf([cash],[{user:"u1",duty:dutyOf(cash,"cashier")}])
const cashCtx={...ctx,app:cash,project:cashProject},cashForm=form(panel());dutyGrid(cashForm,cashCtx)
const supervisor=dutyOf(cash,"supervisor"),tampered=cashForm.panel.fields.map(item=>item.key===JSON.stringify(["u1",supervisor])?"yes":item.value)
let refused=false;try{await cashForm.submit({command:"save",digest:"",values:tampered})}catch(error){refused=error instanceof Error&&error.message.includes("different people")}
assert(refused&&cashProject.assignments.length===1,"company-wide native duties retain cash separation rule")
console.log("Studio duty grid checks passed for company assignments, previews, object impact and group locking.")
