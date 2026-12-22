import { workspace } from "./dashboard.ts"
import type { FieldLineage, TimelineEvent } from "./objects.ts"
import { displayText } from "./record-surface.ts"

type Rule = { sourceFields: string[]; transform: string }
type Change = {
  version:number; commit:number; logicalTime:number; fields:string[]
  hidden?: true
  report?: {source:string; system:string; record:string; version:string; mapping:string; rules:Map<string,Rule>}
}
type Day = {day:string; fields:string[]}
export type History = {versions:Change[]; truncated:boolean; days?:Day[]}

const record = (value:unknown):value is Record<string,unknown> => !!value && typeof value === "object" && !Array.isArray(value)
const natural = (value:unknown):value is number => typeof value === "number" && Number.isSafeInteger(value) && value >= 0
const identifier = (value:unknown):value is string => typeof value === "string" && /^[a-zA-Z0-9_.:@-]{1,256}$/.test(value)
const segment = (part:string) => !!part.trim() && part !== "." && part !== ".." && !/[\x00-\x1f\x7f]/.test(part)

const when = (row:Change) => displayText("instant",new Date(row.logicalTime).toISOString())

export function utcDay(value:unknown):value is string {
  if (typeof value !== "string" || !/^\d{4}-\d\d-\d\d$/.test(value)) return false
  const at = Date.parse(value+"T00:00:00.000Z")
  return Number.isFinite(at) && new Date(at).toISOString().slice(0,10) === value
}

export function descending<T>(items:readonly T[]) {
  return items.every((item,index)=>index === 0 || item < items[index-1]!)
}

function change(raw:unknown):Change {
  if (!record(raw) || !natural(raw.version) || raw.version < 1 || !natural(raw.commit) ||
      !natural(raw.logicalTime) || raw.logicalTime > 8_640_000_000_000_000 ||
      !natural(raw.definitionsVersion) || !Array.isArray(raw.changedProperties) ||
      !raw.changedProperties.every(identifier) || new Set(raw.changedProperties).size !== raw.changedProperties.length)
    throw Error("Invalid field changes")
  const fields = raw.changedProperties
  const details = {version:raw.version,commit:raw.commit,logicalTime:raw.logicalTime,fields}
  const reported = raw.reportedSource, hidden = raw.reportedSourceHidden ?? false
  if (typeof hidden !== "boolean" || (hidden && reported !== null && reported !== undefined)) throw Error("Invalid reported source")
  if (hidden) return {...details,hidden}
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
  return {...details,report:{source:system+" · "+id+" · "+reported.sourceVersion,system,record:id,version:reported.sourceVersion,mapping:reported.mappingVersion,rules}}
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
  const history = readHistory(doc,type,id,version)
  await confirm()
  return history
}

export function readHistory(doc:unknown, type:string, id:string, version:number):History {
  if (record(doc) && doc.partial === true && doc.objectType === type && doc.id === id && Array.isArray(doc.versions) &&
      !doc.versions.length && Array.isArray(doc.days) && doc.days.length <= 32 && typeof doc.truncated === "boolean") {
    const days = doc.days.map((entry:unknown):Day => {
      if (!record(entry) || !utcDay(entry.day) || !Array.isArray(entry.changedProperties) || !entry.changedProperties.every(identifier) ||
          !Array.isArray(entry.withheldProperties) || !entry.withheldProperties.every(identifier))
        throw Error("Invalid field changes")
      return {day:entry.day,fields:entry.changedProperties}
    })
    if (!descending(days.map(({day})=>day))) throw Error("Invalid field changes")
    return {versions:[],truncated:doc.truncated,days}
  }
  if (!record(doc) || doc.objectType !== type || doc.id !== id || !Array.isArray(doc.versions) ||
      doc.versions.length > 32 || typeof doc.truncated !== "boolean" || doc.partial !== undefined || doc.days !== undefined)
    throw Error("Record history changed")
  const versions = doc.versions.map(change)
  if (versions.some(row=>row.version > version) || !descending(versions.map(row=>row.version))) throw Error("Record history changed")
  return {versions,truncated:doc.truncated}
}

const olderChanges = "Older changes may exist."
const noChanges = "No changes to show."
const hiddenSource = "A source was reported, but you can’t see it"

function description(row:Change) {
  return row.fields.length ? row.fields.join(", ") : "No current fields changed"
}

export function changeSummary(history:History) {
  const rows = history.versions.map(row=>({id:when(row)+" · Commit "+row.commit,value:description(row)}))
  for (const {day,fields} of history.days ?? []) rows.push({id:day,value:fields.join(", ")})
  if (history.truncated) rows.push({id:"History",value:olderChanges})
  else if (history.days && !rows.length) rows.push({id:"History",value:noChanges})
  return rows
}

export function sourceSummary(history:History) {
  const sources = new Map<string,string>()
  for (const row of history.versions) {
    for (const field of row.fields) {
      if (sources.has(field)) continue
      const origin = row.report?.rules.has(field)
        ? "Reported · "+row.report.source+" · Mapping "+row.report.mapping : row.hidden ? hiddenSource : "No source declared"
      sources.set(field,origin+" · "+when(row))
    }
  }
  const rows = Array.from(sources,([field,value])=>({id:field,value}))
  if (history.truncated) rows.push({id:"Earlier changes",value:olderChanges})
  return rows
}

export function changeTimeline(history:History) {
  const events = history.versions.map((row):TimelineEvent => ({
    id:String(row.version),version:row.version,commit:row.commit,recordedAt:when(row),
    writer:description(row),source:row.report
      ? "Reported for "+Array.from(row.report.rules.keys()).join(", ")+" · "+row.report.source
      : row.hidden ? hiddenSource : "Source details unavailable",
    document:"",mapping:row.report?.mapping ?? "",
  }))
  const days = (history.days ?? []).map(({day,fields}):TimelineEvent => ({id:day,version:0,commit:0,recordedAt:"Some fields are not shared with you",
    writer:day+" · "+fields.join(", "),source:"Source details unavailable",document:"",mapping:""}))
  return {events:[...events,...days],truncated:history.truncated}
}

export function reportedField(history:History, field:string):FieldLineage & {status:string} {
  if (!identifier(field)) throw Error("Invalid field")
  const match = history.versions.find(row=>row.fields.includes(field))
  const day = history.days?.find(({fields})=>fields.includes(field))?.day
  const rule = match?.report?.rules.get(field)
  const recordedAt = match ? when(match)+" · Commit "+match.commit : day ? displayText("date",day) : ""
  const status = rule ? "reported" : match?.hidden ? "hidden" : match || day ? "undeclared" : history.truncated ? "earlier" : "absent"
  return {field,status,recordedAt,observedAt:"",sourceFields:rule?.sourceFields ?? [],transform:rule?.transform ?? "",
    source:rule && match?.report ? match.report.source : "",mapping:rule ? match?.report?.mapping ?? "" : "",upstream:[]}
}
