import type { StudioPanel } from "../exact/studio-view.ts"
import type { Blueprint, Group } from "../exact/blueprint.ts"
import { blank, makeDesign } from "./studio-project.ts"
import { form, type Active } from "./studio-form.ts"
import { dutyGrid } from "./studio-duty-grid.ts"

function assert(value:unknown,message:string):asserts value {
  if (!value) throw Error(message)
}
function panel(item="@"):StudioPanel {
  return {app:"requests",section:"grants",item,stamp:"test",release:"",state:"Draft",stale:false,saved:false,
    apps:[],tools:[],title:"",caption:"",group:"",rows:[],heading:"",description:"",matrices:[],graphs:[],layouts:[],
    terms:[],vocabulary:[],fields:[],controls:[],notes:[],review:"",testing:""}
}
const users=[{id:"u1",name:"Rae Kim"},{id:"u2",name:"Sam Lee"},{id:"u3",name:"Jo Park"}]
const app=makeDesign("records","Requests","Operations","requests")
const review={app:app.id,user:"u1",role:"reviewer"}
const editor={id:"u1",publish:true,assign:true}
const project:Blueprint={...blank(),apps:[app],assignments:[review]}
const ctx:Active={dir:"/tmp",project,people:users,editor,app}
const before=JSON.stringify(project.assignments)
const view=form(panel(),ctx)
dutyGrid(view,ctx)
assert(view.panel.matrices[0]?.rows.map(row=>row.id).join()==="u1,u2,u3","matrix rows use workspace identities")
assert(view.panel.matrices[0]?.actions.map(action=>action.id).join()==="editor,reviewer","matrix columns use app duty keys")
assert(view.panel.fields.every((field,index)=>field.key===JSON.stringify([users[Math.floor(index/2)]!.id,index%2===0?"editor":"reviewer"])),"form cells match row-major matrix order")
const submitted=(changes:Record<string,string>={})=>view.panel.fields.map(field=>changes[field.key]??field.value)
const safe={...ctx,project:{...project,assignments:[review]},editor:{...editor}}
const first=form(panel(),safe)
dutyGrid(first,safe)
const chosen=JSON.stringify(["u2","reviewer"])
const proposalValues=first.panel.fields.map(field=>field.key===chosen?"yes":field.value)
const reviewResult=await first.submit({command:"run",digest:"",values:proposalValues})
assert(reviewResult.readOnly && reviewResult.lines?.some(line=>line==="Grant · Sam Lee (u2) · Reviewer"),"review lists a person-level proposed grant")
assert(JSON.stringify(safe.project.assignments)===before,"review does not mutate the draft")
const saved=await first.submit({command:"save",digest:"",values:proposalValues})
assert(saved.lines?.length===1 && safe.project.assignments.length===2,"save writes the validated proposed duty")
assert(safe.project.assignments[0]===review,"unchanged assignments keep their original position and identity")
assert(safe.project.assignments[1]?.user==="u2" && safe.project.assignments[1]?.app===app.id,"new direct grants target only this app")
const grouped:Group={key:"reviewers",label:"Review team",members:["u2"],duties:[{app:app.id,role:"reviewer"}]}
const lockedProject:Blueprint={...blank(),apps:[app],assignments:[review],groups:[grouped]}
const lockedCtx:Active={...ctx,project:lockedProject}
const locked=form(panel(),lockedCtx)
dutyGrid(locked,lockedCtx)
const key=JSON.stringify(["u2","reviewer"])
const lockedField=locked.panel.fields.find(field=>field.key===key)!
assert(lockedField.options.length===1 && lockedField.options[0]?.id==="no","inherited duties cannot be changed through the direct grid")
let tamper=false
try { await locked.submit({command:"save",digest:"",values:locked.panel.fields.map(field=>field.key===key?"yes":field.value)}) }
catch { tamper=true }
assert(tamper && lockedProject.assignments.length===1,"tampered group cell cannot create a direct duplicate")
const lockedYes=form(panel(),{...lockedCtx,project:{...lockedProject,assignments:[review,{app:app.id,user:"u2",role:"reviewer"}]}})
dutyGrid(lockedYes,{...lockedCtx,project:{...lockedProject,assignments:[review,{app:app.id,user:"u2",role:"reviewer"}]}})
assert(lockedYes.panel.fields.find(field=>field.key===key)?.options[0]?.id==="yes","a direct grant through a group remains fixed and reviewable")
const noManager:Active={...ctx,editor:{...editor,assign:false}}
const blocked=form(panel(),noManager)
dutyGrid(blocked,noManager)
assert(blocked.panel.fields.length===0 && blocked.panel.controls.length===0,"a reader cannot submit access edits")
const cash=makeDesign("cash-count","Cash count","Finance","")
const cashProject:Blueprint={...blank(),apps:[cash],assignments:[{app:cash.id,user:"u1",role:"cashier"}]}
const cashCtx:Active={...ctx,app:cash,project:cashProject}
const cashForm=form(panel(),cashCtx)
dutyGrid(cashForm,cashCtx)
const conflicting=cashForm.panel.fields.map(field=>field.key===JSON.stringify(["u1","supervisor"])?"yes":field.value)
let refused=false
try { await cashForm.submit({command:"save",digest:"",values:conflicting}) }
catch(error) { refused=error instanceof Error && error.message.includes("different people") }
assert(refused && cashProject.assignments.length===1,"cash duties remain split between different identities")
const malformed=form(panel(),ctx)
dutyGrid(malformed,ctx)
const beforeMalformed=JSON.stringify(project.assignments)
const tampered=malformed.panel.fields.map(field=>field.key===JSON.stringify(["u2","reviewer"])?"granted":field.value)
let invalid=false
try { await malformed.submit({command:"save",digest:"",values:tampered}) }
catch(error) { invalid=error instanceof Error && error.message.includes("Check the value") }
assert(invalid && JSON.stringify(project.assignments)===beforeMalformed,"invalid values fail atomically without changing the source project")
console.log("Studio duty grid checks passed for matrix order, draft preview, exact access changes, locked group duties and cash role conflicts.")
