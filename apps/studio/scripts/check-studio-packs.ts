import assert from "node:assert/strict"
import { existsSync } from "node:fs"
import { cp, mkdir, readFile, rm, writeFile } from "node:fs/promises"
import { join } from "node:path"
import { adapters, mountedWork, studioIdentity, studioPath } from "../exact/operations.ts"
import { studioEdit, studioView } from "../exact/studio-client.ts"
import type { StudioPanel } from "../exact/studio-view.ts"
import { loadInbox, loadQueue } from "../exact/work-actions.ts"
import type { Send } from "../exact/work-session.ts"
import { login, studioFixture, type StudioGateway } from "./check-studio-authoring.ts"
import { MembershipChanged, studioSession } from "./studio-session.ts"

type Host=Awaited<ReturnType<Awaited<ReturnType<typeof studioFixture>>["start"]>>

function workspace(host:Host,id:string) {
  const account=host.account!
  const origin=account.origin
  const headers={cookie:account.cookie(id),origin,host:new URL(origin).host,"sec-fetch-site":"same-origin"}
  const send:Send=(path,init)=>{
    assert.equal(init.credentials,"same-origin")
    assert.equal(init.redirect,"error")
    const request={...init,headers:{...headers,...init.headers}}
    if (path==="/api/me") return account.dispatch(new Request(origin+path,request))
    assert(path.startsWith("/work/api/"))
    return account.forward(host.url,path,request)
  }
  const work=mountedWork(send)
  const profile=()=>studioIdentity(send,"",origin)
  return {send,work,profile,origin}
}

async function scopeChecks(host:Host) {
  assert.equal(studioPath("", "/api/me"), "/api/me")
  assert.equal(studioPath("", "/api/studio"), "/api/studio")
  assert.equal(studioPath("https://studio.norn.cloud", "/api/me"), "/work/api/me")
  assert.equal(studioPath("https://studio.norn.cloud", "/api/host/v1/definitions"), "/work/api/host/v1/definitions")
  assert.equal(studioPath("https://studio.norn.cloud", "/api/catalog"), "/api/catalog")
  const {send,work,origin,profile}=workspace(host,"alex")
  const author=await profile()
  assert(!author.operations && author.designer && author.appPin && !author.workPin)
  assert.deepEqual(JSON.parse(author.pin),["alex","company"])
  assert.deepEqual(JSON.parse(author.appPin).slice(0,2),["alex","company"])
  assert.notEqual(author.pin,author.appPin)
  await assert.rejects(studioView(work,author.pin,"","apps",""),/Account changed/)
  assert.throws(()=>work("/api/workspaces",{}),/Invalid Work/)
  const anonymous=await studioIdentity(async path=>{
    assert.equal(path,"/api/me")
    return new Response(null,{status:401})
  },"",origin)
  assert(anonymous.signedOut && !anonymous.appPin)
  for (const change of ["user","organization","role","environmentId","ordinary","offline","html",401,403,404,503]) {
    const changed:Send=async (path,init)=>{
      if (path!=="/work/api/me") return send(path,init)
      if (typeof change==="number") return new Response(null,{status:change})
      if (change==="offline") throw Error("Work unavailable")
      if (change==="html") return new Response("<html></html>")
      const me=await (await send(path,init)).json()
      if (change==="user") me.user.id="sam"
      if (change==="organization") me.organization.id="other"
      if (change==="role") me.organization.role="member"
      if (change==="environmentId") me.environmentId="other"
      if (change==="ordinary") delete me.operations
      return Response.json(me)
    }
    const current=await studioIdentity(changed,"",origin)
    assert.equal(current.pin,author.pin)
    assert.equal(current.accountUrl,origin+"/")
    assert(!current.operations && !current.sample && !current.signedOut)
    assert(!current.designer && !current.appPin && !current.workPin && !current.workApps.length)
  }
  const alternative=workspace(host,"sam")
  let reads=0
  await assert.rejects(studioIdentity((path,init)=>
    path==="/api/me" && ++reads===2 ? alternative.send(path,init) : send(path,init),"",origin),/Workspace changed/)
  assert(!(await alternative.profile()).appPin)
  const inactive=await studioIdentity(alternative.work,origin)
  await assert.rejects(studioView(alternative.work,inactive.pin,"","apps",""))
}

async function install(host:Host) {
  const {work,profile}=workspace(host,"alex")
  const {appPin}=await profile()
  const view=(item:string,section="apps")=>studioView(work,appPin,"",section,item)
  const edit=(panel:StudioPanel,command:string,changes:Record<string,string>={},digest=panel.review)=>{
    for (const key of Object.keys(changes)) assert(panel.fields.some(field=>field.key===key),"Missing "+key)
    const input={command,digest,values:panel.fields.map(field=>changes[field.key] ?? field.value)}
    return studioEdit(work,appPin,panel.app,panel.section,panel.item,panel.stamp,input)
  }
  const leave=await view("+leave")
  assert.deepEqual(leave.rows.filter(row=>row.tag==="Pack").map(row=>row.id).sort(),["+cash-count","+leave","+receivables"])
  assert(leave.fields.filter(field=>field.key.startsWith("person/")).every(field=>field.value===""))
  const first=await edit(leave,"create",{"person/editor":"sam","person/reviewer":"kim"})
  assert(first.ok,first.message)
  assert.equal(first.app,"time-off")
  assert(!(await edit(leave,"create")).ok)
  const cash=await view("+cash-count")
  assert(!cash.rows.some(row=>row.id==="+leave"))
  const conflict=await edit(cash,"create",{"person/cashier":"sam","person/supervisor":"sam"})
  assert(!conflict.ok,conflict.message)
  const indirect=await edit(await view("+cash-count"),"create",{"person/cashier":"kim","bind/supervisor":"company_leave_reviewer"})
  assert(!indirect.ok && indirect.message.includes("different people"),indirect.message)
  const second=await edit(await view("+cash-count"),"create",{"person/cashier":"sam","bind/supervisor":"company_leave_reviewer"})
  assert(second.ok,second.message)
  const mixed=await edit(await view("+receivables"),"create",{"bind/collector":"company_leave_editor","person/collector":"pat"})
  assert(!mixed.ok && mixed.message.includes("existing duty"),mixed.message)
  const third=await edit(await view("+receivables"),"create",{"bind/collector":"company_leave_editor","bind/reviewer":"company_leave_reviewer"})
  assert(third.ok,third.message)
  assert(!(await workspace(host,"sam").profile()).appPin)
  const preview=await edit(await view("@","releases"),"review")
  assert(preview.ok,preview.message)
  const review=await view("@","releases")
  assert.match(review.review,/^[a-f0-9]{64}$/)
  assert(!(await edit(review,"publish",{},"wrong")).ok)
  const publish=await edit(review,"publish")
  assert(publish.ok,publish.message)
  assert(!(await workspace(host,"pat").profile()).appPin)
  assert(!(await profile()).workApps.length)
  return appPin
}

async function bindingChecks() {
  const origin="https://studio.example.com"
  const revision = "a".repeat(64)
  const organization = {id:"workspace_"+"c".repeat(64),name:"Test",role:"owner"}
  const profile = {user:{id:"alex",name:"Alex",email:"alex@example.org"},organization,environmentId:"warehouse"}
  let binding:unknown = {revision,authMethod:"password"}
  let active = true
  let calls = 0
  const read = studioSession({origin,dispatch:async request=>{
    calls++
    assert.equal(request.url,origin+"/api/me")
    assert.equal(request.headers.get("x-norn-session-projection"),"1")
    assert.equal(request.headers.get("cookie"),"test=synthetic")
    assert.equal(request.headers.has("x-norn-session"),false)
    if (!active) return new Response(null,{status:403})
    return Response.json({...profile,sessionBinding:binding})
  }})
  const request = new Request(origin+"/work/api/me",{headers:{cookie:"test=synthetic","x-norn-session":"untrusted"}})
  const initial = await read(request)
  assert(initial && initial.amr==="password" && !initial.pin.includes(revision))
  assert.equal((await read(request,initial.pin))?.pin,initial.pin)
  organization.role="member"
  assert.notEqual((await read(request,initial.pin))?.pin,initial.pin)
  organization.role="owner"
  binding={revision:"b".repeat(64),authMethod:"password"}
  assert.notEqual((await read(request,initial.pin))?.pin,initial.pin)
  for (const value of [null,{}, {revision:"",authMethod:"oauth"},{revision,authMethod:"untrusted"}]) {
    binding=value
    await assert.rejects(read(request,initial.pin),/session/)
  }
  active=false
  await assert.rejects(read(request,initial.pin),MembershipChanged)
  assert.equal(calls,9)
}

async function concurrentProfiles() {
  const origin="https://studio.example.com"
  const first=new Request(origin,{headers:{cookie:"id=one"}})
  const second=new Request(origin,{headers:{cookie:"id=two"}})
  const write=new Request(origin,{method:"POST",headers:{cookie:"id=one"}})
  const dispatched=Promise.withResolvers<void>()
  const resume=Promise.withResolvers<void>()
  let pause=false, calls=0, revision="a".repeat(64)
  const read=studioSession({origin,dispatch:async request=>{
    calls++
    const current=revision
    if (pause) {
      pause=false
      dispatched.resolve()
      await resume.promise
    }
    const id=request.headers.get("cookie")==="id=one" ? "one" : "two"
    return Response.json({user:{id,name:id,email:id+"@example.org"},organization:null,environmentId:null,
      sessionBinding:{authMethod:"password",revision:current}})
  }})
  const initial=await read(first)
  assert(initial)
  const {pin}=initial
  const responses=await Promise.all([read(first,pin),read(first,pin),read(first,pin)])
  assert.equal(calls,2)
  assert(responses.every(r=>r?.pin===pin))
  const [,other]=await Promise.all([read(first,pin),read(second,pin),read(first,"other")])
  assert.equal(calls,5)
  assert.equal(other?.user.id,"two")
  await Promise.all([read(write,pin),read(write,pin),read(first),read(first)])
  assert.equal(calls,9)
  pause=true
  const older=read(first,pin)
  await dispatched.promise
  revision="b".repeat(64)
  const later=read(first,pin)
  resume.resolve()
  assert.equal((await older)?.pin,pin)
  assert.notEqual((await later)?.pin,pin)
  assert.equal(calls,11)
}

async function routeChecks() {
  const contract=await readFile(join(import.meta.dir,"../exact/app.contract"),"utf8")
  assert.match(contract,/installedApp "\/apps\/:page"/)
  assert.match(contract,/workDetail "\/apps\/:page\/records\/:id"/)
  assert.match(contract,/derive directWorkRoute = top\(nav\)\.name == "installedApp" or top\(nav\)\.name == "workDetail"/)
  assert.match(contract,/derive installedPageAllowed = identity\.workApps\.filter\(app => app\.id == installedPage\)\.length > 0/)
  assert.match(contract,/else if directWorkRoute and !installedPageAllowed[\s\S]*testId="return-my-work"/)
  assert.match(contract,/testId="return-studio"/)
}

export async function checkStudioPacks(project:string,gateway?:StudioGateway) {
  await routeChecks()
  await bindingChecks()
  await concurrentProfiles()
  const {start,home,account}=await studioFixture(true,undefined,gateway)
  let host:Host | undefined
  try {
    const installed=join(home,"project")
    const file=join(installed,"norn.json")
    const manifest=JSON.parse(await readFile(join(project,"norn.json"),"utf8"))
    await mkdir(installed)
    await cp(join(project,"packs"),join(installed,"packs"),{recursive:true})
    const selected={...manifest,sources:["packs/app-leave/src"]}
    await writeFile(file,JSON.stringify(selected))
    const launcher=join(installed,"packs/app-leave/start.sh")
    await writeFile(launcher,"")
    await assert.rejects(start(),/Unexpected app pack file/)
    await rm(launcher)
    const other=join(installed,"other")
    await mkdir(other)
    await writeFile(join(other,"invalid.norn.ts"),"export const ignored = Norn.unknown()")
    await writeFile(file,JSON.stringify({...selected,sources:[...selected.sources,"other"]}))
    await assert.rejects(start(),/Check the installed Norn project/)
    assert.equal(existsSync(join(home,"cells","company")),false)
    await writeFile(file,JSON.stringify(selected))
    await rm(other,{recursive:true})
    host=await start()
    const first=workspace(host,"alex")
    const select=()=>first.profile().then(identity=>studioView(first.work,identity.appPin,"","apps",""))
    const available=async ()=>(await select()).rows.filter(row=>row.tag==="Pack").map(row=>row.id)
    assert.deepEqual(await available(),["+leave"])
    const lock=join(project,"norn-packs.lock.json")
    if (existsSync(lock)) await cp(lock,join(installed,"norn-packs.lock.json"))
    await writeFile(file,JSON.stringify(manifest))
    assert.deepEqual(await available(),["+leave"])
    await host.close()
    host=undefined
    host=await start()
    await scopeChecks(host)
    const old=await install(host)
    const sam=await login(host,"sam")
    const kim=await login(host,"kim")
    assert.deepEqual((await sam.me()).roles.sort(),["cashier","company_leave_editor"])
    assert.deepEqual((await kim.me()).roles,["company_leave_reviewer"])
    const worker=workspace(host,"sam")
    const identity=await worker.profile()
    assert(!identity.operations && !identity.designer && identity.appPin && identity.workPin)
    assert.deepEqual(identity.workApps.map(a=>a.id).sort(),["cash-count","leave-decisions","receivables","time-off"])
    assert.equal(identity.workPin,(await sam.profile()).workPin)
    const page=await loadQueue(worker.work,adapters,"time-off",identity.workPin,"","",0,"all")
    assert.equal(page.all,0)
    const durationOnlyLeave="sha256:cc65c52f231e4f43e02b5263300fa71e3da733ec32e77f55e3c7a241a0c45461"
    const revision=existsSync(lock) ? JSON.parse(await readFile(lock,"utf8")).packs["app-leave"]?.treeSha256 : undefined
    const builtIn=project===join(import.meta.dir,"..") && !existsSync(lock)
    const dates:Record<string,string>=builtIn || revision===durationOnlyLeave ? {} : {start_date:"2026-03-02",end_date:"2026-03-04"}
    const fields=page.offers.find(offer=>offer.id==="create-record")?.inputs
    assert.deepEqual(fields?.map(field=>field.key),["reference","name",...Object.keys(dates),"days"])
    assert(fields?.every(field=>field.required))
    assert.deepEqual(fields.filter(field=>field.kind==="date").map(field=>field.key),Object.keys(dates))
    await sam.act("","create-record",{reference:"bad",name:"Sam",...dates,days:"0"},"Choose at least one day","time-off")
    await sam.act("","create-record",{reference:"L-1",name:"Sam",...dates,days:"3"},"","time-off")
    await sam.act("L-1","submit",{},"","time-off")
    const review=workspace(host,"kim")
    const inbox=await loadInbox(review.work,adapters,(await review.profile()).workPin)
    assert.equal(inbox.flatMap(group=>group.rows).filter(row=>row.id==="L-1").length,1)
    await kim.act("L-1","approve",{},"","leave-decisions")
    const before = await sam.me()
    const oldPins = {"x-norn-session":before.sessionPin,"x-norn-revision":before.revision}
    const list = "/api/host/v1/objects/company_leave.Record?orgId=company&environmentId=dev"
    assert.equal((await sam.send(list,{headers:oldPins})).status,200)
    account!.rotate()
    assert.equal((await sam.send(list,{headers:oldPins})).status,409)
    await assert.rejects(studioView(workspace(host,"alex").work,old,"","apps",""),/Account changed/)
    await host.close()
    host=undefined
    host=await start()
    const member=workspace(host,"sam")
    const record=await loadQueue(member.work,adapters,"time-off",(await member.profile()).workPin,"L-1","",0,"all")
    assert.equal(record.detail[0]?.status,"Approved")
    assert.equal(record.detail[0]?.history.length,3)
    const author=workspace(host,"alex")
    const catalog=await studioView(author.work,(await author.profile()).appPin,"","apps","")
    assert.equal(catalog.rows.filter(row=>row.tag==="Pack").length,0)
    assert.equal(catalog.rows.filter(row=>row.tag==="Company object").length,3)
    assert.equal(catalog.rows.filter(row=>row.tag==="App").length,4)
    assert(account!.counts.projected>0)
    assert.equal(account!.counts.session,0)
    return account!.counts
  } finally {
    await host?.close()
    await rm(home,{recursive:true,force:true})
  }
}

if (import.meta.main) {
  await checkStudioPacks(process.argv[2] ?? join(import.meta.dir,".."))
  console.log("Account access, installed project selection, pack setup, publication and durable shared records passed")
}
