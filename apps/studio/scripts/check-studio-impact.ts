import { readRows, readText } from "../exact/work-session.ts"
import { projectOf } from "./studio-ontology.ts"
import assert from "node:assert/strict"
import { impact } from "./studio-compile.ts"
import type { AppDesign, Blueprint } from "../exact/blueprint.ts"

const base:AppDesign = {id:"expense",source:"company_expense",name:"Expenses",bindings:{reviewer:"company_expense_reviewer"},title:"Expenses",space:"Finance",accent:"indigo",size:12,kind:"records",history:true,
  model:{fields:[{key:"name",label:"Requester",kind:"text",required:true},{key:"amount",label:"Amount",kind:"int",required:true}],
    roles:[{key:"reviewer",label:"Reviewer",create:false,edit:true}],
    rules:[{key:"limit",label:"Spending limit",on:"approve",field:"amount",operator:"le",value:"500",conditions:[{field:"name",operator:"eq",value:"PERSONAL_RULE_LITERAL"}]}],initial:"draft",
    steps:[{key:"approve",label:"Approve",from:"pending",to:"approved",role:"reviewer",independent:true,when:[{field:"name",operator:"eq",value:"PERSONAL_ROUTE_LITERAL"}]}]},
  pipeline:{name:"Expense import",keyColumn:"ID",fields:[{column:"Amount",field:"amount",transform:"constant"}],
    steps:[{key:"normalize",label:"Normalize amount",field:"amount",operation:"replace",value:"CSV_PRIVATE_VALUE",replacement:"SECRET_REPLACEMENT"}]},
  destinations:{}}
const changed:AppDesign=structuredClone(base)
changed.model.fields[1]!.kind="text"
changed.model.fields[1]!.required=false
changed.model.fields.push({key:"memo",label:"Memo",kind:"text",required:false})
changed.model.roles[0]!.create=true
changed.model.rules[0]!.value="900"
changed.model.rules[0]!.combine="any"
changed.model.rules.push({key:"separation",label:"Separate reviewer",kind:"different_creator",on:"approve",field:"amount",operator:"present",value:""})
changed.model.steps[0]!.from="draft"
changed.model.steps[0]!.to="paid"
changed.model.steps[0]!.when=[]
changed.model.steps[0]!.task=false
changed.history=false
changed.pipeline!.keyColumn="External ID"
changed.pipeline!.fields[0]!.column="Private Amount Column"
changed.pipeline!.steps![0]!.replacement="NEW_SECRET_REPLACEMENT"
changed.pipeline!.steps![0]!.when=[{field:"name",operator:"eq",value:"NEVER_EXPOSE_LITERAL"}]
const before:Blueprint=projectOf([base])
const after:Blueprint=projectOf([changed])
const legacy = structuredClone(before)
delete legacy.objects[0]!.history
assert(impact(legacy,before).some(line => line.includes("not recorded to recorded")))
assert(!impact(projectOf([]),legacy).some(line => line.includes("Record history will be saved")))
const visibility = structuredClone(before)
visibility.objects[0]!.model.steps[0]!.task=false
assert.deepEqual(impact(before,visibility),["Expenses · Approve · in My work → on record only."])
visibility.objects[0]!.model.steps[0]!.task=true
assert.deepEqual(impact(before,visibility),[])
const placement=structuredClone(before)
placement.apps[0]!.icon="list"
assert.deepEqual(impact(before,placement),[])
Object.assign(placement.apps[0]!,{title:"Travel expenses",space:"Travel",size:5,icon:"chart",titleField:"name",summaryField:"amount"})
assert.deepEqual(impact(before,placement),[
  "Rename Expenses to Travel expenses.",
  "Move page Travel expenses from app Finance to app Travel.",
  "Travel expenses · Rows per page · 12 → 5",
  "Travel expenses · Page icon · list → chart",
  "Travel expenses · Record title · Automatic → Requester",
  "Travel expenses · Summary · Automatic → Amount",
])
const lines=impact(before,after)
assert(lines.some(line => line.includes("Whole number to Text")))
assert(lines.some(line => line.includes("required to optional")))
assert(lines.some(line => line.includes("Add field Memo")))
assert(lines.some(line => line.includes("create and edit")))
assert(lines.some(line => line.includes("rule Spending limit") && line.includes("500") && line.includes("900")))
assert(lines.some(line => line.includes("actor check · different creator")))
assert(lines.some(line => line.includes("in My work") && line.includes("on record only")))
assert(lines.some(line => line.includes("Move workflow route") && line.includes("pending → approved") && line.includes("draft → paid")))
assert(lines.some(line => line.includes("step history") && line.includes("recorded to not recorded")))
assert(lines.some(line => line.includes("record key column") && line.includes("ID") && line.includes("External ID")))
assert(lines.some(line => line.includes("import mapping for Amount") && line.includes("literal hidden")))
assert(lines.some(line => line.includes("only when Requester equals") && line.includes("every row")))
const rendered=lines.join("\n")
assert(lines.some(line => line.includes("500 and") && line.includes("900 or")))
const withoutMappings=structuredClone(after)
withoutMappings.apps[0]!.pipeline!.fields=[]
assert(!impact(after,withoutMappings).join().includes("Private Amount Column"))
const reordered=structuredClone(before)
reordered.objects[0]!.model.fields.reverse()
assert(impact(before,reordered).some(line => line.includes("order of fields")))
for (const secret of ["NEVER_EXPOSE_LITERAL","Private Amount Column","PERSONAL_RULE_LITERAL","PERSONAL_ROUTE_LITERAL","CSV_PRIVATE_VALUE","SECRET_REPLACEMENT","NEW_SECRET_REPLACEMENT"])
  assert(!rendered.includes(secret),"release impact must not expose literal data or configured text")
assert(rendered.includes("literal hidden") && rendered.includes("configured text hidden"))
const bounded=impact(before,{...before,apps:Array.from({length:120},(_,index)=>({...structuredClone(base),id:`new_${index}`,title:`App ${index}`})),assignments:[]})
assert(bounded.length<=100)
assert.equal(bounded.at(-1),"Additional release changes omitted.")
const objectType="company_example.Record", scope="company/dev"
const visible={objectType,scope,id:"west",version:1,values:{reference:"west",name:"Protected"},withheld:false,withheldProperties:[]}
const snapshot={objectType,records:[visible],total:{count:1,approximate:false},quarantineCount:0,next:null}
for (const page of [
  {...snapshot,records:[{...visible,masked:{name:{revealable:false}}}]},
  {...snapshot,records:[{...visible,withheldProperties:["name"]}]},
  {...snapshot,records:[{...visible,withheld:true}]},
  {...snapshot,records:[{...visible,suppressed:true}]},
  {...snapshot,quarantineCount:1},
]) {
  const result=await readRows(async ()=>JSON.stringify(page),scope,objectType,undefined,true)
  assert(result.incomplete)
}
for (const [code,moves,answers] of [["object.snapshot_moved",0,true],["object.snapshot_moved",3,true],["definitions.changed",1,false]] as const) {
  let left=moves
  const read=readRows(async ()=>readText(left-->0 ? Response.json({code},{status:409}) : Response.json(snapshot),Error("Read unavailable")),scope,objectType,undefined,true)
  if (answers) assert.equal((await read).rows.length,snapshot.records.length)
  else await assert.rejects(read,/Read unavailable/)
}
const held=[{},{withheld:true},{suppressed:true},{withheldProperties:["name"]},{masked:{name:{revealable:true}}}]
for (const pages of [1,2,3]) for (const last of [true,false]) for (const approximate of [true,false]) for (const count of [0,1,2,3,4])
  for (const at of [0,1,2]) for (const mark of held) for (const quarantineCount of [0,1]) for (const unmasked of [true,false]) {
    let page=0
    const read=async ()=>{
      const records=page<pages ? [{...visible,id:"r"+page,...(page===at ? mark : {})}] : []
      page++
      return JSON.stringify({objectType,records,total:{count,approximate},quarantineCount:page-1===at ? quarantineCount : 0,
        next:page<pages || !last ? "after-"+page : null})
    }
    const result=await readRows(read,scope,objectType,undefined,unmasked).catch(()=>undefined)
    const ends=last && (approximate ? count<=pages : count===pages)
    assert.equal(result!==undefined,ends)
    if (!result) continue
    const hides=at<pages && (quarantineCount>0 || (Object.keys(mark).length>0 && (unmasked || !("masked" in mark))))
    assert.equal(result.incomplete,hides)
    assert.equal(result.approximate,approximate)
    const gone="withheld" in mark || "suppressed" in mark ? at : -1
    assert.deepEqual(result.rows.map(row=>row.id),[..."012"].slice(0,pages).filter(id=>Number(id)!==gone).map(id=>"r"+id))
  }
const endless=()=>{
  let page=0
  return async ()=>JSON.stringify({...snapshot,records:[{...visible,id:"r"+page++}],total:{count:1,approximate:true},next:"after-"+page})
}
await assert.rejects(readRows(endless(),scope,objectType),/Too many records/)
assert((await readRows(endless(),scope,objectType,"west")).incomplete)
await assert.rejects(readRows(async ()=>JSON.stringify(snapshot),"other/dev",objectType,undefined,true),/outside collection/)
process.stdout.write("Studio release impact checks passed for schema, access, rules, routes, history, mappings, privacy, and bounds.\n")
