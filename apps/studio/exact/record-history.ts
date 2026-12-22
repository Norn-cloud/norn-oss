import { workspace } from "./dashboard.ts"
import type { FieldLineage, TimelineEvent } from "./objects.ts"

type Rule = { sourceFields: string[]; transform: string }
type Change = {
  version:number; commit:number; logicalTime:number; fields:string[]
  report?: {source:string; mapping:string; rules:Map<string,Rule>}
}
type Day = {day:string; fields:string[]}
type History = {versions:Change[]; truncated:boolean; days?:Day[]}

const record = (value:unknown):value is Record<string,unknown> => !!value && typeof value === "object" && !Array.isArray(value)
const natural = (value:unknown):value is number => typeof value === "number" && Number.isSafeInteger(value) && value >= 0
const identifier = (value:unknown):value is string => typeof value === "string" && /^[a-zA-Z0-9_.:@-]{1,256}$/.test(value)
const segment = (part:string) => !!part.trim() && part !== "." && part !== ".." && !/[\x00-\x1f\x7f]/.test(part)

function change(raw:unknown, version:number):Change {
  if (!record(raw) || raw.version !== version || !natural(raw.commit) || !natural(raw.logicalTime) ||
      !natural(raw.definitionsVersion) || !Array.isArray(raw.changedProperties) ||
      !raw.changedProperties.every(identifier) || new Set(raw.changedProperties).size !== raw.changedProperties.length)
    throw Error("Invalid field changes")
  const fields = raw.changedProperties
  const details = {version,commit:raw.commit,logicalTime:raw.logicalTime,fields}
  const reported = raw.reportedSource
  if (reported === null || reported === undefined) return details
  if (!record(reported) || !record(reported.sourceRecordRef) || !identifier(reported.sourceRecordRef.system) ||
      typeof reported.sourceRecordRef.record !== "string" || !reported.sourceRecordRef.record.split("/").every(identifier) ||
      !identifier(reported.sourceVersion) || !identifier(reported.mappingVersion) || !record(reported.fields))
    throw Error("Invalid reported source")
  const rules = new Map<string,Rule>()
  for (const [field,rule] of Object.entries(reported.fields)) {
    if (!fields.includes(field) || !record(rule) || !identifier(rule.transform) ||
        !Array.isArray(rule.sourceFields) || !rule.sourceFields.length || !rule.sourceFields.every(identifier))
      throw Error("Invalid reported rule")
    rules.set(field,{sourceFields:rule.sourceFields,transform:rule.transform})
  }
  if (!rules.size) throw Error("Empty reported source")
  const {system,record:id} = reported.sourceRecordRef
  return {...details,report:{source:system+" · "+id+" · "+reported.sourceVersion,mapping:reported.mappingVersion,rules}}
}

export async function recordHistory(send:Parameters<typeof workspace>[0], type:string, id:string, pin:string,
  version:number):Promise<History> {
  if (!pin || !segment(type) || /[\\/]/.test(type) || !segment(id) || !natural(version) || version < 1)
    throw Error("Invalid history selection")
  const {active,request,query,confirm} = await workspace(send,pin)
  const path = "/api/host/v1/objects/"+encodeURIComponent(type)+"/"+encodeURIComponent(id)+"/lineage?"+query
  const doc:unknown = JSON.parse(await request(path,{
    headers:{"x-norn-expected-org":active.org,"x-norn-expected-env":active.env},
  }))
  if (record(doc) && doc.partial === true && doc.objectType === type && doc.id === id && Array.isArray(doc.versions) &&
      !doc.versions.length && Array.isArray(doc.days) && doc.days.length <= 32 && typeof doc.truncated === "boolean") {
    const days = doc.days.map((entry:unknown):Day => {
      if (!record(entry) || !natural(entry.day) || !Array.isArray(entry.changedProperties) || !entry.changedProperties.every(identifier))
        throw Error("Invalid field changes")
      return {day:new Date(entry.day * 86_400_000).toISOString().slice(0,10),fields:entry.changedProperties}
    })
    await confirm()
    return {versions:[],truncated:doc.truncated,days}
  }
  if (!record(doc) || doc.objectType !== type || doc.id !== id || !Array.isArray(doc.versions) ||
      doc.versions.length !== Math.min(version,32) || doc.truncated !== (version > 32))
    throw Error("Record history changed")
  const versions = doc.versions.map((row:unknown,index:number) => change(row,version-index))
  await confirm()
  return {versions,truncated:doc.truncated}
}

function description(row:Change) {
  return row.fields.length ? row.fields.join(", ") : "No current fields changed"
}

export function changeSummary(history:History) {
  const rows = history.versions.map(row=>({id:"Version "+row.version,value:description(row)+" · Commit "+row.commit}))
  for (const {day,fields} of history.days ?? []) rows.push({id:day,value:fields.join(", ")})
  if (history.truncated) rows.push({id:"History",value:"Earlier changes are outside the available window"})
  return rows
}

export function sourceSummary(history:History) {
  const sources = new Map<string,string>()
  for (const row of history.versions) {
    for (const field of row.fields) {
      if (sources.has(field)) continue
      const origin = row.report?.rules.has(field)
        ? "Reported · "+row.report.source+" · Mapping "+row.report.mapping : "No source declared"
      sources.set(field,origin+" · Version "+row.version)
    }
  }
  const rows = Array.from(sources,([field,value])=>({id:field,value}))
  if (history.truncated) rows.push({id:"Earlier changes",value:"Origins outside the latest 32 versions are unknown"})
  return rows
}

export function changeTimeline(history:History) {
  const events = history.versions.map((row):TimelineEvent => ({
    id:String(row.version),version:row.version,commit:row.commit,recordedAt:"Logical time "+row.logicalTime,
    writer:description(row),source:row.report
      ? "Reported for "+Array.from(row.report.rules.keys()).join(", ")+" · "+row.report.source
      : "Source details unavailable",
    document:"",mapping:row.report?.mapping ?? "",
  }))
  const days = (history.days ?? []).map(({day,fields}):TimelineEvent => ({id:day,version:0,commit:0,recordedAt:"Some fields are not shared with you",
    writer:day+" · "+fields.join(", "),source:"Source details unavailable",document:"",mapping:""}))
  return {events:[...events,...days],truncated:history.truncated}
}

export function reportedField(history:History, field:string):FieldLineage & {status:string} {
  if (!identifier(field)) throw Error("Invalid field")
  const match = history.versions.find(row=>row.fields.includes(field))
  const rule = match?.report?.rules.get(field)
  const recordedAt = match ? "Version "+match.version+" · Commit "+match.commit+" · Logical time "+match.logicalTime : ""
  const status = rule ? "reported" : match ? "undeclared" : history.truncated || history.days ? "earlier" : "absent"
  return {field,status,recordedAt,observedAt:"",sourceFields:rule?.sourceFields ?? [],transform:rule?.transform ?? "",
    source:rule && match?.report ? match.report.source : "",mapping:rule ? match?.report?.mapping ?? "" : "",upstream:[]}
}
