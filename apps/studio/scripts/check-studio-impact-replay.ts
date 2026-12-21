import assert from "node:assert/strict"
import { mkdtemp, rm, writeFile } from "node:fs/promises"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { withSignedCell, type SignedCell, type TestPrincipal } from "@norn/authoring/testing"
import type { ImpactPatch } from "@norn/authoring/client"
import type { Blueprint } from "../exact/blueprint.ts"
import { defaultPipeline, saveTestInput } from "../exact/pipeline.ts"
import { installedAction, scopedPath } from "../exact/installed.ts"
import { readRows, type Send } from "../exact/work-session.ts"
import { compileProject, type DefinitionsPlan } from "./studio-compile.ts"
import { captureImpact, dutyChanges, type ImpactRuntime } from "./studio-impact.ts"
import { impactGroups } from "./studio-impact-view.ts"
import { modelProgram } from "./model-source.ts"
import { assignedRoles, makeDesign, type LiveVersion } from "./studio-project.ts"
import { installedFinance } from "./studio-finance.ts"
import { accessRelation } from "../exact/access-relation.ts"
import { projectOf } from "./studio-ontology.ts"
import { hash } from "./screen-admission.ts"

const target={id:"company",environmentId:"dev"}
const scope={orgId:target.id,environmentId:target.environmentId}
const query=new URLSearchParams(scope).toString()
const actor="alex", people=[{id:actor,name:"Alex"},{id:"jo",name:"Jo"}]
const admin:TestPrincipal={subject:actor,role:"admin"}
const member=(roles:string[]):TestPrincipal=>({subject:actor,role:"member",domainRoles:roles})
const dir=join(import.meta.dir,"../exact")
const sender=(cell:SignedCell,as:TestPrincipal):Send=>(path,init)=>{
  assert.match(cell.baseUrl,/^http:\/\/127\.0\.0\.1:\d+$/)
  assert.match(path,/^\/v[12]\/(?:objects|actions|definitions|cell\/definitions:(?:plan|apply))\b/)
  return fetch(cell.baseUrl+scopedPath(path,query),{...init,redirect:"error",cache:"no-store",
    headers:{"content-type":"application/json",authorization:cell.authorization(as)}})
}
async function records(send:Send,type:string) {
  const page=await readRows(async path=>{
    const result=await send(path,{method:"GET"})
    assert.equal(result.status,200)
    return result.text()
  },scope.orgId+"/"+scope.environmentId,type,undefined,true)
  assert(!page.incomplete)
  return page.rows
}

function example() {
  const hours=makeDesign("records","Holiday hours","Stores","hours",{label:"Opening hours",review:true,objectKey:"hours"})
  hours.model.fields.push({key:"minutes",label:"Open minutes",kind:"int",required:true})
  hours.model.rules.push({key:"open_day",label:"Only open days",on:"create",field:"minutes",operator:"gt",value:"0"})
  hours.pipeline=defaultPipeline(hours)
  hours.pipeline.fields[0]!.column="regular"
  hours.outbound={destination:"locations",fields:[{field:"name",property:"specialHours"}]}
  saveTestInput(hours,[
    "reference,regular,minutes,holiday,holiday_minutes",
    "north,09:00-17:00,480,10:00-14:00,240",
    "east,08:00-17:00,540,09:00-11:00,120",
    "east,08:00-17:00,540,09:00-12:00,180",
    "west,09:00-16:00,420,closed,0",
  ].join("\n"))
  const calendar=makeDesign("records","Calendar","Stores","calendar",{label:"Regular",review:false,objectKey:"calendar"})
  calendar.model.fields.push({key:"holiday",label:"Holiday",kind:"text",required:true},
    {key:"minutes",label:"Minutes",kind:"int",required:true},{key:"holiday_minutes",label:"Holiday minutes",kind:"int",required:true})
  calendar.pipeline=defaultPipeline(calendar)
  hours.feed={app:calendar.id,view:"",columns:[{column:"regular",field:"name"},{column:"minutes",field:"minutes"}]}
  const current=projectOf([hours,calendar],[{user:actor,duty:hours.bindings.editor!},{user:actor,duty:calendar.bindings.editor!}])
  const candidate=structuredClone(current)
  const app=candidate.apps[0]!
  app.pipeline!.fields[0]!.column="holiday"
  app.pipeline!.fields[1]!.column="holiday_minutes"
  app.feed!.columns=[{column:"holiday",field:"holiday"},{column:"holiday_minutes",field:"holiday_minutes"}]
  const model=candidate.objects[0]!.model
  model.roles[0]!.edit=false
  model.roles[1]!.edit=true
  return {current,candidate}
}

async function isolated<T>(project:Blueprint,run:(cell:SignedCell)=>Promise<T>) {
  const home=await mkdtemp(join(tmpdir(),"impact-data-"))
  try {
    await writeFile(join(home,"records.norn.ts"),modelProgram(project.objects))
    return await withSignedCell({...scope,project:home},run)
  } finally { await rm(home,{recursive:true,force:true}) }
}

async function simulateRelease(proposal:ImpactPatch,recheck:()=>Promise<void>) {
  await recheck()
  assert.deepEqual(proposal,{destination:"locations/north",updateMask:["specialHours"],patch:{specialHours:"10:00-14:00"}})
  await withSignedCell({...scope,project:join(import.meta.dir,"impact-example")},async adapter=>{
    const publish=sender(adapter,member(["listing_publisher"]))
    const denied=sender(adapter,member(["listing_reader"]))
    const ids={location:"north"}
    const read=async ()=>(await records(publish,"listings.Location"))[0]!
    const seed=await installedAction(publish,"listings.seed",ids,{code:ids.location},"seed-north")
    assert.equal(seed.kind,"committed")
    const original=await read()
    const release=async (send:Send,previous:number)=>{
      await recheck()
      const input={previous,hours:proposal.patch.specialHours!}
      const key=hash([scope,proposal,previous])
      return installedAction(send,"listings.patch",ids,input,key)
    }
    assert.equal((await release(denied,original.version)).kind,"refused")
    assert.equal((await release(publish,original.version+1)).kind,"refused")
    assert.deepEqual(await read(),original)
    const applied=await release(publish,original.version)
    assert.equal(applied.kind,"committed")
    await adapter.restart()
    const retry=await release(publish,original.version)
    assert.equal(retry.kind,"committed")
    assert.equal(retry.receipt,applied.receipt)
    const after=await read()
    assert.equal(after.version,original.version+1)
    assert.deepEqual(after.values,{...original.values,special_hours:"10:00-14:00",revision:2})
    console.log("Explicit offline release",proposal,"one update after restart and retry",applied.receipt)
  })
}

async function preview() {
  const {current,candidate}=example()
  const check=(project:Blueprint)=>compileProject(dir,target,project,people)
  const base=check(current),compiled=check(candidate)
  return isolated(current,async cell=>{
    const owner=sender(cell,admin)
    const user=sender(cell,member(assignedRoles(current,actor)))
    const catalog=await (await owner("/v1/definitions",{})).json() as {version:number;receiptSha256:string}
    assert.equal(catalog.receiptSha256,base.receipt)
    const live:LiveVersion={blueprint:current,pages:base.pages,revision:1,author:actor,at:"2026-12-01T10:00:00Z",
      digest:hash([current,base.pages]),nativeVersion:catalog.version,receipt:catalog.receiptSha256}
    const seed=await installedAction(user,"company_calendar.create",{record:"central",event:"central-1"},
      {reference:"central",name:"09:00-17:00",minutes:480,holiday:"09:00-17:00",holiday_minutes:480},"seed-central")
    assert.equal(seed.kind,"committed")
    const data=async ()=>Promise.all(["company_calendar.Record","company_hours.Record","company_hours.StepEvent"].map(type=>records(user,type)))
    const initial=await data()
    const release=process.argv.includes("--release")
    const reviewed=release || process.argv.includes("--reviewed")
    const review={artifacts:JSON.parse(compiled.artifacts),expectedVersion:catalog.version,
      ...(reviewed && {impactContext:hash([target,actor,live.digest,candidate])})}
    const request=await owner("/v1/cell/definitions:plan",{method:"POST",body:JSON.stringify(review)})
    if (!request.ok) throw Error("The runtime refused the requested review. No patch was released.")
    const plan=await request.json() as DefinitionsPlan
    assert.equal(plan.receiptSha256,compiled.receipt)
    if (reviewed) {
      assert.match(plan.impactSnapshot ?? "",/^[0-9a-f]{64}$/)
      assert(!Object.hasOwn(plan,"checkedObjects"))
    }
    const preflights:string[]=[]
    const observed:ImpactRuntime={
      actor,compile:()=>base,read:type=>records(user,type),
      trial:async (defs,receipt,roles,run)=>isolated(defs===base ? current : candidate,async trial=>{
        assert.notEqual(cell.baseUrl,trial.baseUrl)
        const setup=await (await sender(trial,admin)("/v1/definitions",{})).json() as {receiptSha256:string}
        assert.equal(setup.receiptSha256,receipt)
        const send=sender(trial,member(roles))
        await run((path,init)=>{
          assert.equal(path,"/v2/actions/company_hours.create/preflight")
          preflights.push(path)
          return send(path,init)
        })
        assert.deepEqual(await records(send,"company_hours.Record"),[])
      }),
    }
    const input={live,project:candidate,compiled,plan,stamp:hash(candidate)}
    const replay=await captureImpact(input,observed)
    const capabilities=dutyChanges(current,candidate,{relation:accessRelation(JSON.parse(base.artifacts)),finance:installedFinance(current,JSON.parse(base.artifacts))},compiled,live.pages)
    const groups=impactGroups(target,live,actor,plan,capabilities,replay)
    for (const group of groups) console.log(group.label,group.rows.map(row=>row.label).join("\n"))
    assert(preflights.length>0)
    assert.deepEqual(await captureImpact(input,observed),replay)
    assert.deepEqual(await data(),initial)
    let reads=0,probes=0
    const denied=await captureImpact(input,{
      ...observed,actor:"jo",read:async ()=>{reads++;return []},
      trial:async (_defs,_receipt,_roles,run)=>run(async ()=>{probes++;throw Error("Not assigned")}),
    })
    assert.deepEqual([reads,probes],[0,0])
    assert.deepEqual(denied.map(run=>run.evidence),[{coverage:"unavailable"},{coverage:"unavailable"}])
    const historical=replay.find(r=>r.evidence.coverage!=="unavailable" && r.evidence.origin==="declared")?.evidence
    assert(historical && historical.coverage==="partial")
    assert.deepEqual(historical.rows.map(row=>[row.key,row.change]),[["east","conflict"],["north","updated"],["west","removed"]])
    assert.equal(historical.rows.find(row=>row.key==="west")?.candidate?.outcome,"refused")
    assert.equal(historical.totals.find(total=>total.field==="minutes")?.difference,"-660")
    assert(replay.some(r=>r.evidence.coverage==="complete" && r.evidence.origin==="authenticated" &&
      r.evidence.rows[0]?.candidate?.inputVersion==="central v1"))
    assert.deepEqual(capabilities.map(c=>[c.role,c.capability,c.change]),[["company_hours_editor","run company_hours.edit","lost"],
      ["company_hours_reviewer","run company_hours.edit","gained"],["person "+actor,"run company_hours.edit","lost"]])
    const proposals=historical.rows.flatMap(row=>row.proposed ?? [])
    assert.equal(proposals.length,1)
    if (reviewed) {
      const body=JSON.stringify({...review,expectedSnapshot:plan.impactSnapshot})
      const recheck=async ()=>{
        const fresh=await owner("/v1/cell/definitions:plan",{method:"POST",body})
        if (!fresh.ok) throw Error("The reviewed source is no longer available.")
        assert.deepEqual(await fresh.json(),plan)
        assert.deepEqual(await data(),initial)
      }
      if (release) await simulateRelease(proposals[0]!,recheck)
      await recheck()
      const edit=await installedAction(user,"company_calendar.edit",{record:"central",event:"central-2"},
        {previous:1,name:"09:00-17:00",minutes:480,holiday:"10:00-18:00",holiday_minutes:480},"change-central")
      assert.equal(edit.kind,"committed")
      const [changed]=await data()
      const original=initial[0]
      assert(changed && original)
      assert.equal(changed.length,original.length)
      assert.equal(changed[0]!.values.holiday_minutes,original[0]!.values.holiday_minutes)
      assert.notEqual(changed[0]!.values.holiday,original[0]!.values.holiday)
      const stale=await owner("/v1/cell/definitions:apply",{method:"POST",body})
      assert.equal(stale.status,409)
      assert.equal((await stale.json() as {code:string}).code,"defs.stale")
      await assert.rejects(recheck(),/reviewed source/)
      assert.deepEqual(await (await owner("/v1/definitions",{})).json(),catalog)
      console.log("The cell refused a change after the final review despite equal counts and minutes")
    }
  })
}

await preview()
