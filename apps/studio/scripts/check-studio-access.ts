import type { StudioPanel } from "../exact/studio-view.ts"
import type { Blueprint } from "../exact/blueprint.ts"
import { makeDesign, blank } from "./studio-project.ts"
import { form, type Active } from "./studio-form.ts"
import { accessMatrix, modelRoles, people } from "./studio-access.ts"

function assert(value: unknown, message: string): asserts value {
  if (!value) throw Error(message)
}

function panel(app: string, section: string, item = ""): StudioPanel {
  return { app,section,item,stamp:"test",release:"",state:"Draft",stale:false,saved:false,apps:[],tools:[],title:"",caption:"",group:"",rows:[],
    heading:"",description:"",matrices:[],graphs:[],layouts:[],terms:[],vocabulary:[],fields:[],controls:[],notes:[],review:"",testing:"" }
}

const peopleDirectory = [{id:"u1",name:"Rae Kim"},{id:"u2",name:"Sam Lee"},{id:"u3",name:"Sam Lee"}]
const app = makeDesign("records","Requests","Operations","requests")
const project: Blueprint = { ...blank(),apps:[app],assignments:[] }
const assignmentCount = () => project.assignments.length
const ctx: Active = {dir:"/tmp",project,people:peopleDirectory,editor:{id:"u1",publish:true,assign:true},app}

const add = form(panel(app.id,"people","+"))
people(add,ctx)
assert(add.panel.fields.find(field=>field.key==="user")?.value === "","adding a duty defaults to no person")
let ambiguous = false
try {
  await add.submit({command:"save",digest:"",values:["u1","reviewer","Rae Kim\nSam Lee"]})
} catch (error) {
  ambiguous = error instanceof Error && error.message === "“Sam Lee” matches more than one person. Use their identity ID."
}
assert(ambiguous && assignmentCount() === 0,"bulk assignment rejects ambiguous names without granting access")

const batch = form(panel(app.id,"people","+"))
people(batch,ctx)
const result = await batch.submit({command:"save",digest:"",values:["u1","reviewer","Rae Kim\nu2"]})
assert(result.message === "Added the direct Reviewer duty for 2 people in Requests.","batch assignment reports the grant source, app scope and people count")
assert(assignmentCount() === 2,"batch assignment writes one app-scoped grant per identity")
assert(project.assignments.every(grant => grant.app === app.id && grant.role === "reviewer"),"batch assignments use the selected app duty")

const matrix = accessMatrix(ctx,"people","user:u1")
const approve = matrix.actions.findIndex(action => action.id === "app_requests.approve")
const reviewCells = matrix.rows.find(row => row.id === "user:u1")!.cells
assert(matrix.selected === "user:u1" && approve >= 0,"matrix keeps the selected identity and includes each generated workflow action")
assert(matrix.caption.includes("Direct assignments and workspace group duties combine") && matrix.rows.find(row => row.id === "user:u1")!.tag === "Direct",
  "matrix names grant sources and marks a directly assigned person")
assert(reviewCells[approve]!.state === "constrained","the independent approval column explains its native actor check")
assert(matrix.rows.find(row => row.id === "user:u3")!.cells[approve]!.state === "none","unassigned identities receive no workflow grant")

const inheritedProject: Blueprint = {...project,groups:[{key:"review_team",label:"Review team",members:["u3"],duties:[{app:app.id,role:"reviewer"}]}]}
const inheritedCtx: Active = {...ctx,project:inheritedProject}
const inheritedMatrix = accessMatrix(inheritedCtx,"people","user:u3")
const inheritedRow = inheritedMatrix.rows.find(row => row.id === "user:u3")!
assert(inheritedRow.tag === "Group" && inheritedRow.detail.includes("Review team") && inheritedMatrix.caption.includes("Removing one source keeps access"),
  "matrix names the group source and explains overlapping grants")
const duplicateDirect = form(panel(app.id,"people","user:u3"))
people(duplicateDirect,inheritedCtx)
let inheritedDuplicate = false
try { await duplicateDirect.submit({command:"save",digest:"",values:["u3","reviewer",""]}) }
catch (error) { inheritedDuplicate = error instanceof Error && error.message.includes("already receives this duty through a group") }
assert(inheritedDuplicate && inheritedProject.assignments.filter(grant => grant.user === "u3").length === 0,
  "adding a duplicate direct grant is refused while the group remains its source")

const inheritedBatch = form(panel(app.id,"people","+"))
people(inheritedBatch,inheritedCtx)
let batchRefused = false
try { await inheritedBatch.submit({command:"save",digest:"",values:["u1","reviewer","u1\nu3"]}) }
catch (error) { batchRefused = error instanceof Error && error.message.includes("already receives this duty through a group") }
assert(batchRefused && inheritedProject.assignments.length===2,"an inherited duty anywhere in a bulk assignment rejects the entire change")
const matrixEdit = form(panel(app.id,"people","user:u2"))
people(matrixEdit,ctx)
assert(matrixEdit.panel.item==="1","the matrix points to the exact direct grant when saving")
const reopened = form(panel(app.id,"people",matrixEdit.panel.item))
people(reopened,ctx)
assert(JSON.stringify(reopened.panel.fields)===JSON.stringify(matrixEdit.panel.fields),"the submitted fields match the assignment selected from the matrix")
assert(duplicateDirect.panel.item === "user:u3","the group-only person remains selected for a new direct assignment")
const roleForm = form(panel(app.id,"roles","editor"))
modelRoles(roleForm,ctx)
await roleForm.submit({command:"save",digest:"",values:["Content editor","yes","yes"]})
assert(app.model.roles.find(role => role.key === "editor")?.label === "Content editor","existing duty editing preserves its stable key")

const noManager: Active = { ...ctx,editor:{...ctx.editor,assign:false} }
const readOnly = form(panel(app.id,"people","+"))
people(readOnly,noManager)
assert(!readOnly.panel.controls.some(control => control.id === "save"),"assignment controls require access management permission")

const reassignmentProject: Blueprint = {...blank(),apps:[app],assignments:[{app:app.id,user:"u2",role:"reviewer"}]}
const reassignmentCtx: Active = {...ctx,project:reassignmentProject}
const editForm = form(panel(app.id,"people","0"))
people(editForm,reassignmentCtx)
await editForm.submit({command:"save",digest:"",values:["u1","reviewer"]})
assert(reassignmentProject.assignments[0]!.user === "u1","editing an assignment transfers its grant to the selected workspace identity")
assert(accessMatrix(reassignmentCtx,"people").rows.find(row => row.id === "user:u2")!.cells[approve]!.state === "none","the previous assignee loses the app actions after reassignment")

const cash = makeDesign("cash-count","Cash count","Finance","")
const cashProject: Blueprint = { ...blank(),apps:[cash],assignments:[{app:cash.id,user:"u1",role:"cashier"}] }
const cashCtx: Active = {...ctx,app:cash,project:cashProject}
const cashForm = form(panel(cash.id,"people","+"))
people(cashForm,cashCtx)
let separated = false
try {
  await cashForm.submit({command:"save",digest:"",values:["u1","supervisor",""]})
} catch (error) {
  separated = error instanceof Error && error.message.includes("different people")
}
assert(separated,"the native separation rule blocks cashier and supervisor duties for the same person")
const cashMatrix = accessMatrix({...ctx,app:cash,project:cashProject},"roles","role:supervisor")
assert(cashMatrix.actions.some(action => action.id === "reveal:treasury.blind_count") && cashMatrix.actions.some(action => action.id === "declassify:treasury.blind_count"),"cash count matrix includes native reveal and declassification grants")
assert(cashMatrix.actions.some(action => action.id === "treasury.reconcile_count" && action.label === "Reconcile Count"),"cash count matrix lists exact action grant ids")

const receivables = makeDesign("receivables","Receivables","Finance","")
const receivablesProject: Blueprint = {...blank(),apps:[receivables],assignments:[{app:"receivables",user:"u1",role:"collector"}]}
const receivablesCtx: Active = {...ctx,app:receivables,project:receivablesProject}
receivables.model.rules.push({key:"cap",on:"propose_allocation",field:"amount",operator:"le",value:"100.30",label:"Request a smaller allocation"})
const receivablesMatrix = accessMatrix(receivablesCtx,"roles","role:collector")
const proposalColumn = receivablesMatrix.actions.findIndex(action => action.id === "receivables.propose_allocation")
const cap = receivablesMatrix.rows.find(r => r.id === "role:collector")?.cells[proposalColumn]
assert(cap?.state === "constrained" && cap.detail.includes("at most 100.30"),"amount limits qualify the effective permission")
assert(receivablesMatrix.actions.some(action => action.id === "receivables.apply_allocation"),"built-in matrix lists the native granted action id")
assert(receivablesMatrix.actions.some(action => action.id === "receivables.decide_allocation"),"built-in matrix covers reviewer actions as well as collector actions")
console.log("Studio access checks passed.")
