import assert from "node:assert/strict"
import { tmpdir } from "node:os"
import { mkdtemp, readdir, rm, writeFile } from "node:fs/promises"
import { join, resolve } from "node:path"
import { isDeepStrictEqual } from "node:util"
import { studioFixture, login } from "./check-studio-authoring.ts"
import { accountProfile } from "../exact/dashboard.ts"
import { studioView, studioEdit } from "../exact/studio-client.ts"
import { scoped, type InstalledCatalog } from "./studio-compile.ts"
import { nativeCli } from "./native-cli.ts"
import { compareArtifacts } from "./rebuild/compare.ts"
import { drive, edit, route, publish, available, type Attempt, type Controls, type Construct } from "./rebuild/controls.ts"
import { describe, extension, type Artifact, type Scenario } from "./rebuild/describe.ts"

const workspace={id:"company",environmentId:"dev"}
const scope=["--org",workspace.id,"--env",workspace.environmentId]
const fixture=resolve(import.meta.dir,"../../../fixtures/examples/studio-rebuild")
type Host=Awaited<ReturnType<Awaited<ReturnType<typeof studioFixture>>["start"]>>

async function api(host:Host):Promise<Controls> {
  const {send}=await login(host,"alex")
  const {pin}=await accountProfile(send)
  return {
    view:(...route)=>studioView(send,pin,...route),
    submit(panel,command,changes) {
      assert(available(panel,command,changes))
      const {app,section,item,stamp,review,fields}=panel
      return studioEdit(send,pin,app,section,item,stamp,{command,digest:review,values:fields.map(f=>changes[f.key] ?? f.value)})
    },
  }
}

async function observeStartup(start:()=>Promise<Host>) {
  const original=globalThis.fetch
  const catalogs:Promise<InstalledCatalog>[]=[]
  globalThis.fetch=new Proxy(original,{
    async apply(target,receiver,args:Parameters<typeof fetch>) {
      const response=await Reflect.apply(target,receiver,args)
      const url=new URL(response.url)
      if (response.ok && url.hostname==="127.0.0.1" && url.pathname==="/v1/definitions" &&
          url.searchParams.get("orgId")===workspace.id && url.searchParams.get("environmentId")===workspace.environmentId)
        catalogs.push(response.clone().json() as Promise<InstalledCatalog>)
      return response
    },
  })
  try {
    const host=await start()
    try {
      assert.equal(catalogs.length,1,"Expected the cell catalog during Studio recovery")
      const catalog=await catalogs[0]!
      return {host,artifacts:scoped(workspace,catalog.artifacts) as unknown as Artifact[],receipt:catalog.receiptSha256}
    } catch (error) {
      await host.close()
      throw error
    }
  } finally { globalThis.fetch=original }
}

function run(args:string[]) {
  return Bun.spawnSync([nativeCli(),...args,"--no-cache",...scope],{timeout:120_000})
}

function score(attempts:Attempt[], brief:Construct[], expected:Artifact[], actual:Artifact[]) {
  const summary:Record<string,{created:number;total:number;saved:number}>=Object.create(null)
  const gaps:Record<string,number>=Object.create(null)
  function lookup(list:Artifact[]) {
    const objects=new Map(list.flatMap(a=>{
      const obj=extension(a)?.object
      return obj ? [[obj.name,{obj,fields:a.payload.objectType!.properties}] as const] : []
    }))
    return ({kind,key,owner}:Construct)=>{
      const item=objects.get(owner)
      if (kind==="marking") return list.flatMap(a=>a.payload.markings ?? []).find(m=>m.id===key)
      if (!item) return
      const {obj,fields}=item
      if (kind==="object") return [obj.name,obj.implements,obj.version,obj.scope,obj.timezone]
      if (kind==="field" && obj.properties[key]) return [obj.properties[key],fields.find(f=>f.id===key)]
      if (kind==="key") return obj.unique?.find(tuple=>tuple.join(",")===key)
      if (kind==="link") return obj.links?.[key]
      if (kind==="numbering") return obj.namingSeries
    }
  }
  const before=lookup(expected), after=lookup(actual)
  for (const {kind} of brief) (summary[kind] ??= {created:0,total:0,saved:0}).total++
  for (const a of attempts) {
    const {kind}=a.construct
    const row=summary[kind]!
    if (a.saved) row.saved++
    const left=before(a.construct), right=after(a.construct)
    if (a.saved && left!==undefined && isDeepStrictEqual(left,right)) {
      row.created++
      a.gap=""
    }
    else {
      if (actual.length && a.gap==="omit decimal rounding") {
        const field=after(a.construct) as [{type:{rounding?:string}}] | undefined
        assert.equal(field?.[0].type.rounding,"refuse")
      }
      a.gap ||= right===undefined ? "missing on readback" : "changed on readback"
      const reason=kind+" · "+a.gap+" · "+a.file
      gaps[reason]=(gaps[reason] ?? 0)+1
    }
  }
  const first=attempts.find(a=>a.gap)
  const created=Object.values(summary).reduce((n,row)=>n+row.created,0)
  return {created,total:brief.length,summary,first:first && {kind:first.construct.kind,control:first.gap,file:first.file,
    remaining:summary[first.construct.kind]!.total-summary[first.construct.kind]!.created},
    gaps:Object.entries(gaps).sort((a,b)=>b[1]-a[1]),unattempted:brief.length-attempts.length}
}

async function replay(home:string, scenarios:Scenario[], file:string) {
  const results=[]
  for (const [i,s] of scenarios.entries()) {
    const steps=s.steps.map(step=>{
      const scoped=step as typeof step & {org?:string;env?:string}
      return {...step,...(scoped.org && scoped.org===s.org ? {org:workspace.id} : {}),
        ...(scoped.env && scoped.env===s.env ? {env:workspace.environmentId} : {})}
    })
    const path=join(home,"scenario-"+i+".json")
    await writeFile(path,JSON.stringify({...s,steps,org:workspace.id,env:workspace.environmentId}))
    const runTest=run(["test","--artifacts",file,"--foundation",path,"--json"])
    const report=JSON.parse(runTest.stdout.toString())
    const executed=report.scenarios?.[0]?.steps ?? []
    results.push({passed:runTest.exitCode===0 && report.ok===true && executed.length===steps.length,
      planned:steps.length,executed:executed.length,failed:executed.filter((s:{passed:boolean})=>!s.passed).length})
  }
  return results
}

async function controlReplay(expected:Artifact[],scenarios:Scenario[]) {
  const temp=await mkdtemp(join(tmpdir(),"target-control-"))
  try {
    const target=join(temp,"control.json")
    await writeFile(target,JSON.stringify(expected))
    return await replay(temp,scenarios,target)
  } finally { await rm(temp,{recursive:true,force:true}) }
}

export async function rebuild(expected:Artifact[], scenarios:Scenario[], keepGoing:boolean, browser?: (url:string)=>Promise<Controls>) {
  const brief=describe(expected,scenarios)
  assert(brief.some(c=>c.kind==="object"))
  const {start,home}=await studioFixture(false,undefined,undefined,browser ? resolve(process.env.EXACT_PREVIEW_HOME!,"sweep-work") : undefined)
  let host:Host|undefined
  try {
    host=await start()
    const sam=await login(host,"sam")
    await assert.rejects(sam.get("apps"),/403/)
    assert.equal((await sam.send("/api/host/v1/definitions?orgId=other&environmentId=dev",{})).status,403)
    const ui=browser ? await browser(host.url) : await api(host)
    const attempts=await drive(ui,brief,keepGoing)
    if (!keepGoing && attempts.some(a=>a.gap)) {
      const first=attempts.find(a=>a.gap)!
      return {published:false,first:{kind:first.construct.kind,control:first.gap,file:first.file,
        remaining:brief.slice(attempts.indexOf(first)).filter(c=>c.kind===first.construct.kind).length},
        total:brief.length,unattempted:brief.length-attempts.length}
    }
    const app=""
    await publish(ui,app)
    await host.close()
    host=undefined
    const recovered=await observeStartup(start)
    host=recovered.host
    const read=await (await login(host,"alex")).get("releases","1",app)
    assert.equal(read.release,"Release 1")
    const actual=recovered.artifacts
    const file=join(home,"rebuilt.json")
    await writeFile(file,JSON.stringify(actual))
    const check=run(["check","--artifacts",file,"--foundation","--strict-anchoring","--forbid-structural-duplicates","--json"])
    assert.equal(check.exitCode,0,check.stderr.toString())
    const {admitted,receiptSha256}=JSON.parse(check.stdout.toString())
    assert.equal(admitted,true)
    assert.equal(receiptSha256,recovered.receipt)
    let restored=false
    if (!browser) {
      const session=await api(host)
      const {ns}=route(brief[0]!.owner)
      const readers=async ()=>(await session.view("","model",ns)).fields.find(f=>f.key==="readerRoles")!.value
      const previous=await readers()
      await edit(session,ns,"save",{readerRoles:"trial_reader"})
      await publish(session,app)
      assert.equal(await readers(),"trial_reader")
      const second=await session.view(app,"releases","1")
      assert((await session.submit(second,"restore",{})).ok)
      await publish(session,app)
      const third=await session.view(app,"releases","3")
      assert.equal(third.release,"Release 3")
      assert.equal(await readers(),previous)
      const receipt=third.releaseGroups?.find(g=>g.tone==="receipt")?.rows[0]?.label
      assert.equal(receipt,recovered.receipt)
      restored=true
    }
    const {equal,missing,extra,changed}=compareArtifacts(expected,actual)
    const control=await controlReplay(expected,scenarios)
    assert(control.every(r=>r.passed),"Target scenario failed against its own definitions")
    const kinds=(items:typeof missing)=>Object.fromEntries(Object.entries(Object.groupBy(items,i=>i.kind)).map(([k,v])=>[k,v!.length]))
    return {published:true,restarted:true,restored,admitted,equal,missing:kinds(missing),extra:kinds(extra),changed:kinds(changed),
      ...score(attempts,brief,expected,actual),control,replay:await replay(home,scenarios,file)}
  } finally {
    await host?.close()
    await rm(home,{recursive:true,force:true})
  }
}

export async function publicTarget() {
  const compiled=run(["compile",fixture])
  assert.equal(compiled.exitCode,0,compiled.stderr.toString())
  const expected:Artifact[]=JSON.parse(compiled.stdout.toString())
  const dir=join(fixture,"tests")
  const scenarios:Scenario[]=await Promise.all((await readdir(dir)).filter(f=>f.endsWith(".json")).sort().map(f=>Bun.file(join(dir,f)).json()))
  assert(scenarios.length)
  return {expected,scenarios}
}

if (import.meta.main) {
  const args=process.argv.slice(2)
  const target=args.indexOf("--oracle")
  const {expected,scenarios}=target===-1 ? await publicTarget() : await Bun.file(resolve(args[target+1]!)).json()
  const report=await rebuild(expected,scenarios,args.includes("--continue"))
  console.log(JSON.stringify(report,null,2))
  if (!("equal" in report && report.equal && !report.first && report.replay.every(r=>r.passed))) process.exitCode=1
}
