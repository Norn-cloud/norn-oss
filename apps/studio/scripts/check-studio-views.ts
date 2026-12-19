import { projectOf } from "./studio-ontology.ts"
import assert from "node:assert/strict"
import type { AppDesign } from "../exact/blueprint.ts"
import { checkViews, viewMetrics, sourceSelection } from "../exact/record-views.ts"
import { form } from "./studio-form.ts"
import { studioIntent } from "../exact/intent.ts"
import { views } from "./studio-views.ts"
import type { StudioPanel } from "../exact/studio-view.ts"
import type { CellRow, WorkItem } from "../exact/work-items.ts"

const app:AppDesign = {id:"invoices",source:"company_invoice",name:"Invoice",bindings:{editor:"company_invoice_editor",reviewer:"company_invoice_reviewer"},title:"Invoices",space:"Finance",kind:"records",size:12,accent:"indigo",pipeline:null,destinations:{},
  model:{fields:[{key:"name",label:"Name",kind:"text",required:true},{key:"amount",label:"Amount",kind:"int",required:false}],
    roles:[{key:"editor",label:"Editor",create:true,edit:true},{key:"reviewer",label:"Reviewer",create:false,edit:false}],rules:[],initial:"draft",
    steps:[{key:"submit",label:"Submit for review",from:"draft",to:"pending",role:"editor",independent:false},
      {key:"approve",label:"Approve",from:"pending",to:"approved",role:"reviewer",independent:true}]}}
app.views = [
  {key:"needs_review",label:"Needs review",stage:"draft",combine:"all",conditions:[{field:"amount",operator:"ge",value:"100"}]},
  {key:"large_or_named",label:"Large or named",stage:"approved",combine:"any",conditions:[{field:"amount",operator:"ge",value:"500"},{field:"name",operator:"eq",value:"INV-X"}]},
]
checkViews(app)
assert.throws(() => checkViews({...app,views:[...app.views!,{...app.views![0]!}]}),/already used|distinct label/)
assert.throws(() => checkViews({...app,views:[{...app.views![0]!,stage:"unknown"}]}),/stage/)
assert.throws(() => checkViews({...app,views:[{...app.views![0]!,conditions:[{field:"unknown",operator:"eq",value:"x"}]}]}),/field/)

const fields = Object.fromEntries(app.model.fields.map(field => [field.key,field.kind === "int" ? 0 : ""]))
const rows:CellRow[] = [
  {id:"a",version:1,values:{...fields,stage:"draft",amount:120,reference:"INV-A"},state:"active"},
  {id:"b",version:1,values:{...fields,stage:"draft",amount:50,reference:"INV-B"},state:"active"},
  {id:"c",version:1,values:{...fields,stage:"approved",amount:600,reference:"INV-C"},state:"active"},
  {id:"d",version:1,values:{...fields,stage:"approved",amount:20,name:"INV-X"},state:"active"},
  {id:"e",version:1,values:{...fields,stage:"draft",amount:900,name:"INV-E"},state:"active"},
]
const item = (id:string):WorkItem => ({id,version:1,title:id,amount:"",status:"",tone:"neutral",owner:"",reason:"",attention:false,
  contributions:{},facts:[],history:[],offers:[]})
const items = ["a","b","c","d"].map(item)
const metrics = viewMetrics(app,items,rows)
assert.deepEqual(metrics.map(({id,value}) => [id,value]),[["view:needs_review","1"],["view:large_or_named","2"]])
assert.deepEqual(items.map(row => Object.keys(row.contributions)),[["view:needs_review"],[],["view:large_or_named"],["view:large_or_named"]])
assert.equal(items.some(row => row.id === "e"),false,"records outside the supplied visible queue must not contribute")
const noLongerMatching = {...rows[0]!,values:{...rows[0]!.values,amount:10}}
viewMetrics(app,[items[0]!],[noLongerMatching])
assert.deepEqual(Object.keys(items[0]!.contributions),[],"recalculation clears stale saved-view contributions")
const anyApp = {...app,views:[{...app.views![1]!,combine:"any" as const}]}
assert.equal(viewMetrics(anyApp,[item("c"),item("d")],rows)[0]?.value,"2")
const stageOnly = {...app,views:[{key:"drafts",label:"Drafts",stage:"draft",combine:"all" as const,conditions:[]}]}
assert.equal(viewMetrics(stageOnly,[item("a"),item("b")],rows)[0]?.value,"2")
const otherView={...app,id:"second",views:[{...app.views![0]!,conditions:[{field:"amount",operator:"lt" as const,value:"100"}]}]}
const sourceRows={rows:items,records:rows.map(row=>({...row,values:{...row.values,reference:row.id}})),metrics:[],offers:[],empty:""}
const link={app:"second",view:"needs_review",columns:[]}
assert.deepEqual(sourceSelection(otherView,link,sourceRows).map(row=>row.id),["b"],
  "a shared object read uses the selected source app’s own view even when another app has the same view key")
const allStages = {...app,views:[{key:"open",label:"Open records",stage:"",combine:"all" as const,conditions:[]}]}
assert.equal(viewMetrics(allStages,[item("a"),item("c")],rows)[0]?.value,"2")
assert.throws(() => viewMetrics(app,[item("a"),item("a")],rows),/duplicate/)
assert.throws(() => viewMetrics(app,[item("a")],[rows[0]!,rows[0]!]),/duplicate/)

function panel(itemKey:string):StudioPanel {
  return {app:app.id,section:"views",item:itemKey,stamp:"",release:"",state:"draft",stale:false,saved:false,
    apps:[],tools:[],title:"",caption:"",group:"",rows:[],heading:"",description:"",matrices:[],graphs:[],layouts:[],terms:[],vocabulary:[],
    fields:[],controls:[],notes:[],review:"",testing:""}
}
const editor = {dir:"",project:projectOf([app]),people:[],editor:{id:"tester",assign:true,publish:false}}
const formEdit = form(panel("needs_review"))
views(formEdit, {...editor,app})
const terms = app.model.fields.map(field => ({id:field.key,kind:field.kind,flag:field.required}))
const sentence = studioIntent("views","en",app.title,terms,formEdit.panel.fields)
assert.equal(sentence.warning,"")
assert.equal(sentence.words.map(word => word.text).join(" "),"Show records in draft where Amount is at least 100 .")
assert.deepEqual(sentence.fields.map(field => field.key),["label","stage","condition1_field","condition1_operator","condition1_value"])
assert.equal(sentence.add[0]!.id,"condition2_field")
const saved = await formEdit.submit({command:"save",digest:"",values:formEdit.panel.fields.map(field => field.value)})
assert.equal(saved.item,"needs_review")
assert.equal(app.views![0]?.label,"Needs review")
const formCreate = form(panel("+"))
views(formCreate,{...editor,app})
const emptySentence = studioIntent("views","es",app.title,terms,formCreate.panel.fields)
assert.equal(emptySentence.words.map(word => word.text).join(" "),"Mostrar registros en todas las etapas .")
assert.equal(emptySentence.add[0]!.id,"condition1_field")
const input = Object.fromEntries(formCreate.panel.fields.map(field => [field.key,field.value]))
input.label = "Waiting on owner"
input.key = "waiting_owner"
const created = await formCreate.submit({command:"save",digest:"",values:formCreate.panel.fields.map(field => input[field.key]!)})
assert.equal(created.item,"waiting_owner")
assert.equal(app.views!.length,3)
const formMove = form(panel("waiting_owner"))
views(formMove,{...editor,app})
const moved = await formMove.submit({command:"up",digest:"",values:formMove.panel.fields.map(field => field.value)})
assert.equal(moved.message,"Saved view moved.")
assert.equal(app.views![1]?.key,"waiting_owner")
const formRemove = form(panel("waiting_owner"))
views(formRemove,{...editor,app})
const removed = await formRemove.submit({command:"remove",digest:"",values:formRemove.panel.fields.map(field => field.value)})
assert.equal(removed.item,"")
assert.equal(app.views!.length,2)

console.log("Studio saved view checks passed")
