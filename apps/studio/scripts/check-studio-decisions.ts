import { dutyOf, projectOf } from "./studio-ontology.ts"
import { strict as assert } from "node:assert"
import type { StudioPanel } from "../exact/studio-view.ts"
import type { Blueprint } from "../exact/blueprint.ts"
import { makeDesign } from "./studio-project.ts"
import { starterModel } from "./model-source.ts"
import { form, type Active } from "./studio-form.ts"
import { decisions } from "./studio-decisions.ts"

function panel(app:string,item:string):StudioPanel {
  return {app,section:"decisions",item,stamp:"decision-check",release:"",state:"Draft",stale:false,saved:false,
    apps:[],tools:[],title:"",caption:"",group:"",rows:[],heading:"",description:"",decisions:[],matrices:[],graphs:[],layouts:[],terms:[],vocabulary:[],
    fields:[],controls:[],notes:[],review:"",testing:""}
}

function assertUniqueCodes(rows:NonNullable<StudioPanel["decisions"]>) {
  assert.equal(new Set(rows.map(row=>row.code)).size,rows.length,"one row represents each refusal code")
  assert(rows.every(row=>row.id&&row.action&&row.scope&&row.requirement&&row.reason&&row.code))
}

const app=makeDesign("records","Leave requests","People","leave-requests")
app.model=starterModel()
app.model.fields.push({key:"days",label:"Days",kind:"int",required:true})
app.model.rules.push({key:"valid_days",label:"Choose between 1 and 30 days",on:"approve",field:"days",operator:"ge",value:"1",
  conditions:[{field:"days",operator:"le",value:"30"}],combine:"all",when:[{field:"name",operator:"present",value:""}]})
app.model.steps.find(step=>step.key==="approve")!.when=[{field:"days",operator:"gt",value:"10"}]
const people=[{id:"sam",name:"Sam"},{id:"kim",name:"Kim"},{id:"alex",name:"Alex"}]
const project:Blueprint=projectOf([app],[{user:"sam",duty:dutyOf(app,"editor")},{user:"kim",duty:dutyOf(app,"reviewer")}])
const ctx:Active={app,project,people,dir:"/tmp",editor:{id:"alex",assign:true,publish:true}}

const create=form(panel(app.id,"create"))
let lastCases:unknown[]=[]
let callCount=0
const run=async (_stamp:string,_app:string,cases:typeof lastCases)=>{
  callCount++
  lastCases=cases
  return {checks:[],outcome:"blocked" as const,stopped:"company_leave_requests.missing_field",message:"A required field has no value.",lines:["Create · refused"]}
}
decisions(create,ctx,run)
const createRows=create.panel.decisions!
assertUniqueCodes(createRows)
assert.deepEqual(createRows.map(row=>row.code),["action.permission_denied","company_leave_requests.missing_field"])
assert.equal(createRows[0]?.requirement,"Editor")
assert(create.panel.fields.some(field=>field.key==="in_name")&&create.panel.fields.some(field=>field.key==="in_days"),"create values are editable")
const createValues=Object.fromEntries(create.panel.fields.map(field=>[field.key,field.value]))
createValues.in_name=""
const createResult=await create.submit({command:"run",digest:"",values:Object.values(createValues)})
assert.equal(callCount,1)
assert.equal((createResult as {outcome?:string}).outcome,"blocked")
assert.equal((createResult as {stopped?:string}).stopped,"company_leave_requests.missing_field")
const createCases=lastCases as Array<{action:string;user:string;expect:string;values:Record<string,string>}>
assert.deepEqual(createCases,[{action:"create",user:"sam",expect:"ok",values:{reference:"decision-sample",name:"",days:"1"}}])

const edit=form(panel(app.id,"edit"))
decisions(edit,ctx,run)
assertUniqueCodes(edit.panel.decisions!)
assert.equal(edit.panel.decisions?.[0]?.requirement,"Editor")
assert.equal(edit.panel.decisions?.[1]?.code,"company_leave_requests.edit_locked")
assert.equal(edit.panel.decisions?.[2]?.code,"company_leave_requests.missing_field")
assert(edit.panel.fields.some(field=>field.key==="actor0"),"edit what-if chooses the record creator")
assert(edit.panel.fields.some(field=>field.key==="before_name")&&edit.panel.fields.some(field=>field.key==="in_name"),"edit separates existing values from edits")
const editValues=Object.fromEntries(edit.panel.fields.map(field=>[field.key,field.value]))
await edit.submit({command:"run",digest:"",values:Object.values(editValues)})
const editCases=lastCases as Array<{action:string;user:string;values:Record<string,string>}>
assert.deepEqual(editCases.map(item=>item.action),["create","edit"])
assert.equal(editCases[0]?.values.reference,"decision-sample")
assert.equal(editCases[1]?.values.previous,"1")

const approve=form(panel(app.id,"approve"))
decisions(approve,ctx,run)
const approveRows=approve.panel.decisions!
assertUniqueCodes(approveRows)
assert.deepEqual(approveRows.map(row=>row.code),["action.permission_denied","company_leave_requests.wrong_stage","company_leave_requests.independent_step","company_leave_requests.route_condition","company_leave_requests.valid_days"])
assert.equal(approveRows[3]?.requirement,"Days is above 10")
assert.equal(approveRows[4]?.when,"Name has a value")
assert.equal(approveRows[4]?.requirement,"Days is at least 1 and Days is at most 30")
assert.equal(approveRows[4]?.reason,"Choose between 1 and 30 days")
for (const key of ["actor0","actor1","user"]) assert(approve.panel.fields.some(field=>field.key===key),"the path exposes every actor including its creator and target")
assert(approve.panel.fields.some(field=>field.key==="in_days"),"workflow what-if keeps create values editable")
const approveValues=Object.fromEntries(approve.panel.fields.map(field=>[field.key,field.value]))
await approve.submit({command:"run",digest:"",values:Object.values(approveValues)})
const approveCases=lastCases as Array<{action:string;user:string;values:Record<string,string>}>
assert.deepEqual(approveCases.map(item=>item.action),["create","submit","approve"])
assert.deepEqual(approveCases.map(item=>item.values.previous),[undefined,"1","2"])
assert.equal(approveCases[0]?.values.reference,"decision-sample")

console.log("Studio decision checks passed for refusal order, rule conditions, unique refusal codes, editable actors and native what-if cases.")
