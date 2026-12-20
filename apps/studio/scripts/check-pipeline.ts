import assert from "node:assert/strict"
import { mappingSamples } from "./studio-mapping.ts"
import { makeDesign } from "./studio-project.ts"
import { modelRole, type AppDesign } from "../exact/blueprint.ts"
import { clearTestInput, defaultPipeline, feedColumns, mappingPreview, pipelineTrace, planFeed, planPipeline, saveTestInput } from "../exact/pipeline.ts"
import { csvHeader, sampleCredit, sampleOrder } from "../exact/receivables-import.ts"
import type { CellRow, WorkContext } from "../exact/work-items.ts"

const records: AppDesign = {
  id: "vendor-import",
  source: "app_vendor_import",
  name: "Vendor records",
  bindings: { data_entry: "vendor_data_entry" },
  title: "Vendor import",
  space: "finance",
  accent: "indigo",
  size: 12,
  kind: "records",
  model: {
    fields: [
      { key: "external_id", label: "External ID", kind: "text", required: true },
      { key: "name", label: "Supplier name", kind: "text", required: true },
      { key: "quantity", label: "Quantity", kind: "int", required: true },
      { key: "active", label: "Active", kind: "bool", required: true },
      { key: "received_on", label: "Received on", kind: "date", required: false },
      { key: "score", label: "Score", kind: "int", required: false },
      { key: "verified", label: "Verified", kind: "bool", required: false },
    ],
    roles: [{ key: "data_entry", label: "Data entry", create: true, edit: false }],
    rules: [], initial: "ready", steps: [],
  },
  pipeline: null,
  destinations: {},
}
records.pipeline = defaultPipeline(records)
assert.equal(records.pipeline.keyColumn, "reference")
records.pipeline.keyColumn = "Source row"

const receivables=makeDesign("receivables","Receivables","Finance","receivables")

function context(roles: string[], stored: CellRow[] = []): WorkContext {
  return { actor: "user:loader", roles, practice: true, read: async () => stored }
}

function csvRow(...values: string[]) {
  return values.map(value => /[",\r\n]/.test(value) ? '"' + value.replaceAll('"', '""') + '"' : value).join(",")
}

const source = [
  "Source row,external_id,name,quantity,active,received_on,score,verified",
  csvRow(" row-1 ", "rec-1", "North, Inc.", "3", "true", "2026-03-05", "", ""),
  csvRow("row-1", "rec-1", "North, Inc.", "3", "true", "2026-03-05", "", ""),
  csvRow("bad-key!", "", "", "3.5", "yes", "2026-02-30", "", ""),
].join("\n")

const boundaryRows = [
  source.split("\n")[0]!,
  csvRow("ok","r1","ö".repeat(60),"1000000000","true","2028-02-29","-1000000000","false"),
  csvRow("long","r2","ö".repeat(61),"0","true","2028-02-29","",""),
  csvRow("high","r3","Short","1000000001","true","2028-02-29","",""),
  csvRow("low","r4","Short","-1000000001","true","2028-02-29","",""),
  csvRow("leap","r5","Short","1","true","2026-02-29","",""),
].join("\n")
assert.deepEqual(mappingPreview(records,boundaryRows).rows.map(row=>!!row.error),[false,true,true,true,true])
assert.deepEqual((await planPipeline(records,context([modelRole(records,"data_entry")]),boundaryRows,false)).map(row=>row.status),
  ["Ready","Held","Held","Held","Held"])
assert.deepEqual(mappingPreview(records, source).headers,
  ["Source row", "external_id", "name", "quantity", "active", "received_on", "score", "verified"])
const mappingRows = mappingPreview(records, source).rows
assert.equal(mappingRows[0]?.key, "row-1")
assert.equal(mappingRows[0]?.values.find(value => value.field === "name")?.value, "North, Inc.")
assert.equal(mappingRows[0]?.error, "")
assert.match(mappingRows[2]?.error ?? "", /stable key|Supplier name|whole number|true or false|date/)

const traceInput = [
  "Source row,external_id,name,quantity,active,received_on,score,verified",
  csvRow("sample-1", "orig", "  North, Inc.  ", "3", "true", "2026-03-05", "", ""),
  csvRow("sample-2", "orig", "BLOCKED", "3.5", "yes", "2026-02-30", "", ""),
].join("\n")
const savedTest = saveTestInput(records,traceInput)
assert.deepEqual(savedTest,{rows:2,bytes:new TextEncoder().encode(traceInput).length})
assert.equal(records.sampleCsv,traceInput)
const savedTrace = pipelineTrace(records,records.sampleCsv!)
assert.equal(savedTrace.rows[0]?.steps.length,0)
assert(savedTrace.rows[1]?.held)
assert.match(savedTrace.rows[1]?.error ?? "",/whole number|true or false|date/)
const changedSchema = structuredClone(records)
changedSchema.sampleCsv = traceInput
changedSchema.pipeline!.fields = []
assert.match(pipelineTrace(changedSchema,changedSchema.sampleCsv).rows[0]?.error ?? "",/at least one field mapping/)
const oversizedSample = ["Source row,external_id,name,quantity,active,received_on,score,verified", ...Array.from({length:11},(_,i)=>csvRow(`s-${i}`,"id","A","1","true","2026-03-05","",""))].join("\n")
assert.throws(() => saveTestInput(records,oversizedSample),/10 sample rows or fewer/)
assert.throws(() => saveTestInput(records,"x".repeat(12289)),/under 12 KB/)
clearTestInput(records)
assert.equal(records.sampleCsv,undefined)

const planned = await planPipeline(records, context([modelRole(records, "data_entry")]), source, false)
assert.deepEqual(planned.map(row => row.status), ["Ready", "Unchanged", "Held"])
assert.equal(planned[0]?.command?.action, "app_vendor_import.create")
assert.deepEqual(planned[0]?.command?.ids, { record: "row-1" })
assert.deepEqual(planned[0]?.command?.input, {
  reference: "row-1", external_id: "rec-1", name: "North, Inc.", quantity: 3, active: true, received_on: "2026-03-05", score: 0, verified: false,
})
assert.equal(planned[1]?.command, undefined)
assert.equal(planned[2]?.command, undefined)

const steppedRecords: AppDesign = structuredClone(records)
steppedRecords.pipeline!.steps = [
  { key: "trim_name", label: "Trim supplier name", field: "name", operation: "trim", value: "", replacement: "" },
  { key: "upper_name", label: "Standardize supplier name", field: "name", operation: "upper", value: "", replacement: "" },
  { key: "replace_name", label: "Normalize punctuation", field: "name", operation: "replace", value: ",", replacement: "-" },
  { key: "copy_name", label: "Use normalized name as external ID", field: "external_id", operation: "copy", value: "name", replacement: "" },
  { key: "prefix_id", label: "Namespace external ID", field: "external_id", operation: "prefix", value: "SUP-", replacement: "" },
  { key: "require_active", label: "Require active vendor", field: "active", operation: "require", value: "true", replacement: "" },
  { key: "reject_blocked", label: "Reject blocked vendor", field: "name", operation: "reject", value: "BLOCKED", replacement: "" },
]
const steppedCsv = [
  "Source row,external_id,name,quantity,active,received_on,score,verified",
  csvRow("step-1", "orig", "  North, Inc.  ", "3", "true", "2026-03-05", "", ""),
  csvRow("step-2", "orig", "BLOCKED", "3", "true", "2026-03-05", "", ""),
  csvRow("step-3", "orig", "Acme", "3", "false", "2026-03-05", "", ""),
].join("\n")
const sampleMap = mappingSamples(steppedRecords, mappingPreview(steppedRecords, steppedCsv))
assert.equal(sampleMap[0]?.source.fields.find(field => field.id === "name")?.quote, '"  North, Inc.  "')
assert.equal(sampleMap[0]?.source.fields.find(field => field.id === "name")?.value, "North, Inc.")
assert.equal(sampleMap[0]?.source.fields.find(field => field.id === "score")?.linked, false)
assert.equal(sampleMap[0]?.steps[3]?.value, "orig → NORTH- INC.")
assert.equal(sampleMap[1]?.steps.at(-1)?.tone, "rose")
const duplicate = structuredClone(records)
Object.assign(duplicate.pipeline!.fields.find(field => field.field === "score")!, { column: "3", transform: "constant" })
const repeat = '🍜 "North", Inc.'
const duplicateSource = "\ufeff" + steppedCsv.split("\n")[0] + "\r\n" + csvRow("step-7", repeat, repeat, "3", "true", "2026-03-05", "", "")
const repeated = mappingSamples(duplicate, mappingPreview(duplicate, duplicateSource))[0]!.source
assert.equal(repeated.fields.find(field => field.id === "score")?.linked, false)
assert.equal(repeated.fields.find(field => field.id === "name")?.quote, csvRow(repeat))
assert.equal(repeated.lines[1]?.paragraphs.flatMap(p => p.chunks.filter(c => c.text === csvRow(repeat))).map(c => c.field).join(), "external_id,name")
const malformedSample = mappingSamples(duplicate, mappingPreview(duplicate, duplicateSource + '"'))[0]!
assert.equal(malformedSample.source.fields.length, 0)
assert.equal(malformedSample.source.missing.length, 0)
assert(malformedSample.error)
assert.match(malformedSample.source.original, /"$/)
assert.equal(repeated.fields.find(field => field.id === "score")?.label, "Score · Constant")
assert.equal(repeated.fields.find(field => field.id === "score")?.dataType, "Number")
assert.equal(repeated.fields.find(field => field.id === "score")?.offset, 0)
assert.equal(repeated.fields.find(field => field.id === "score")?.quote, "")
assert.equal(repeated.fields.find(field => field.id === "score")?.value, "3")
assert.equal(repeated.fields.find(field => field.id === "received_on")?.dataType, "Date")
assert.equal(repeated.fields.find(field => field.id === "name")?.dataType, "Text")
assert.equal(repeated.fields.find(field => field.id === "verified")?.dataType, "")
assert.deepEqual(repeated.missing, [])
const absent = mappingSamples(records,mappingPreview(records,"Source row,external_id,name,quantity,active\nrow-a,code,Name,,true\nrow-b,code,Name"))
assert.deepEqual(absent[0]?.source.missing, [
  { id: "received_on", label: "Received on", dataType: "Date" },
  { id: "score", label: "Score", dataType: "Number" },
  { id: "verified", label: "Verified · True or false", dataType: "" },
])
const blank = absent[0]?.source.fields.find(field => field.id === "quantity")
assert(blank && !blank.linked && blank.quote === "" && blank.value === "" && blank.offset === 0)
assert.equal(blank.label,"Quantity · Empty cell")
assert.deepEqual(absent[1]?.source.missing.map(field => field.id),["quantity","active","received_on","score","verified"])
assert(!absent[1]?.source.fields.some(field => field.id === "quantity"))
assert.equal(mappingSamples(records,mappingPreview(records,"Source row\nrow-c"))[0]?.source.missing.length,7)
assert.equal(mappingPreview(records,oversizedSample).samples.length,10)
assert.equal(mappingPreview(records,source+"\n"+"x".repeat(12289)).samples.length,0)
const steppedPreview = mappingPreview(steppedRecords, steppedCsv).rows
assert.equal(steppedPreview[0]?.values.find(value => value.field === "name")?.value, "NORTH- INC.")
assert.equal(steppedPreview[0]?.values.find(value => value.field === "external_id")?.value, "SUP-NORTH- INC.")
assert.equal(steppedPreview[0]?.steps[0]?.input,"North, Inc.")
assert.equal(steppedPreview[0]?.steps[0]?.output,"North, Inc.")
assert.equal(steppedPreview[0]?.mappings.find(map => map.field === "name")?.input,"  North, Inc.  ")
assert.equal(steppedPreview[0]?.mappings.find(map => map.field === "name")?.output,"North, Inc.")
assert.equal(steppedPreview[0]?.steps[1]?.input,"North, Inc.")
assert.equal(steppedPreview[0]?.steps[1]?.output,"NORTH, INC.")
assert.equal(steppedPreview[1]?.failedStep, "Reject blocked vendor")
assert.match(steppedPreview[1]?.steps.at(-1)?.error ?? "",/rejects the value/)
assert.match(steppedPreview[1]?.error ?? "", /Step “Reject blocked vendor” rejects/)
assert.equal(steppedPreview[2]?.failedStep, "Require active vendor")
const conditionalRecords:AppDesign=structuredClone(records)
conditionalRecords.pipeline!.steps=[
  {key:"conditional_name",label:"Normalize active supplier",field:"name",operation:"upper",value:"",replacement:"",
    when:[{field:"active",operator:"eq",value:"true"}]},
  {key:"copy_conditional",label:"Copy normalized supplier",field:"external_id",operation:"copy",value:"name",replacement:"",
    when:[{field:"quantity",operator:"ge",value:"3"},{field:"active",operator:"eq",value:"true"}]},
]
const conditionalCsv="Source row,external_id,name,quantity,active,received_on,score,verified\n"+
  csvRow("yes","old","  North  ","3","true","2026-03-05","","")+"\n"+
  csvRow("no","old","  South  ","2","false","2026-03-05","","")+"\n"+
  csvRow("partial","old","  East  ","2","true","2026-03-05","","")
const conditionalPreview=mappingPreview(conditionalRecords,conditionalCsv)
assert.equal(conditionalPreview.rows[0]?.values.find(value=>value.field==="name")?.value,"NORTH")
assert.equal(conditionalPreview.rows[0]?.values.find(value=>value.field==="external_id")?.value,"NORTH")
assert.equal(conditionalPreview.rows[0]?.steps.length,2,"one trace per pipeline step")
assert.equal(conditionalPreview.rows[0]?.steps[0]?.skipped,undefined)
assert.equal(conditionalPreview.rows[1]?.values.find(value=>value.field==="name")?.value,"South")
assert.equal(conditionalPreview.rows[1]?.steps[0]?.skipped,true)
assert.equal(conditionalPreview.rows[1]?.steps[1]?.skipped,true)
assert.equal(conditionalPreview.rows[2]?.values.find(value=>value.field==="name")?.value,"EAST")
assert.equal(conditionalPreview.rows[2]?.steps[0]?.skipped,undefined)
assert.equal(conditionalPreview.rows[2]?.steps[1]?.skipped,true,"all conditions must match")
saveTestInput(conditionalRecords,conditionalCsv)
const conditionalTrace=pipelineTrace(conditionalRecords,conditionalRecords.sampleCsv!)
assert.equal(conditionalTrace.rows[1]?.steps[0]?.skipped,true)
assert.equal(conditionalTrace.rows[2]?.values.find(value=>value.field==="name")?.value,"EAST")
clearTestInput(conditionalRecords)
const missingRequired=mappingPreview(conditionalRecords,"Source row,external_id,name,quantity,active,received_on,score,verified\ninvalid,old,North,3,,2026-03-05,,")
assert.match(missingRequired.rows[0]?.steps[0]?.error??"",/cannot evaluate because Active/)
assert.equal(missingRequired.rows[0]?.steps[0]?.skipped,undefined)
const malformedInteger=mappingPreview(conditionalRecords,"Source row,external_id,name,quantity,active,received_on,score,verified\ninvalid,old,North,invalid,true,2026-03-05,,")
assert.match(malformedInteger.rows[0]?.steps[1]?.error??"",/cannot evaluate because Quantity is not a valid whole number/)
const malformedConditional=mappingPreview(conditionalRecords,"Source row,external_id,name,quantity,active,received_on,score,verified\ninvalid,old,North,3,yes,2026-03-05,,")
assert.match(malformedConditional.rows[0]?.steps[0]?.error??"",/cannot evaluate because Active is not a valid true or false/)
assert.equal(malformedConditional.rows[0]?.failedStep,"Normalize active supplier")
const invalidCondition=structuredClone(conditionalRecords)
invalidCondition.pipeline!.steps![0]!.when=[{field:"received_on",operator:"eq",value:"2026-02-30"}]
assert.throws(()=>mappingPreview(invalidCondition,conditionalCsv),/real ISO date/)
const tooManyConditions=structuredClone(conditionalRecords)
tooManyConditions.pipeline!.steps![0]!.when=Array.from({length:7},()=>({field:"active",operator:"eq",value:"true"}))
assert.throws(()=>mappingPreview(tooManyConditions,conditionalCsv),/between 1 and 6 conditions/)
const conditionalFeed=await planPipeline(conditionalRecords,context([modelRole(conditionalRecords,"data_entry")]),conditionalCsv,false)
assert.equal(conditionalFeed[0]?.command?.input.name,"NORTH")
assert.match(conditionalFeed[0]?.detail??"",/Supplier name · NORTH/)
assert.match(conditionalFeed[0]?.detail??"",/Score · 0/)
assert.match(conditionalFeed[0]?.detail??"",/Verified · false/)
assert.equal(conditionalFeed[1]?.command?.input.name,"South")
assert.equal(conditionalFeed[2]?.command?.input.name,"EAST")
const sourceApp:AppDesign={...structuredClone(conditionalRecords),id:"source-vendors",pipeline:null}
conditionalRecords.feed={app:sourceApp.id,view:"",columns:feedColumns(conditionalRecords).map(column=>({column,field:column}))}
const reviewedRows:CellRow[]=[
  {id:"feed-yes",version:2,state:"ready",values:{reference:"feed-yes",external_id:"x",name:"  North  ",quantity:3,active:true,received_on:"2026-03-05",score:0,verified:false}},
  {id:"feed-no",version:2,state:"ready",values:{reference:"feed-no",external_id:"x",name:"  South  ",quantity:2,active:false,received_on:"2026-03-05",score:0,verified:false}},
]
const reviewedFeed=await planFeed(conditionalRecords,sourceApp,reviewedRows,context([modelRole(conditionalRecords,"data_entry")]))
assert.equal(reviewedFeed[0]?.command?.input.name,"South")
assert.equal(reviewedFeed[1]?.command?.input.name,"NORTH")
const normalized=structuredClone(records)
normalized.pipeline!.steps=[{key:"zero_defaults",label:"Normalize empty optional flags",field:"name",operation:"prefix",value:"DEFAULT-",replacement:"",
  when:[{field:"score",operator:"eq",value:"0"},{field:"verified",operator:"eq",value:"false"}]}]
const blankOptional="Source row,external_id,name,quantity,active,received_on,score,verified\nopt-1,source,North,2,true,2026-03-05,,"
const blankOptionalCsv=mappingPreview(normalized,blankOptional)
assert.equal(blankOptionalCsv.rows[0]?.values.find(value=>value.field==="name")?.value,"DEFAULT-North")
assert.equal((await planPipeline(normalized,context([modelRole(normalized,"data_entry")]),blankOptional,false))[0]?.command?.input.name,"DEFAULT-North")
const sourceNormalized:AppDesign={...structuredClone(normalized),id:"source-normalized",pipeline:null}
normalized.feed={app:sourceNormalized.id,view:"",columns:feedColumns(normalized).map(column=>({column,field:column}))}
const blankReviewed:CellRow={id:"opt-1",version:1,state:"ready",values:{reference:"opt-1",external_id:"source",name:"North",quantity:2,active:true,received_on:"2026-03-05",score:0,verified:false}}
assert.equal((await planFeed(normalized,sourceNormalized,[blankReviewed],context([modelRole(normalized,"data_entry")])))[0]?.command?.input.name,"DEFAULT-North")
const dateStep=structuredClone(records)
dateStep.pipeline!.steps=[{key:"real_received_date",label:"Match a real date",field:"name",operation:"prefix",value:"DATE-",replacement:"",
  when:[{field:"received_on",operator:"eq",value:"2026-03-05"}]}]
const badConditionDate=mappingPreview(dateStep,"Source row,external_id,name,quantity,active,received_on,score,verified\nbad-date,source,North,2,true,2026-02-30,,")
assert.match(badConditionDate.rows[0]?.steps[0]?.error??"",/Received on is not a valid date/)
saveTestInput(steppedRecords,steppedCsv)
const persistedTrace = pipelineTrace(steppedRecords,steppedRecords.sampleCsv!)
assert.equal(persistedTrace.rows[0]?.steps[0]?.input,"North, Inc.")
assert.equal(persistedTrace.rows[0]?.steps[0]?.output,"North, Inc.")
assert.match(persistedTrace.rows[1]?.steps.at(-1)?.error ?? "",/rejects the value/)
clearTestInput(steppedRecords)
const steppedPlan = await planPipeline(steppedRecords, context([modelRole(records, "data_entry")]), steppedCsv, false)
assert.equal(steppedPlan[0]?.command?.input.external_id, "SUP-NORTH- INC.")
assert.equal(steppedPlan[0]?.command?.input.name, "NORTH- INC.")
assert.equal(steppedPlan[1]?.reason, steppedPreview[1]?.error)
assert.equal(steppedPlan[2]?.reason, steppedPreview[2]?.error)
assert(steppedPlan.every((row, index) => index === 0 ? row.status === "Ready" : row.status === "Held"))

const saved: CellRow[] = [{ id: "row-1", version: 1, state: "ready", values: {
  reference: "row-1", external_id: "rec-1", name: "North, Inc.", quantity: 3, active: true, received_on: "2026-03-05", score: 0, verified: false,
} }]
assert.equal((await planPipeline(records, context([modelRole(records, "data_entry")], saved), source.split("\n").slice(0, 2).join("\n"), false))[0]?.status, "Unchanged")
assert.equal((await planPipeline(records, context([]), source.split("\n").slice(0, 2).join("\n"), false))[0]?.status, "Held")

const badCsv = mappingPreview(records, "Source row,external_id,name,quantity,active,received_on,score,verified\nrow-1,rec-1,\"unfinished,3,true,2026-03-05,,")
assert.match(badCsv.rows[0]?.error ?? "", /quotation mark/)
assert.equal(mappingPreview(records, "Source row,external_id,name,quantity,active,received_on,score,verified\nx,ref,Name,2,true,2026-03-05,,\n").rows.length, 1)

const receivablePlan = await planPipeline(receivables,
  { ...context(["collector"]), read: async () => [] },
  csvHeader + "\n" + sampleOrder, false)
assert.equal(receivablePlan[0]?.status, "Ready")
assert.equal(receivablePlan[0]?.command?.action, "receivables.open_receivable")
assert.equal(receivablePlan[0]?.command?.input.amount_minor, 4820000)
assert.equal(csvHeader, "record,order,customer,account,currency,amount,reference,source,version,booked,observed")
assert.equal(sampleOrder, "order,ORD-1045,Beacon Foods,Operating,USD,48200.00,,,,,")
const statement = mappingSamples(receivables,mappingPreview(receivables,csvHeader+"\n"+sampleCredit))[0]!.source
const typed = (id: string) => statement.fields.find(field => field.id === id)!
assert.equal(typed("amount").dataType, "Money")
assert.equal(typed("amount").quote, "20000.00")
assert.equal(typed("booked").dataType, "Date")
assert.equal(typed("observed").label, "Observed at (UTC)")
assert.equal(typed("observed").quote, "2026-01-06T09:00:00Z")
assert.equal(typed("reference").dataType, "Reference")
const rebound=structuredClone(receivables)
rebound.bindings.collector="closing_operator"
for (const [duty,expected] of [["closing_operator","Ready"],["collector","Held"]] as const) {
  const preview=await planPipeline(rebound,{...context([duty]),read:async()=>[]},csvHeader+"\n"+sampleOrder,false)
  assert.equal(preview[0]?.status,expected)
}
const conditionalReceivables=structuredClone(receivables)
conditionalReceivables.pipeline!.steps=[{key:"if_due",label:"Conditional finance action",field:"amount",operation:"prefix",value:"",replacement:"",
  when:[{field:"amount",operator:"ge",value:"0"}]}]
assert.throws(()=>mappingPreview(conditionalReceivables,csvHeader+"\n"+sampleOrder),/only supported for record apps/)
const practiceSeed = await planPipeline(receivables, { ...context(["collector"]), read: async () => [] }, "", true)
assert.equal(practiceSeed.length, 3)
assert(practiceSeed.every(row => row.command?.action.startsWith("receivables.")))

process.stdout.write("Pipeline checks passed for bounded saved test input, conditional typed steps, malformed conditions, step traces, sequential governed steps, duplicate safety, role refusal, native action planning, receivables normalization, and the existing practice seed.\n")
