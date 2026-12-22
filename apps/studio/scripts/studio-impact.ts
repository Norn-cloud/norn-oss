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
import type { ReportIndex } from "./installed-reports.ts"
import type { Compilation, DefinitionsPlan } from "./studio-compile.ts"
import { installedFinance, type FinancePolicyReader } from "./studio-finance.ts"
import { dutyOf, resolveApps, rolesOf } from "./studio-ontology.ts"
import { objectPolicy, readableViews } from "./studio-permissions.ts"
import { principalsOf } from "./access-principals.ts"
import { accessRelation, constraintChanges, relationChanges, tuples, type AccessRelation, type Capability, type Condition, type Tuple } from "../exact/access-relation.ts"
import { appsForGrants, assignedRoles, type Installation, type LiveVersion } from "./studio-project.ts"

type Side = "current" | "candidate"
type Source = { kind:"file"; csv:string; release:number } | { kind:"feed" }
type Replay = { app:string; source:string; evidence:ImpactEvidence }
type Job = { id:string; title:string; source:Source; current?:ImpactRun; candidate?:ImpactRun }
type ImpactRequest = { live:LiveVersion; project:Blueprint; compiled:Compilation; plan:DefinitionsPlan; stamp:string }
export type ImpactSession = {
  binding:string
  visibleCount?:(project:Blueprint,type:string)=>Promise<number|undefined>
  capture:(request:ImpactRequest)=>Promise<Replay[]>
}
export type ImpactRuntime = {
  actor:string
  read:(type:string)=>Promise<CellRow[]>
  compile:(project:Blueprint)=>Compilation
  trial:(compiled:Compilation,receipt:string,roles:string[],run:(send:Send)=>Promise<void>)=>Promise<void>
}

function roleViews(project:Blueprint,relation:AccessRelation,policy:FinancePolicyReader,pages:Installation["pages"],reports?:ReportIndex) {
  if (!reports?.pages.length && !pages.some(page=>page.widgets?.length)) return []
  const duties=new Set(project.objects.filter(object=>object.kind!=="records").flatMap(object=>Object.values(object.bindings)))
  if (reports?.pages.length) for (const {id} of project.duties) duties.add(id)
  return [...duties].flatMap(role=>{
    const granted=project.objects.flatMap(object=>rolesOf(object)
      .filter(({key})=>dutyOf(object,key)===role).map(({key})=>({source:object.source,role:key})))
    const assigned=appsForGrants({blueprint:project,pages},granted,relation)
    const views=readableViews(project,[role],policy,assigned.pages)
    for (const page of reports?.select([role]) ?? []) for (const widget of page.widgets) views.add(widget.view)
    return [...views].map(view=>({role,capability:"view "+view}))
  })
}

export type PriorAccess = { relation:AccessRelation; finance:FinancePolicyReader }
type DutyChange = { role:string; capability:string; change:"gained"|"lost" }

const verbs:Record<Capability,string>={run:"run",read:"read",reveal:"reveal",declassify:"share",view:"view",unmask:"unmask"}
const principal=(id:string)=>id.startsWith("role:") ? id.slice(5) : "person "+id.slice(id.indexOf(":")+1)
const place=(item:{field:string;binding?:string})=>item.binding===undefined ? item.field : item.binding+"."+item.field
const when=(conditions:readonly Condition[])=>conditions.map(item=>"raw" in item ? "a native condition" : "marking" in item ? "the actor may see "+item.marking
  : item.principal && item.value==="subject_id" && item.op==="ne" ? "the actor is not "+place(item)
  : item.principal && item.value==="subject_id" && item.op==="eq" ? "the actor is "+place(item)
  : place(item)+" "+item.op+" "+(item.principal ? "actor "+item.value : item.value)).join(" and ")
const scoped=(conditions:readonly Condition[])=>conditions.length ? " only when "+when(conditions) : ""

function accessChanges(before:AccessRelation,live:Blueprint,after:AccessRelation,project:Blueprint):DutyChange[] {
  const shown=(list:Tuple[])=>list.filter(({capability})=>capability!=="view" && capability!=="unmask")
  const relation=relationChanges(shown(tuples(before,principalsOf(live))),shown(tuples(after,principalsOf(project)))).map(({kind,tuple,before,after}):DutyChange=>{
    const base=verbs[tuple.capability]+" "+tuple.target
    const state=(sets:readonly Condition[][])=>sets.map(item=>item.length ? "only when "+when(item) : "always").join(" or ")
    const capability=kind==="gain" || kind==="lose" ? base+scoped(tuple.conditions)
      : base+" now "+state(after)+" (was "+state(before)+")"
    return {role:principal(tuple.principal),capability,change:kind==="gain" || kind==="loosen" ? "gained" : "lost"}
  })
  const constraints=constraintChanges(before,after).map(({kind,constraint}):DutyChange=>({role:constraint.target,
    capability:(kind==="drop" ? "no longer " : "now ")+(constraint.kind==="guard" ? "checks " : constraint.kind==="marking" ? "marked " : constraint.kind+" ")+(constraint.label || constraint.detail),
    change:kind==="drop" ? "gained" : "lost"}))
  return [...relation,...constraints]
}

export function dutyChanges(live:Blueprint,project:Blueprint,prior:PriorAccess,compiled:Compilation,priorPages:Installation["pages"]=[],
  reports?:{before:ReportIndex|undefined;after:ReportIndex|undefined}):DutyChange[] {
  const after=accessRelation(JSON.parse(compiled.artifacts))
  const views=compareCapabilities(
    roleViews(live,prior.relation,prior.finance,priorPages,reports?.before),
    roleViews(project,after,installedFinance(project,JSON.parse(compiled.artifacts)),compiled.pages,reports?.after),
  )
  const key=(item:DutyChange)=>JSON.stringify([item.role,item.capability,item.change])
  const unique=new Map([...accessChanges(prior.relation,live,after,project),...views].map(item=>[key(item),item]))
  return [...unique.values()].sort((a,b)=>a.role<b.role ? -1 : a.role>b.role ? 1 : a.capability<b.capability ? -1 : a.capability>b.capability ? 1 : 0)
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
