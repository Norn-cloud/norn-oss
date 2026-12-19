import { strict as assert } from "node:assert"
import { checkBlocks, recordBlocks } from "../exact/record-blocks.ts"
import type { AppDesign } from "../exact/blueprint.ts"

const app: AppDesign = {
  id:"requests",source:"company_request",name:"Request",bindings:{editor:"company_request_editor"},title:"Requests",space:"Work",accent:"indigo",size:12,kind:"records",pipeline:null,destinations:{},
  model:{fields:[{key:"name",label:"Name",kind:"text",required:true},{key:"amount",label:"Amount",kind:"int",required:true}],
    roles:[{key:"editor",label:"Editor",create:true,edit:true}],rules:[],initial:"draft",
    steps:[{key:"approve",label:"Approve",from:"draft",to:"approved",role:"editor",independent:false}]},
  blocks:[
    {key:"intro",kind:"instruction",label:"Review carefully",field:"",stage:"",text:"Check source documents."},
    {key:"selected_name",kind:"field",label:"Selected person",field:"name",stage:"",text:""},
    {key:"approved_count",kind:"count",label:"Approved",field:"",stage:"approved",text:""},
    {key:"named_count",kind:"count",label:"Named records",field:"name",stage:"",text:""},
    {key:"approved_amount",kind:"total",label:"Approved amount",field:"amount",stage:"approved",text:""},
    {key:"names",kind:"list",label:"Names",field:"name",stage:"draft",text:""},
  ],
}
const rows = [
  {id:"r1",values:{name:"A",amount:7,stage:"approved"}},
  {id:"r2",values:{name:"B",amount:5,stage:"approved"}},
  {id:"r3",values:{name:"C",amount:-3,stage:"draft"}},
]
checkBlocks(app)
const complete = recordBlocks(app,rows,false,"r2")
assert.equal(complete[0]!.value,"Check source documents.")
assert.equal(complete[1]!.value,"B")
assert.equal(complete[2]!.value,"2")
assert.equal(complete[3]!.value,"3")
assert.equal(complete[4]!.value,"12")
assert.equal(complete[5]!.detail,"C")
const partial = recordBlocks(app,rows,true,"missing")
assert.equal(partial[1]!.value,"Select a record")
assert.equal(partial[2]!.value,"At least 2")
assert.equal(partial[3]!.value,"At least 3")
assert.equal(partial[4]!.value,"Unavailable")
assert.equal(partial[5]!.value,"Partial list")
assert.throws(() => recordBlocks(app,[{id:"r1",values:{amount:4,stage:"approved"}},{id:"r1",values:{amount:2,stage:"approved"}}],false,""), /record set/)
assert.throws(() => recordBlocks(app,Array.from({length:12001},(_,i) => ({id:String(i),values:{}})),false,""), /bounds/)
const invalid = structuredClone(app)
invalid.blocks![4]!.field = "name"
assert.throws(() => checkBlocks(invalid), /whole number/)
const extra = structuredClone(app)
;(extra.blocks![0] as unknown as Record<string, unknown>).source = "arbitrary text"
assert.throws(() => checkBlocks(extra), /unsupported data/)
console.log("Record blocks checked: ordering, selected fields, stage filters, exact totals and incomplete data.")
