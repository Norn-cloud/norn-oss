import assert from "node:assert/strict"
import { join } from "node:path"
import { duplicateProjection } from "./studio-reuse.ts"
import { impact } from "./studio-compile.ts"
import { appsForGrants, checkAccessChange, checkBlueprint, makeDesign } from "./studio-project.ts"
import { modelNamespace } from "../exact/blueprint.ts"
import { bindNewObject, projectOf } from "./studio-ontology.ts"
import { modelProgram } from "./model-source.ts"
import { WorkCatalogSchema } from "../exact/studio-boundary.ts"
import { decodeStrict } from "../exact/studio-schema.ts"
import { exportStudioApp, importStudioApp } from "./studio-transfer.ts"

const source=makeDesign("records","Leave requests","People","leave-requests")
source.source="app_leave_requests"
source.destinations={}
source.name=source.title
source.bindings={}
bindNewObject(source)
source.model.fields.push({key:"days",label:"Days",kind:"int",required:true})
source.model.rules.push({key:"separate_reviewer",label:"Ask someone else",on:"approve",field:"",operator:"present",value:"",kind:"different_both"})
source.destinations[modelNamespace(source)+".approve"]="queue"
source.model.steps[0]!.task=false
source.titleField="name"
source.summaryField="days"
source.icon="timer"
source.history=true
source.identity={icon:"leave",tone:"petrol"}
source.blocks=[{key:"pending_count",kind:"count",label:"Awaiting review",field:"",stage:"pending",text:""}]
source.views=[{key:"extended",label:"Extended leave",stage:"",combine:"all",conditions:[{field:"days",operator:"gt",value:"10"}]}]
source.vocabulary=[{key:"record",en:"the leave request",fr:"la demande de congé",es:"la solicitud de permiso",ar:"طلب الإجازة"}]
source.pipeline!.fields.push({column:"days",field:"days",transform:"copy"})
source.pipeline!.steps=[{key:"trim_name",label:"Trim name",field:"name",operation:"trim",value:"",replacement:"",when:[{field:"days",operator:"le",value:"10"}]}]
source.examples=[{key:"one",label:"Secret test",steps:[{action:"create",user:"secret-actor",expect:"ok",values:{}}]}]
source.scenario=[{action:"app_leave_requests.approve",user:"private-person",expect:"allow",values:{name:"A"}}]
source.sampleCsv="name,days\nPrivate,4"

const duplicate=duplicateProjection({...source,surfaces:[],feed:{app:"source",view:"",columns:[]}},"other","Other requests","Review")
assert.equal(duplicate.source,source.source)
assert.deepEqual(duplicate.views,source.views)
for (const key of ["model","bindings","history","feed","surfaces","examples","sampleCsv","scenario"]) assert(!Object.hasOwn(duplicate,key))
duplicate.views![0]!.label="Large requests"
assert.equal(source.views[0]!.label,"Extended leave")
const exported=exportStudioApp(source)
assert.equal(exported,exportStudioApp(source),"exports use canonical key order")
assert(!exported.includes("leave-requests")&&!exported.includes("private-person")&&!exported.includes("Private,4"),"export omits source app identity, assignments and private examples")
const imported=importStudioApp(exported,{id:"leave-requests-copy",title:"Leave requests copy",space:"People",existingIds:[],existingSources:[]})
assert.equal(imported.model.steps[0]?.task,false)
assert.equal(imported.id,"leave-requests-copy")
assert.equal(imported.source,"company_leave_requests_copy")
const keyedImport=importStudioApp(exported,{id:"leave-requests-keyed",title:"Leave requests copy",space:"People",objectKey:"leave_review",existingIds:[],existingSources:[]})
assert.equal(keyedImport.source,"company_leave_review")
assert.throws(()=>importStudioApp(exported,{id:"another-copy",title:"Another copy",space:"People",objectKey:"leave_review",existingIds:[],existingSources:["company_leave_review"]}),/already uses this ID/)
assert.equal(imported.title,"Leave requests copy")
assert.equal(imported.space,"People")
assert.deepEqual(imported.identity,{icon:"leave",tone:"petrol"},"the chosen icon and colour travel with the app")
assert.throws(()=>importStudioApp(exported.replace('"petrol"','"red"'),{id:"wrong-colour",title:"Wrong colour",space:"People",existingIds:[],existingSources:[]}))
assert.equal(imported.model.rules[0]?.kind,"different_both")
assert.equal(imported.views?.[0]?.key,"extended")
assert.equal(imported.blocks?.[0]?.label,"Awaiting review")
assert.equal(imported.vocabulary?.[0]?.ar,"طلب الإجازة")
assert.equal(imported.pipeline?.steps?.[0]?.operation,"trim")
assert.deepEqual(imported.pipeline?.steps?.[0]?.when,source.pipeline!.steps![0]?.when)
assert(!("examples" in imported)&&!exported.includes("Secret test")&&!exported.includes("secret-actor"))
assert.equal(imported.destinations[modelNamespace(imported)+".approve"],"queue","record destinations are rebound to the new object identity")
assert(!("scenario" in imported)&&!("sampleCsv" in imported),"private test inputs do not enter the imported design")
assert.throws(()=>importStudioApp(exported,{id:"leave-requests-copy",title:"Duplicate",space:"People",existingIds:["leave-requests-copy"],existingSources:[]}),/already uses this address/)

const independentOf={source:source.source,reason:'Internal leave and contractor "time off" have separate schedules.'}
const separate={...imported,independentOf}
const project=projectOf([source,separate])
checkBlueprint(project,[])
assert.equal(exportStudioApp(separate),exportStudioApp(imported))
assert(!Object.hasOwn(duplicateProjection(separate,"review","Review","People"),"independentOf"))
const joined=projectOf([source,imported])
assert(!modelProgram(joined.objects).includes("distinctFrom"))
const nonManager={id:"author",publish:true,assign:false}
assert.throws(()=>checkAccessChange(joined,project,nonManager),/permission to assign roles/)
assert.throws(()=>checkAccessChange(project,joined,nonManager),/permission to assign roles/)
assert(impact(joined,project).some(line=>line.includes(independentOf.reason)))
assert(impact(project,joined).some(line=>line.includes("Remove the separation reason")))
const declarations=modelProgram(project.objects).split("\n").filter(line=>line.includes("distinctFrom"))
assert.equal(declarations.length,1)
assert(declarations[0]!.includes(JSON.stringify(source.source+".Record")) && declarations[0]!.includes(JSON.stringify(independentOf.reason)))
for (const peer of [imported.source,"company_missing"])
  assert.throws(()=>checkBlueprint(projectOf([source,{...separate,independentOf:{...independentOf,source:peer}}]),[]),/different company record type/)
const {catalog}=appsForGrants({blueprint:project,pages:[]},[{source:imported.source,role:"editor"}])
assert.deepEqual(catalog.objects.map(object=>object.source),[imported.source])
assert(!Object.hasOwn(catalog.objects[0]!,"independentOf"))
assert.throws(()=>decodeStrict(WorkCatalogSchema,{...catalog,objects:[{...catalog.objects[0],independentOf}]}))

const dir=join(import.meta.dir,"../exact")
const finance=makeDesign("receivables","Receivables","Finance","")
finance.source="receivables"
finance.name=finance.title
finance.bindings={}
bindNewObject(finance)
finance.model.rules.push({key:"order_ceiling",label:"Order cap",on:"open_receivable",field:"amount",operator:"le",value:"50000.00"})
finance.destinations["receivables.propose_allocation"]="queue"
const financialExport=exportStudioApp(finance)
const template=JSON.parse(financialExport)
const fixed=(candidate:unknown) => importStudioApp(JSON.stringify(candidate),{id:"receivables",title:"New desk",space:"Finance",existingIds:[],existingSources:[]},[],dir)
assert.throws(()=>importStudioApp(financialExport,{id:"receivables",title:"New desk",space:"Finance",existingIds:[],existingSources:[]}),/definitions directory/)
assert.throws(()=>fixed({...template,app:{...template.app,model:{...template.app.model,fields:source.model.fields}}}))
assert.throws(()=>fixed({...template,app:{...template.app,destinations:{"receivables.open_receivable":"record"}}}))
assert.throws(()=>fixed({...template,app:{...template.app,pipeline:null}}))
assert.throws(()=>importStudioApp(financialExport,{id:"receivables",title:"New desk",space:"Finance",existingIds:["receivables"],existingSources:[]},[],dir),/already uses this address/)
const financeImport=importStudioApp(financialExport,{id:"receivables",title:"Receivables review",space:"Finance",existingIds:[],existingSources:[]},[],dir)
assert.equal(financeImport.model.rules[0]?.value,"50000.00")
assert.equal(financeImport.destinations["receivables.propose_allocation"],"queue")
assert.throws(()=>importStudioApp(financialExport,{id:"cash-count",title:"Receivables review",space:"Finance",existingIds:[],existingSources:[]},[],dir),/different installed template/)
const cash=makeDesign("cash-count","Cash count","Finance","")
assert.equal(importStudioApp(exportStudioApp(cash),{id:"cash-count",title:"Till",space:"Finance",existingIds:[],existingSources:[]},[],dir).kind,"cash-count")

const reject=(input:unknown) => assert.throws(()=>importStudioApp(typeof input==="string"?input:JSON.stringify(input),{id:"copy",title:"Copy",space:"People",existingIds:[],existingSources:[]}))
const parsed=JSON.parse(exported) as Record<string,any>
reject({...parsed,version:99})
reject({...parsed,extra:"ignored?"})
reject({...parsed,app:{...parsed.app,independentOf}})
reject({...parsed,app:{...parsed.app,scenario:[]}})
reject({...parsed,app:{...parsed.app,examples:[]}})
reject({...parsed,app:{...parsed.app,pipeline:{...parsed.app.pipeline,steps:[{...parsed.app.pipeline.steps[0],when:[{field:"days",operator:"lt",value:"3",callback:"do"}]}]}}})
reject({...parsed,app:{...parsed.app,assignments:[]}})
reject({...parsed,app:{...parsed.app,surfaces:[]}})
reject({...parsed,app:{...parsed.app,destinations:{approve:["queue"]}}})
reject({...parsed,app:{...parsed.app,destinations:{create:"record"}}})
reject({...parsed,app:{...parsed.app,destinations:{"app_other.approve":"queue"}}})
reject({...parsed,app:{...parsed.app,model:{...parsed.app.model,steps:[{...parsed.app.model.steps[0],source:"evil"}]}}})
reject(JSON.stringify({format:"norn-studio-app",version:1,app:JSON.parse('{"kind":"records","destinations":{"__proto__":"queue"}}')}))
assert.throws(()=>importStudioApp(" ".repeat(128_001),{id:"copy",title:"Copy",space:"People",existingIds:[],existingSources:[]}),/under 128 KB/)
assert.throws(()=>importStudioApp(exported,{id:"../escape",title:"Copy",space:"People",existingIds:[],existingSources:[]}))

process.stdout.write("Studio app transfer checks passed for canonical record exports, finance templates, identity rebinding and rejected inputs.\n")
