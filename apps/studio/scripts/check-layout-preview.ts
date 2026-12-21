import { projectOf } from "./studio-ontology.ts"
import assert from "node:assert/strict"
import type { AppDesign } from "../exact/blueprint.ts"
import { starterModel } from "./model-source.ts"
import { layoutPreview, studioLayout } from "../exact/layout-preview.ts"
import { form } from "./studio-form.ts"
import { blocks } from "./studio-blocks.ts"
import type { StudioPanel } from "../exact/studio-view.ts"

const app:AppDesign = {id:"layout-check",source:"company_time_off",name:"Time off",bindings:{editor:"company_time_off_editor",reviewer:"company_time_off_reviewer"},title:"Time off",space:"People",accent:"indigo",size:12,kind:"records",model:starterModel(),pipeline:null,destinations:{},
  titleField:"name",summaryField:"amount",blocks:[
    {key:"guide",kind:"instruction",label:"Before you begin",field:"",stage:"",text:"Check your dates."},
    {key:"requests",kind:"count",label:"Requests",field:"",stage:"draft",text:""},
    {key:"amount_total",kind:"total",label:"Requested days",field:"amount",stage:"",text:""},
    {key:"status_list",kind:"list",label:"Requesters",field:"name",stage:"",text:""},
    {key:"name_value",kind:"field",label:"Requester",field:"name",stage:"",text:""},
  ]}
app.model.fields.push({key:"amount",label:"Days",kind:"int",required:true})
assert.deepEqual(layoutPreview(app,"").rows.map(row=>row.amount),["1","2","3"])
app.model.rules.push({key:"valid_days",label:"Use 1 to 30 days",on:"all",field:"amount",operator:"ge",value:"1",conditions:[{field:"amount",operator:"le",value:"30"}]})
const ordered=studioLayout(layoutPreview({...app,blocks:[]},""),[],"sample-002")
assert.deepEqual(ordered.highlights.map(item=>[item.label,item.value]),[["Days","2"],["Stage","Pending"]])
assert.deepEqual(ordered.progress.map(phase=>phase.state),["done","current","upcoming"])
assert.equal(ordered.actions[0]?.target,"company_time_off.approve")
const lowerBound=structuredClone(app)
lowerBound.model.rules[0]!.conditions=[]
assert.deepEqual(layoutPreview(lowerBound,"").rows.map(row=>row.amount),["1","2","3"])
const recordsOnly=studioLayout(layoutPreview({...app,model:starterModel("Supplier",false),blocks:[]},""),[],"")
assert.equal(recordsOnly.rows[0]?.status,"Active")
assert.deepEqual([recordsOnly.highlights,recordsOnly.progress,recordsOnly.actions],[[],[],[]])
app.model.steps[0]!.when = [{field:"name",operator:"eq",value:"Sample 1"}]

const preview = layoutPreview(app,"name_value")
assert.equal(preview.selected,"name_value")
assert.equal(preview.rows.length,3)
assert.equal(preview.rows[0]?.id,"sample-001")
assert.equal(preview.rows[0]?.amountLabel,"Days")
assert.deepEqual(layoutPreview({...app,titleField:undefined,summaryField:undefined},"name_value").rows,preview.rows)
assert.equal(layoutPreview({...app,summaryField:"name"},"name_value").rows[0]?.amount,"")
assert(preview.blocks.some(block => block.kind === "field" && block.value !== "—"))
assert(preview.blocks.some(block => block.kind === "count" && block.detail.includes("Draft")))
assert(preview.blocks.some(block => block.kind === "total" && block.value !== "Unavailable"))
assert(preview.blocks.some(block => block.kind === "instruction" && block.value === "Check your dates."))
const firstRecord = studioLayout(preview,[],"sample-001")
assert.deepEqual([firstRecord.highlights,firstRecord.progress],[[],[]])
assert.equal(firstRecord.actions[0]?.label,"Submit for review")
assert.equal(studioLayout(preview,[],"sample-003").actions.length,0)
assert.equal(studioLayout(preview,[],"sample-002").actions[0]?.label,"Approve")
assert.equal(studioLayout(preview,[],"sample-002").facts.find(fact => fact.id === "amount")?.value,"2")
assert.equal(studioLayout(preview,[],"sample-002").facts.length,app.model.fields.length)
assert(preview.rows.every(row => Number(row.values.find(value => value.id === "amount")?.value) >= 1 && Number(row.values.find(value => value.id === "amount")?.value) <= 30))
assert.deepEqual(preview.rows.map(row => row.values.find(value => value.id === "amount")?.value),["1","2","30"])
assert.equal(studioLayout(preview,[],"sample-001").blocks.find(block => block.id === "amount_total")?.value,"33")
assert(preview.quickAdds.some(item => item.id === "+total"))
assert.equal(layoutPreview(app,"+list").ghost,"list")
assert.equal(layoutPreview(app,"+").ghost,"field")
const maxBlocks = structuredClone(app)
maxBlocks.blocks = Array.from({length:16},(_,index) => ({key:index === 0 ? "preview_new" : `block_${index}`,kind:"field" as const,label:`Field ${index}`,field:"name",stage:"",text:""}))
assert(layoutPreview(maxBlocks,"+count").blocks.some(block => block.id === "+count"))
assert.equal(layoutPreview(maxBlocks,"+count").blocks.filter(block => block.key === "preview_new").length,1)
const edits = (values:Record<string,string>) => Object.entries(values).map(([key,value],index) => ({index,key,label:key,value,hint:"",multiline:false,options:[]}))
const configured = studioLayout(layoutPreview(app,""),edits({title:"Time off calendar",space:"Time",icon:"activity",accent:"amber",size:"2",titleField:"amount",summaryField:"name"}),"sample-002")
assert.deepEqual([configured.title,configured.space,configured.icon,configured.accent,configured.size],["Time off calendar","Time","activity","amber",2])
assert.deepEqual(configured.rows.map(row => row.title),["1","2"])
assert.deepEqual([configured.previous,configured.next,configured.start],["","sample-003",0])
const last=studioLayout(preview,edits({size:"2",titleField:"amount",summaryField:"name"}),configured.next)
assert.deepEqual([last.previous,last.next,last.start],["sample-001","",2])
assert.deepEqual(last.rows.map(row => [row.title,row.amount,row.selected]),[["30","Sample 3",true]])
assert.equal(last.blocks.find(block => block.id === "amount_total")?.value,"33")
const one=studioLayout(preview,edits({size:"1"}),"sample-002")
assert.deepEqual([one.previous,one.next,one.rows.length,one.rows[0]?.selected],["sample-001","sample-003",1,true])
assert.equal(configured.rows[1]?.amount,"Sample 2")
assert.equal(configured.rows[1]?.selected,true)
for (const size of ["99","01","0","2e0","-3",""])
  assert.equal(studioLayout(preview,edits({size}),"").size,app.size)
assert.equal(studioLayout(preview,edits({titleField:"amount",summaryField:"amount"}),"").rows[0]?.amount,"")
const liveField = studioLayout(preview,edits({label:"Requested days",kind:"field",field:"amount",stage:"",text:""}),"sample-002")
assert(liveField.blocks.some(block => block.id === "name_value" && block.label === "Requested days" && block.value === "2"))
assert.deepEqual(liveField.blocks.map(block => block.id),preview.blocks.map(block => block.id))
const liveCount = studioLayout(layoutPreview(app,"requests"),edits({label:"Pending requests",kind:"count",field:"",stage:"pending",text:""}),"sample-002")
assert(liveCount.blocks.some(block => block.id === "requests" && block.label === "Pending requests" && block.value === "1"))
const liveGhost = studioLayout(layoutPreview(app,"+list"),edits({label:"New list",kind:"list",field:"name",stage:"",text:""}),"sample-001")
assert(liveGhost.blocks.some(block => block.id === "+list" && block.label === "New list" && block.value === "3 records"))
const blankGhost = studioLayout(layoutPreview(app,"+"),edits({label:"",kind:"field",field:"name",stage:"",text:""}),"")
assert(blankGhost.blocks.some(block => block.id === "+" && block.label === "Untitled block"))
const panel = (item:string):StudioPanel => ({app:app.id,section:"blocks",item,stamp:"",release:"",state:"",stale:false,saved:true,apps:[],tools:[],title:"",caption:"",group:"",rows:[],heading:"",description:"",matrices:[],graphs:[],layouts:[],terms:[],vocabulary:[],fields:[],controls:[],notes:[],review:"",testing:""})
const context = {dir:"",project:projectOf([app]),people:[],editor:{id:"author",publish:true,assign:true},app}
const currentPanel = panel("")
blocks(form(currentPanel),context)
assert.equal(currentPanel.item,"guide")
for (const [id,expected] of [["+total","amount"],["+list","name"],["+field","name"],["+count",""],["+instruction",""]] as const) {
  const quick = panel(id)
  blocks(form(quick),context)
  assert.equal(quick.fields.find(field => field.key === "field")?.value,expected)
  const rendered = studioLayout(layoutPreview(app,id),quick.fields,"sample-002")
  assert.notEqual(rendered.blocks.find(block => block.id === id)?.value,"Unavailable")
}
const countPanel = panel("+count")
blocks(form(countPanel),context)
assert(countPanel.fields.find(field => field.key === "kind")?.value === "count")
assert(countPanel.fields.find(field => field.key === "field")?.options.some(option => option.id === "amount"))
const instructionPanel = panel("+instruction")
const instructionForm = form(instructionPanel)
blocks(instructionForm,context)
assert(instructionPanel.fields.find(field => field.key === "field")?.options.some(option => option.id === "amount"))
assert(countPanel.rows.some(row => row.id === "+total"))
const blockCountBeforeInvalidSave = app.blocks!.length
const invalidTotal = instructionPanel.fields.map(field => field.key === "kind" ? "total" : field.key === "field" ? "name" : field.value)
await assert.rejects(instructionForm.submit({command:"save",digest:"",values:invalidTotal}),/Choose a whole-number field for the total/)
assert.equal(app.blocks!.length,blockCountBeforeInvalidSave)
const invalidTyping = studioLayout(layoutPreview(app,"+instruction"),edits({label:"\u0000",kind:"total",field:"name",stage:"",text:"\u0001"}),"")
assert(invalidTyping.blocks.some(block => block.id === "+instruction" && block.label === "Untitled block" && block.value === "Unavailable" && block.detail.includes("whole-number")))
process.stdout.write("Layout preview checks passed for typed sample rows, queue blocks, selected record values, totals, actions, and quick-add selections.\n")
