import assert from "node:assert/strict"
import { mappingSamples } from "./studio-mapping.ts"
import { modelRole, type AppDesign } from "../exact/blueprint.ts"
import { clearTestInput, defaultPipeline, mappingPreview, pipelineTrace, planPipeline, saveTestInput } from "../exact/pipeline.ts"
import { csvHeader, sampleOrder } from "../exact/receivables-import.ts"
import type { CellRow, WorkContext } from "../exact/work-items.ts"

const records: AppDesign = {
  id: "vendor-import",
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

const receivables: AppDesign = {
  ...records,
  id: "receivables",
  title: "Receivables",
  kind: "receivables",
  model: { ...records.model, fields: [], roles: [] },
  pipeline: null,
}
receivables.pipeline = defaultPipeline(receivables)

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

const planned = await planPipeline(records, context([modelRole(records.id, "data_entry")]), source, false)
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
const sampleMap = mappingSamples(steppedRecords, steppedCsv)
assert.equal(sampleMap[0]?.source.fields.find(field => field.id === "name")?.quote, '"  North, Inc.  "')
assert.equal(sampleMap[0]?.source.fields.find(field => field.id === "name")?.value, "North, Inc.")
assert.equal(sampleMap[0]?.source.fields.find(field => field.id === "score")?.linked, false)
assert.equal(sampleMap[0]?.steps[3]?.value, "orig → NORTH- INC.")
assert.equal(sampleMap[1]?.steps.at(-1)?.tone, "rose")
const duplicate = structuredClone(records)
Object.assign(duplicate.pipeline!.fields.find(field => field.field === "score")!, { column: "3", transform: "constant" })
const repeat = '🍜 "North", Inc.'
const duplicateSource = "\ufeff" + steppedCsv.split("\n")[0] + "\r\n" + csvRow("step-7", repeat, repeat, "3", "true", "2026-03-05", "", "")
const repeated = mappingSamples(duplicate, duplicateSource)[0]!.source
assert.equal(repeated.fields.find(field => field.id === "score")?.linked, false)
assert.equal(repeated.fields.find(field => field.id === "name")?.quote, csvRow(repeat))
assert.equal(repeated.lines[1]?.paragraphs.flatMap(p => p.chunks.filter(c => c.text === csvRow(repeat))).map(c => c.field).join(), "external_id,name")
assert.equal(mappingSamples(duplicate, duplicateSource + '"')[0]?.source.fields.length, 0)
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
saveTestInput(steppedRecords,steppedCsv)
const persistedTrace = pipelineTrace(steppedRecords,steppedRecords.sampleCsv!)
assert.equal(persistedTrace.rows[0]?.steps[0]?.input,"North, Inc.")
assert.equal(persistedTrace.rows[0]?.steps[0]?.output,"North, Inc.")
assert.match(persistedTrace.rows[1]?.steps.at(-1)?.error ?? "",/rejects the value/)
clearTestInput(steppedRecords)
const steppedPlan = await planPipeline(steppedRecords, context([modelRole(records.id, "data_entry")]), steppedCsv, false)
assert.equal(steppedPlan[0]?.command?.input.external_id, "SUP-NORTH- INC.")
assert.equal(steppedPlan[0]?.command?.input.name, "NORTH- INC.")
assert.equal(steppedPlan[1]?.reason, steppedPreview[1]?.error)
assert.equal(steppedPlan[2]?.reason, steppedPreview[2]?.error)
assert(steppedPlan.every((row, index) => index === 0 ? row.status === "Ready" : row.status === "Held"))

const saved: CellRow[] = [{ id: "row-1", version: 1, state: "ready", values: {
  reference: "row-1", external_id: "rec-1", name: "North, Inc.", quantity: 3, active: true, received_on: "2026-03-05", score: 0, verified: false,
} }]
assert.equal((await planPipeline(records, context([modelRole(records.id, "data_entry")], saved), source.split("\n").slice(0, 2).join("\n"), false))[0]?.status, "Unchanged")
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
const practiceSeed = await planPipeline(receivables, { ...context(["collector"]), read: async () => [] }, "", true)
assert.equal(practiceSeed.length, 3)
assert(practiceSeed.every(row => row.command?.action.startsWith("receivables.")))

process.stdout.write("Pipeline checks passed for bounded saved test input, step traces, typed preview, sequential governed steps, failed-step parity, duplicate safety, role refusal, native action planning, receivables normalization, and the existing practice seed.\n")
