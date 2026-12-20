import { compareCapabilities, compareImpact, type ImpactEvidence, type ImpactObservation, type ImpactRun } from "@norn/authoring/client"
import type { AppDesign, Blueprint } from "../exact/blueprint.ts"
import { preflightAction } from "../exact/installed.ts"
import { MAX_TEST_INPUT_BYTES, MAX_TEST_ROWS, planFeed, planPipeline, validKey } from "../exact/pipeline.ts"
import { sourceSelection } from "../exact/record-views.ts"
import { recordAccess, recordsAdapter } from "../exact/records.ts"
import type { CellRow, ImportRow, WorkContext } from "../exact/work-items.ts"
import { bindCommand } from "../exact/work-pages.ts"
import type { Send } from "../exact/work-session.ts"
import { hash } from "./screen-admission.ts"
import type { Compilation, DefinitionsPlan } from "./studio-compile.ts"
import { installedFinance, type FinancePolicyReader } from "./studio-finance.ts"
import { resolveApps } from "./studio-ontology.ts"
import { objectActions, objectPolicy } from "./studio-permissions.ts"
import { assignedRoles, type Installation, type LiveVersion } from "./studio-project.ts"

type Side = "current" | "candidate"
type Source = { kind:"file"; csv:string; release:number } | { kind:"feed" }
type Replay = { app:string; source:string; evidence:ImpactEvidence }
type Job = { id:string; title:string; source:Source; current?:ImpactRun; candidate?:ImpactRun }
type ImpactRequest = { live:LiveVersion; project:Blueprint; compiled:Compilation; plan:DefinitionsPlan; stamp:string }
export type ImpactSession = {
  binding:string
  capture:(request:ImpactRequest)=>Promise<Replay[]>
}
export type ImpactRuntime = {
  actor:string
  read:(type:string)=>Promise<CellRow[]>
  compile:(project:Blueprint)=>Compilation
  trial:(compiled:Compilation,receipt:string,roles:string[],run:(send:Send)=>Promise<void>)=>Promise<void>
}

function roleViews(project:Blueprint,policy:FinancePolicyReader,pages:Installation["pages"]) {
  if (!pages.some(page=>page.widgets?.length)) return []
  const objects=new Map(project.objects.map(object=>[object.source,object]))
  const roles=new Set(project.objects.filter(object=>object.kind!=="records").flatMap(object=>Object.values(object.bindings)))
  const result:{role:string;capability:string}[]=[]
  for (const role of roles) {
    const sources=new Set(project.objects.filter(object=>Object.values(object.bindings).includes(role)).map(object=>object.source))
    const ids=new Set<string>()
    for (const app of project.apps) {
      if (!sources.has(app.source)) continue
      ids.add(app.id)
      const object=objects.get(app.source)
      if (!object) continue
      for (const surface of app.surfaces ?? []) {
        if (!surface.role || (Object.hasOwn(object.bindings,surface.role) && object.bindings[surface.role]===role))
          ids.add(surface.id)
      }
    }
    const views=new Set<string>()
    const checked=new Set<string>()
    for (const page of pages) {
      const widgets=page.widgets
      if (!ids.has(page.id) || !widgets?.length) continue
      const [source=""]=page.source.split(".")
      const object=objects.get(source)
      if (!object || object.kind==="records" || !sources.has(source)) continue
      const reader=policy(object)
      for (const {view} of widgets) {
        if (views.has(view)) continue
        const key=page.source+"\0"+view
        if (checked.has(key)) continue
        checked.add(key)
        if (reader.canReadView(page.source,view,[role])) views.add(view)
      }
    }
    for (const view of views) result.push({role,capability:"view "+view})
  }
  return result
}

export function dutyChanges(live:Blueprint,project:Blueprint,current:FinancePolicyReader,compiled:Compilation,priorPages:Installation["pages"]=[]) {
  const capabilities=(project:Blueprint,policy:FinancePolicyReader,pages:Installation["pages"])=>[
    ...project.objects.flatMap(object=>{
      const actions=objectActions(object,policy)
      const readers=object.kind==="records" ? recordAccess(object).read.roles : Object.values(object.bindings)
      return [...readers.map(role=>({role,capability:"read "+object.source})),
        ...actions.flatMap(action=>action.roles.map(role=>({role,capability:action.id})))]
    }),
    ...roleViews(project,policy,pages),
  ]
  return compareCapabilities(
    capabilities(live,current,priorPages),
    capabilities(project,installedFinance(project,JSON.parse(compiled.artifacts)),compiled.pages),
  )
}

function jobs(live:LiveVersion, project:Blueprint, actor:string) {
  const before=resolveApps(live.blueprint), after=resolveApps(project)
  const affected=(apps:AppDesign[],app:AppDesign | undefined,blueprint:Blueprint)=>{
    if (!app) return null
    const source=apps.find(item=>item.id===app.feed?.app)
    const roles=assignedRoles(blueprint,actor)
    return [app.source,app.pipeline,app.sampleCsv,app.outbound,app.feed,objectPolicy(app),
      Object.values(app.bindings).filter(role=>roles.includes(role)),source && [objectPolicy(source),source.views]]
  }
  const work:Job[]=[]
  for (const id of new Set([...before,...after].map(app=>app.id))) {
    const old=before.find(app=>app.id===id), next=after.find(app=>app.id===id)
    const app=next ?? old!
    if (hash(affected(before,old,live.blueprint))===hash(affected(after,next,project))) continue
    const csv=old?.sampleCsv || next?.sampleCsv
    if (csv || !(old?.feed || next?.feed))
      work.push({id,title:app.title,source:{kind:"file",csv:csv ?? "",release:old?.sampleCsv ? live.revision : 0}})
    if (old?.feed || next?.feed) work.push({id,title:app.title,source:{kind:"feed"}})
  }
  return work
}

function visibleValues(row:CellRow | undefined,app:AppDesign) {
  if (!row || row.id!==row.values.reference || row.revealable?.length) throw Error("Incomplete record")
  const values:Record<string,string|number|boolean>={reference:row.id}
  for (const field of app.model.fields) {
    const value=row.values[field.key]
    if (typeof value!=="string" && typeof value!=="boolean" && typeof value!=="number") throw Error("Missing field")
    values[field.key]=value
  }
  return values
}

async function observe(app:AppDesign, installation:Installation, roles:string[], entries:ImportRow[], existing:CellRow[], send:Send) {
  if (entries.length>MAX_TEST_ROWS) throw Error("Replay limit exceeded")
  const page=installation.pages.find(p=>p.id===app.id)
  if (!page || page.source!==app.source+".Record") throw Error("Unbound record creation")
  const observations:ImpactObservation[]=[]
  for (const row of entries) {
    const key=row.label
    if (!validKey(key)) throw Error("Missing key")
    const action=app.source+".create"
    const inputVersion=row.sourceVersion===undefined ? "line "+row.line : key+" v"+row.sourceVersion
    const item={key,action,inputVersion}
    if (row.recordCheck==="duplicate") continue
    if (row.recordCheck==="conflict") observations.push({...item,outcome:"conflict",reason:"key collision"})
    else if (row.recordCheck==="existing")
      observations.push({...item,outcome:"unchanged",values:visibleValues(existing.find(r=>r.id===key),app)})
    else if (row.recordCheck==="denied" || row.recordCheck==="rule")
      observations.push({...item,outcome:"refused",reason:row.recordCheck==="denied" ? "create permission" : "mapping rule"})
    else {
      const command=row.command
      if (!command || command.action!==action || command.ids.record!==key || command.input.reference!==key)
        throw Error("Required input unavailable")
      const binding=bindCommand(page,"import",command)
      if (!binding.roles.some(role=>roles.includes(role))) throw Error("Inconsistent action binding")
      const decision=await preflightAction(send,action,command.ids,command.input,"impact-"+hash([item,command]))
      if (decision.kind==="unknown" || (decision.kind==="ready" && decision.replay)) throw Error("Unobserved decision")
      observations.push(decision.kind==="refused" ? {...item,outcome:"refused",reason:decision.code}
        : {...item,outcome:"allowed",values:command.input})
    }
  }
  return {observations,...(app.outbound && {projection:app.outbound})}
}

async function rerun(job:Job, installation:Installation, live:LiveVersion, runtime:ImpactRuntime, send:Send) {
  const apps=resolveApps(installation.blueprint)
  const app=apps.find(a=>a.id===job.id)
  if (!app || (job.source.kind==="feed" && !app.feed)) return {observations:[]}
  if (app.kind!=="records" || !app.pipeline) throw Error("Unsupported replay")
  const roles=assignedRoles(installation.blueprint,runtime.actor)
  const context:WorkContext={actor:"user:"+runtime.actor,roles,practice:true,read:runtime.read}
  const installed=live.blueprint.objects.find(object=>object.source===app.source)
  const existing=installed ? await runtime.read(app.source+".Record") : []
  if (existing.some(row=>row.id!==row.values.reference)) throw Error("Unproven record identity")
  let entries:ImportRow[]
  if (job.source.kind==="file") {
    const {csv}=job.source
    if (!csv || Buffer.byteLength(csv)>MAX_TEST_INPUT_BYTES) throw Error("Missing saved input")
    entries=await planPipeline(app,{...context,read:async ()=>existing},csv,false)
  } else {
    const feed=app.feed!
    const source=apps.find(a=>a.id===feed.app)
    if (!source || source.kind!=="records" || !recordAccess(source).read.roles.some(role=>roles.includes(role)))
      throw Error("Missing source")
    const list=await recordsAdapter(source).load(context)
    const rows=sourceSelection(source,feed,list,feed.inbox ? existing : undefined)
    if (rows.length>MAX_TEST_ROWS) throw Error("Replay limit exceeded")
    entries=await planFeed(app,source,rows,context,existing)
  }
  return observe(app,installation,roles,entries,existing,send)
}

export async function captureImpact(request:ImpactRequest, runtime:ImpactRuntime):Promise<Replay[]> {
  const {live,project,compiled,plan}=request
  const work=jobs(live,project,runtime.actor)
  const currentRoles=assignedRoles(live.blueprint,runtime.actor)
  const readable=new Set(live.blueprint.objects.flatMap(object=>{
    if (object.kind!=="records" || !recordAccess(object).read.roles.some(role=>currentRoles.includes(role))) return []
    return [object.source+".Record",object.source+".StepEvent"]
  }))
  const cache=new Map<string,Promise<CellRow[]>>()
  const read=(type:string)=>{
    if (!readable.has(type)) throw Error("Input unavailable")
    const rows=cache.get(type) ?? runtime.read(type)
    cache.set(type,rows)
    return rows
  }
  async function run(side:Side,installation:Installation,receipt:string) {
    const roles=assignedRoles(installation.blueprint,runtime.actor)
    const available:Job[]=[]
    for (const job of work) {
      const app=installation.blueprint.apps.find(a=>a.id===job.id)
      if (!app || (job.source.kind==="feed" && !app.feed)) job[side]={observations:[]}
      else if (job.source.kind==="feed" || job.source.csv) available.push(job)
    }
    if (!available.length) return
    try {
      const defs=side==="current" ? runtime.compile(live.blueprint) : compiled
      await runtime.trial(defs,receipt,roles,async send=>{
        for (const job of available) {
          try { job[side]=await rerun(job,installation,live,{...runtime,read},send) }
          catch { delete job[side] }
        }
      })
    } catch { for (const job of available) delete job[side] }
  }
  await run("current",live,live.receipt)
  await run("candidate",{blueprint:project,pages:compiled.pages},plan.receiptSha256)
  return work.map(({id,title,source,current,candidate})=>{
    const app=resolveApps(project).find(a=>a.id===id) ?? resolveApps(live.blueprint).find(a=>a.id===id)!
    const totals=app.model.fields.filter(field=>field.kind==="int").map(field=>field.key)
    const origin=source.kind==="file" ? "declared" : "authenticated"
    const inputVersions=(run:ImpactRun|undefined)=>run?.observations.map(item=>item.inputVersion)
    const version=source.kind==="file" ? hash(source) : hash([
      live.blueprint.apps.find(a=>a.id===id)?.feed?.app,inputVersions(current),
      project.apps.find(a=>a.id===id)?.feed?.app,inputVersions(candidate),
    ])
    const label=source.kind==="feed" ? "Signed workspace records" : !source.csv ? "No saved example" :
      source.release ? "Saved input from release "+source.release : "Draft example"
    return {app:title,source:label,evidence:compareImpact(current && candidate ? {origin,version,current,candidate,totals} : {origin:"unavailable"})}
  })
}
