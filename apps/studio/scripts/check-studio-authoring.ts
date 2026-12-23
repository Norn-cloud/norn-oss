import { ownedScratch } from "../../../tools/norn-ts/src/owned-process.ts"
import assert from "node:assert/strict"
import { createPublicKey, verify } from "node:crypto"
import { mkdir, readFile, rm } from "node:fs/promises"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { Database } from "bun:sqlite"
import { runOperationsHost } from "./operations-host.ts"
import { adapters, studioIdentity, studioPath } from "../exact/operations.ts"
import { detailLimits } from "../exact/generated-detail.ts"
import { dateLine, trendLine } from "../exact/figure.ts"
import { workReturn } from "../exact/work-session.ts"
import { loadInbox, loadQueue, prepareStep, showProtected, submitStep } from "../exact/work-actions.ts"
import { csvHeader, sampleControl, sampleOrder, sampleReport } from "../exact/receivables-import.ts"
import { importData, transferRecords } from "../exact/work-import.ts"
import type { WorkCatalog, WorkPage } from "../exact/studio-boundary.ts"
import type { Outcome, StudioPanel } from "../exact/studio-view.ts"
import type { Send } from "../exact/work-session.ts"
import { studioView } from "../exact/studio-client.ts"

type Host = Awaited<ReturnType<typeof runOperationsHost>> & { account?: ReturnType<typeof accountService> }
export type StudioGateway = {origin:string; forward:(destination:string,request:Request)=>Promise<Response>}

function accountService(home:string,gateway?:StudioGateway) {
  const origin = gateway?.origin ?? "https://studio.example.com"
  const counts = {profile:0,projected:0,session:0}
  const forward = (destination:string,path:string,init:RequestInit) =>
    gateway ? gateway.forward(destination,new Request(origin+path,init)) : fetch(destination+path,init)
  const sessions = new Map(users.map(user => ["example=" + crypto.randomUUID(),user]))
  const cookie = (id: string) => [...sessions.entries()].find(([,user]) => user.id === id)![0]
  let version = 1
  const rotate = () => { version++ }
  const dispatch = async (request: Request) => {
    assert.equal(request.method,"GET")
    assert.equal(request.headers.has("authorization") || request.headers.has("x-norn-roles"),false)
    const member = sessions.get(request.headers.get("cookie") ?? "")
    if (!member) return new Response(null,{status:401})
    const user = {id:member.id,name:member.name,email:"member@example.org"}
    if (request.url === origin + "/api/me") {
      counts.profile++
      const projected = request.headers.get("x-norn-session-projection") === "1"
      if (projected) counts.projected++
      const sessionBinding = {authMethod:"oauth",revision:version.toString(16).padStart(64,"0")}
      const profile = {user,organization:{id:"company",name:"Test company",role:"owner"},environmentId:"dev",roles:["admin"],
        ...(projected ? {sessionBinding} : {})}
      const ticket = request.headers.get("x-norn-session-candidates")
      if (!ticket) return Response.json(profile)
      assert(projected)
      const [header,body,signature] = ticket.split(".")
      assert(header && body && signature)
      const key = createPublicKey(await readFile(join(home,"issuer.pem")))
      assert(verify("RSA-SHA256", Buffer.from(header+"."+body), key, Buffer.from(signature,"base64url")))
      const claims = JSON.parse(Buffer.from(body,"base64url").toString())
      assert.equal(claims.sub,user.id)
      assert.equal(claims.iss,origin+"/work")
      assert.equal(claims.aud,origin+"/api/me")
      assert.equal(claims.revision,sessionBinding.revision)
      assert.equal(claims.organizationId,profile.organization.id)
      assert.equal(claims.environmentId,profile.environmentId)
      assert(claims.exp > Date.now()/1000 && claims.exp - claims.iat <= 15)
      assert(Array.isArray(claims.subjects) && claims.subjects.length <= 99)
      return Response.json({...profile,activeCandidates:claims.subjects.map((id:string)=>members.includes(id))})
    }
    assert.equal(request.url,origin + "/api/auth/get-session")
    counts.session++
    return Response.json({user,session:{id:"session-" + user.id,userId:user.id,authMethod:"oauth",
      activeOrganizationId:"company",updatedAt:"generation-" + version}})
  }
  return {origin,cookie,dispatch,rotate,forward,counts}
}
const members = ["sam","kim","alex","jo","pat"]
const users = members.map(id => ({id,name:id.toUpperCase(),workspaceRoles:{}}))
const workspaces = [{
  name:"Test company",id:"company",environmentId:"dev",practice:false,sourcePaths:{},
  studio:{members,authors:["alex","jo"],publishers:["alex"],managers:["alex","jo"]},
}]
const travelReason = "A trip request and an expense claim can share a reference but require independent reviews."
const positive = "use_a_positive_amount"
const scope = "?orgId=company&environmentId=dev"
const panelUrl = (app: string,section: string,item: string) => "/api/studio?" + new URLSearchParams({app,section,item})

export async function login(host: Host, id: string) {
  const origin = host.account?.origin ?? host.url
  const headers = {origin,host:new URL(origin).host,"content-type":"application/json","sec-fetch-site":"same-origin"}
  const cookie = host.account ? host.account.cookie(id) :
    (await fetch(host.url + "/api/demo/actors/" + id,{method:"POST",headers,body:"{}"})).headers.get("set-cookie")?.split(";")[0]
  assert(cookie,"Test account unavailable.")
  const send: Send = (path,init) => {
    const options = {...init,headers:{cookie,...headers,...init.headers}}
    return host.account ? host.account.forward(host.url,studioPath(origin,path),options) : fetch(host.url+path,options)
  }
  const me = async () => (await send("/api/me",{})).json() as Promise<{sessionPin:string;revision:string;roles:string[];principal:string;user:{name:string}}>
  const initial = await me()
  if (!host.account) assert((await send("/api/workspaces/company/activate",{method:"POST",headers:{"x-norn-session":initial.sessionPin},body:"{}"})).ok)
  const session = (await me()).sessionPin
  const pin = {"x-norn-session":session}
  const profile = () => studioIdentity(send,origin)
  const get = async (section: string,item = "",app = "expenses") => {
    const response = await send(panelUrl(app,section,item),{headers:pin})
    if (!response.ok) throw Error("Studio " + response.status + " " + await response.text())
    return await response.json() as StudioPanel
  }
  async function submit(panel: StudioPanel, command: string, changes: Record<string,string> = {}, digest = panel.review) {
    for (const key of Object.keys(changes)) assert(panel.fields.some(f => f.key === key),"Missing form field " + key)
    const input = {command,digest,values:panel.fields.map(f => changes[f.key] ?? f.value)}
    const response = await send(panelUrl(panel.app,panel.section,panel.item),{
      method:"POST",headers:pin,body:JSON.stringify({stamp:panel.stamp,input}),
    })
    if (!response.ok) throw Error(["Studio",panel.app,panel.section,panel.item,command,response.status,await response.text()].join(" "))
    const answer = await response.json() as Outcome
    assert(answer.ok,answer.message)
    return answer
  }
  const run = async (section: string,item: string,command: string,fields: Record<string,string> = {},app = "expenses") =>
    submit(await get(section,item,app),command,fields)
  const release = async () => {
    await run("releases","@","review")
    const review = await get("releases","@")
    assert.match(review.review,/^[a-f0-9]{64}$/)
    await assert.rejects(submit(review,"publish",{},"wrong"),/review/i)
    return submit(review,"publish")
  }
  const queue = async (id="",app="expenses",filter="all") => {
    const list = await loadQueue(send,adapters,app,(await profile()).workPin,id,"",0,filter)
    if (!finance.has(app)) for (const item of list.detail) lawfulDetail(app,item)
    return list
  }
  async function act(id: string,key: string,values: Record<string,string> = {},refusal = "",app = "expenses") {
    const {workPin} = await profile()
    const {offers,stamp} = await queue(id,app)
    assert(offers.some(o => o.id === key),"Unavailable " + key + " · " + offers.map(o => o.id).join())
    const input = {value:"",answers:Object.entries(values).map(([key,value]) => ({key,value}))}
    const preview = await prepareStep(send,adapters,app,workPin,id,key,input,stamp)
    if (refusal) {
      assert.equal(preview.status,"refused",preview.message)
      assert(preview.message.includes(refusal),preview.message)
      return ""
    }
    assert.equal(preview.status,"ready",preview.message)
    const answer = await submitStep(send,adapters,app,workPin,id,key,input,preview.proof)
    assert.equal(answer.status,"confirmed",answer.message)
    assert.match(answer.receipt,/^sha256:[0-9a-f]{64}$/)
    return answer.receipt
  }
  return {pin,send,me,profile,get,run,submit,release,queue,act}
}

const finance = new Set(["cash-count","receivables","till-oversight"])

function lawfulDetail(app: string, item: Awaited<ReturnType<typeof loadQueue>>["detail"][number]) {
  const at = `${app} ${item.id}`, layers = item.layers[0]
  assert(layers,at + " opens without the generated detail")
  assert(layers.facts.length > 0 && layers.facts.length <= detailLimits.facts,at + " shows " + layers.facts.length + " facts")
  assert(!layers.steps.length || layers.steps.some(step => step.label === item.status && step.state !== "upcoming"),at + " leaves its status out of the steps")
  const people = [...layers.steps.map(step => step.by),...layers.facts.filter(fact => fact.kind === "person").map(fact => fact.value)]
  assert.deepEqual(people.filter(name => name.includes(":")),[],at + " shows an account id for a person")
}

function lawfulFigures() {
  for (const first of [-2,-1,0,1,2]) for (const last of [-2,-1,0,1,2]) for (const current of ["first","last"]) {
    const data = trendLine({points:[{id:"first",label:"Then",value:first},{id:"last",label:"Now",value:last}],current,show:String})
    const turn = current === "first" ? "" : last > first ? "up" : last < first ? "down" : "same"
    assert.deepEqual([data.turn,data.change,data.since],[turn,turn && turn !== "same" ? String(Math.abs(last - first)) : "",turn && "Then"],"a trend says how far it moved, and since when")
  }
  for (let day = 1; day <= 28; day++) {
    const data = dateLine({now:"2026-12-14T09:00:00Z",locale:"en",focus:"due",dates:[{id:"sent",label:"Sent",at:"2026-11-20"},{id:"due",label:"Due",at:"2026-12-" + String(day).padStart(2,"0")}]})
    assert.deepEqual([data.stops[data.next]?.id,data.days],["due",day - 14],"a date line counts the days to the date it opens on")
  }
}

async function lawfulDrafts(people: Awaited<ReturnType<typeof login>>[], page: string, kind: "workPin" | "appPin") {
  const form = {value:"",answers:[{key:"reason",value:"Kept | as typed"}]}
  const pins = await Promise.all(people.map(async person => (await person.profile())[kind]))
  for (const [writer,own] of people.entries()) {
    const {saved} = await workReturn(own.send,pins[writer]!,"",page,"E-1","edit",form)
    assert(saved && !saved.includes("|"),"a kept draft can be stored")
    for (const [reader,other] of people.entries()) for (const id of ["E-1","E-2"])
      assert.deepEqual((await workReturn(other.send,pins[reader]!,saved,page,id,"",form)).answers,reader === writer && id === "E-1" ? form.answers : [],"a draft returns only to its writer, on its record")
  }
}

async function lawfulAreas(client: Awaited<ReturnType<typeof login>>) {
  const me = await (await client.send("/api/me",{})).json() as {sessionPin:string;revision:string;sourceModules?:string[];operationPages:WorkPage[]}
  const pages = me.operationPages, areas = new Set([...me.sourceModules ?? [],...pages.map(page => page.source.split(".")[0])])
  const response = await client.send("/api/work/model",{headers:{"x-norn-session":me.sessionPin,"x-norn-revision":me.revision}})
  if (!response.ok) return assert(!pages.length,"a person with pages gets their model")
  const model: {objects:{type:string;fields:{marking:string;revealable:boolean}[]}[];actions:{id:string;bindings:{objectType:string}[]}[];domains:{id:string}[]} = await response.json()
  const bound = new Set(model.actions.flatMap(action => action.bindings.map(binding => binding.objectType)))
  const own = (id: string) => areas.has(id.split(".")[0]!)
  assert(model.actions.every(action => own(action.id)) && model.domains.every(domain => own(domain.id)) && model.objects.every(object => own(object.type) || bound.has(object.type)),"a person's model covers their own pages")
  assert(model.objects.every(object => !own(object.type) || me.sourceModules?.includes(object.type.split(".")[0]!) || object.fields.every(field => !field.marking || field.revealable)),"a page made in Studio names only the fields its reader can open")
}

async function openEveryPage(client: Awaited<ReturnType<typeof login>>) {
  const contract = await readFile(join(import.meta.dir,"../exact/designer.contract"),"utf8")
  const shape = /^shape StudioPanel\n((?: {2}\w+: .+\n)+)/m.exec(contract)?.[1]
  assert(shape,"Missing StudioPanel shape")
  const needed = [...shape.matchAll(/^ {2}(\w+):/gm)].map(match=>match[1]!).filter(key=>key !== "stateTone")
  const {appPin} = await client.profile()
  const {tools} = await studioView(client.send,appPin,"expenses","page","")
  for (const {id} of tools) {
    const panel: Record<string,unknown> = await studioView(client.send,appPin,"expenses",id,"")
    assert.deepEqual(needed.filter(key=>panel[key] === undefined),[],id+" is missing fields the screen needs")
  }
}

async function compareAccess(host: Host, manager: Awaited<ReturnType<typeof login>>) {
  const counts = {allowed:0,refused:0}
  for (const id of members) {
    const client = await login(host,id)
    const headers = {...client.pin,"x-norn-revision":(await client.me()).revision,"content-type":"application/json"}
    const person = (await manager.get("access","person:"+id)).access?.[0]?.person[0]
    assert(person,"Missing access page for "+id)
    for (const object of person.objects) for (const action of object.actions) {
      if (!action.read && !/^[a-z0-9_]+\.[a-z0-9_]+$/.test(action.id)) continue
      const type = object.id === "treasury" ? "treasury.CashAccount" : object.id + ".Record"
      const response = action.read ? await client.send("/api/host/v1/objects/" + type + scope,{headers}) :
        await client.send("/api/host/v2/actions/" + action.id + "/preflight" + scope,{method:"POST",headers,
          body:JSON.stringify({ids:{record:"none",event:"none"},input:{},idempotencyKey:"access-" + id + "-" + action.id})})
      const answer = await response.text()
      assert(response.status < 500 && response.status !== 409,answer)
      const refused = response.status === 403 || /"code":"(?:action\.permission_denied|authz\.)/.test(answer)
      assert.equal(action.allowed,!refused,[id,action.id,response.status,answer].join(" "))
      counts[refused ? "refused" : "allowed"]++
    }
  }
  assert(counts.allowed > 0 && counts.refused > 0)
}

async function setup(host: Host) {
  const alex = await login(host,"alex")
  const sam = await login(host,"sam")
  const jo = await login(host,"jo")
  const first = await alex.get("apps","+records")
  assert.equal(first.apps.length,0)
  assert.deepEqual(first.starters?.map(step=>step.id),["approval/create","approval/submit","approval/approve","simple/create"])
  assert.equal(first.fields.find(field=>field.key==="workflow")?.value,"approval")
  assert((await alex.profile()).designer)
  assert.equal((await sam.profile()).designer,false)
  await assert.rejects(sam.get("apps"),/403/)
  assert.equal((await alex.send("/api/studio",{method:"POST",headers:alex.pin,body:"{}"})).status,422)
  await alex.submit(first,"create",{title:"Expenses"})
  await assert.rejects(alex.submit(first,"create",{title:"Stale"}),/access changed/)
  assert.equal((await jo.get("apps")).apps.length,0)
  await jo.run("apps","+records","create",{title:"Expenses"})
  await jo.run("apps","+records","create",{title:"Travel"})
  await assert.rejects(jo.run("test","sam","test"),/review the available actions/)
  await jo.run("access","person:sam","change",{duty:"company_expenses_editor"})
  await assert.rejects(jo.run("test","sam","test"),/NORN-STRUCTURAL-DUPLICATE.*company_expenses\.Record.*company_travel\.Record/)
  await jo.run("releases","@","discard",{discard:"confirm"})
  await jo.run("apps","+records","create",{title:"Private",workflow:"simple",firstField:"Supplier"})
  const simple=await jo.get("page","@","private")
  assert.equal(simple.layouts[0]?.initial,"active")
  assert.equal(simple.layouts[0]?.fields[0]?.label,"Supplier")
  assert.deepEqual(simple.layouts[0]?.steps,[])
  assert.deepEqual((await jo.get("access","","private")).access?.[0]?.columns.map(role=>role.id),["company_private_editor"])
  await assert.rejects(jo.run("releases","@","publish"),/review/)
  await alex.run("model","+","save",{label:"Amount",kind:"int"})
  await alex.run("page","@","save",{size:"8",summaryField:"amount",accent:"violet"})
  const page = await alex.get("page","@")
  assert.equal(page.layouts.length,1)
  assert.equal(page.layouts[0]?.rows[0]?.amountLabel,"Amount")
  assert.equal(page.layouts[0]?.size,8)
  assert.equal(page.layouts[0]?.accent,"violet")
  assert.equal(page.layouts[0]?.ghost,"")
  assert(page.rows.some(row => row.label === "Submit for review"))
  await alex.run("rules","","add",{"edit.row":"all","edit.label":"Use a positive amount","edit.column":"amount","edit.operator":"le","edit.value":"0"})
  const savedRule = await alex.get("rules",positive)
  const unassigned = await alex.submit(savedRule,"try",{"try.action":"create","try.value.name":"Test only","try.value.amount":"5","try.who.create":"sam"})
  assert.equal(unassigned.stopped,"permission_denied")
  assert.equal((await alex.get("rules",positive)).stamp,savedRule.stamp)
  await alex.run("views","+","save",{key:"large",label:"High value",stage:"",condition1_field:"amount",condition1_operator:"gt",condition1_value:"100"})
  await alex.run("vocabulary","record","save",{en:"the expense",fr:"la dépense",es:"el gasto",ar:"المصروف"})
  assert.equal((await alex.get("rules",positive)).vocabulary[0]?.ar,"المصروف")
  const link = "path/pending"
  const pendingLink = await alex.get("workflow",link)
  assert.equal(pendingLink.fields.find(f => f.key === "from")?.value,"pending")
  assert(pendingLink.path?.cards.some(card => card.id === link && card.form === "open"))
  assert((await alex.get("workflow","path/missing")).path?.cards.every(card => card.form !== "open" || card.icon === "plus"))
  await assert.rejects(alex.run("workflow",link,"save",{label:"Return",to:""}),/Choose where the record goes/)
  assert.equal((await alex.get("workflow")).stamp,pendingLink.stamp)
  await alex.run("workflow",link,"save",{label:"Return",key:"return_draft",to:"Draft",role:"reviewer",independent:"yes"})
  await alex.run("workflow","path/approved","save",{label:"Reopen",key:"reopen",to:"draft",role:"reviewer",task:"no"})
  assert.equal((await alex.get("workflow","reopen")).fields.find(f=>f.key==="task")?.value,"no")
  await alex.run("data","field/name","save",{column:"memo",transform:"trim"})
  await alex.run("data","+","save",{label:"Normalize",operation:"upper",field:"name"})
  const csv = "reference,memo,amount\nE-01, train ,120\nE-02,negative,-30"
  const sample = await alex.run("data","?","check",{csv})
  assert.equal(sample.samples[0]?.source.fields.find(field => field.id === "name")?.quote," train ")
  assert.equal(sample.samples[0]?.steps[0]?.value,"train → TRAIN")
  assert.equal(sample.samples[0]?.source.fields.find(field => field.id === "amount")?.dataType,"Number")
  const missingColumn = await alex.run("data","?","check",{csv:"reference,memo\nE-01, train "})
  assert.deepEqual(missingColumn.samples[0]?.source.missing.map(field => field.id),["amount"])
  assert(!missingColumn.samples[0]?.source.fields.some(field => field.id === "amount"))
  assert.match(missingColumn.samples[0]?.error ?? "",/Missing CSV column/)
  assert.equal((await alex.get("data","?")).samples,undefined)
  const rows = csv+"\nE-03, Plane ,151\nE-04, Malformed ,none"
  await alex.run("data","?","save-sample",{csv:rows})
  const onlyLarge={when1_field:"amount",when1_operator:"gt",when1_value:"135"}
  const ruleTest=await alex.run("data","step/normalize","run",onlyLarge)
  assert.match(ruleTest.message,/1 ran · 2 skipped · 1 held/)
  assert.match(ruleTest.lines[2]!,/Plane → PLANE/)
  assert.equal((await alex.run("data","?","check",{csv})).samples[0]?.steps[0]?.value,"train → TRAIN")
  await alex.run("data","step/normalize","save",onlyLarge)
  const guarded=await alex.get("data","step/normalize")
  assert.equal(guarded.fields.find(field=>field.key==="when1_value")?.value,"135")
  const shown=guarded.path!.cards.find(card=>card.id==="step/normalize")!
  assert(["Only if","Skipped rows","Held rows"].every(label=>shown.facts.some(fact=>fact.label===label)),"a conditional step shows its condition and what happened to the sample")
  const normalized=await alex.run("data","?","check",{csv:rows})
  assert.match(normalized.samples[0]?.steps[0]?.value??"",/Skipped/)
  assert.equal(normalized.samples[2]?.steps.length,1)
  assert.equal(normalized.samples[2]?.steps[0]?.value,"Plane → PLANE")
  assert.equal(normalized.samples[3]?.steps[0]?.tone,"rose")
  await alex.run("blocks","+","save",{label:"Approved spend",kind:"total",stage:"approved",field:"amount"})
  for (const [kind,roles,title] of [
    ["records",["editor","reviewer"],"Expenses"],
    ["receivables",["collector","reviewer"],"Receivables"],
    ["cash-count",["cashier","supervisor"],"Cash count"],
  ] as const) {
    if (kind !== "records") await alex.run("apps","+" + kind,"create",{title})
    const app = kind === "records" ? "expenses" : kind
    const duties=roles.map(role=>kind==="records" ? "company_expenses_"+role : role)
    assert.equal((await alex.get("access","people",app)).access?.[0]?.people.length,members.length)
    await alex.run("access","person:sam","change",{duty:duties[0]!},app)
    await alex.run("access","person:kim","change",{duty:duties[1]!},app)
    const given = await alex.get("access","person:kim",app)
    assert.equal(given.item,"person:kim")
    assert.equal(given.access?.[0]?.person[0]?.roles.find(role=>role.id===duties[1])?.direct,true)
    assert((await alex.get("access","people",app)).access?.[0]?.changes.some(change=>change.id==="kim" && change.gains.length>0))
  }
  await alex.run("surfaces","+","save",{
    id:"expense-review",title:"Expense review",space:"Finance review",accent:"violet",icon:"checkmark",size:"8",
    role:"reviewer",view:"large",titleField:"name",summaryField:"amount",
  })
  const shared = await alex.get("surfaces","expense-review")
  assert.equal(shared.heading,"Edit shared page")
  const starter = await alex.get("data","?","receivables")
  const starterCsv = starter.fields.find(field => field.key === "csv")!.value
  const starterPreview = await alex.submit(starter,"check",{})
  assert.equal(starterPreview.samples[0]?.source.fields.find(field => field.id === "amount")?.dataType,"Money")
  const starterImport = await alex.run("data","?","run",{csv:starterCsv,testAs:"sam"},"receivables")
  assert.match(starterImport.message,/1 accepted · 0 held/)
  const orders = [csvHeader,sampleOrder,sampleReport,sampleControl].join("\n")
  const orderLimit = {key:"order_limit",label:"Request a larger order limit",on:"open_receivable",operator:"le",value:"1200.00"}
  const floatLimit = {key:"float_limit",label:"Use a float of 500 or less",on:"open_shift",operator:"le",value:"500.00"}
  await alex.run("rules","+","save",orderLimit,"receivables")
  await alex.run("rules","+","save",floatLimit,"cash-count")
  const savedLimit = await alex.get("rules","order_limit","receivables")
  const checkedLimit = await alex.submit(savedLimit,"check")
  assert.match(checkedLimit.lines[0]!,/^Allowed ·/)
  assert.match(checkedLimit.lines[1]!,/^Refused · .*Request a larger order limit/)
  assert.equal((await alex.get("rules","order_limit","receivables")).stamp,savedLimit.stamp)
  await assert.rejects(alex.run("rules","+","save",{...floatLimit,key:"impossible",operator:"gt"},"cash-count"),/no possible amount/)
  const testOrders = await alex.run("data","?","run",{csv:orders,testAs:"sam"},"receivables")
  assert.match(testOrders.message,/1 accepted · 2 held/)
  assert.match(testOrders.lines.join(),/Request a larger order limit/)
  await assert.rejects(alex.run("access","person:sam","change",{duty:"supervisor"},"cash-count"),/different people/)
  assert.equal((await alex.get("apps")).apps.length,3)
  await alex.run("groups","+","save",{key:"backups",label:"Relief reviewers"})
  await alex.run("groups","backups","add-member",{member:"pat"})
  await alex.run("groups","backups","add-duty",{duty:"company_expenses_reviewer"})
  await assert.rejects(alex.run("groups","backups","remove"),/Choose a group source/)
  const inherited = (await alex.get("access","person:pat")).access?.[0]?.person[0]?.roles.find(role=>role.id==="company_expenses_reviewer")
  assert.deepEqual(inherited?.groups,[{id:"backups",label:"Relief reviewers"}])
  const order = (await alex.get("access","person:pat")).access![0]!.person[0]!.roles.map(role=>role.direct || role.groups.length>0)
  assert.deepEqual(order,[...order].sort((a,b)=>Number(b)-Number(a)),"roles the person has come first")
  assert.equal(inherited?.direct,false)
  const rules = await alex.get("rules")
  const attempt = {"try.action":"approve","try.who.create":"sam","try.who.submit":"sam","try.who.approve":"pat","try.value.name":"Test only","try.value.amount":"12"}
  assert.equal((await alex.submit(rules,"try",attempt)).outcome,"allowed")
  const missing = await alex.submit(rules,"try",{...attempt,"try.who.approve":"sam"})
  assert.equal(missing.outcome,"refused")
  assert.equal(missing.stopped,"permission_denied")
  const stopped = await alex.submit(rules,"try",{...attempt,"try.value.amount":"0"})
  assert.equal(stopped.outcome,"refused")
  assert.equal(stopped.stopped,positive)
  assert.equal(stopped.observed,"create")
  assert.equal((await alex.submit(rules,"try",{...attempt,"try.action":"edit","try.who.edit":"sam"})).outcome,"allowed")
  assert.equal((await alex.get("rules")).stamp,rules.stamp)
  assert.equal((await alex.profile()).testing,"")
  const keep = async (values: Record<string,string>) => {
    const known = (await alex.get("scenarios","saved")).rows.map(row=>row.id)
    await alex.run("rules","","keep",values)
    const added = (await alex.get("scenarios","saved")).rows.filter(row=>row.id.startsWith("case/") && !known.includes(row.id))
    assert.equal(added.length,1)
    return {item:added[0]!.id}
  }
  const captured = await keep({...attempt,"try.who.approve":"kim","try.value.amount":"9"})
  assert.match(captured.item,/^case\/[a-f0-9]{20}$/)
  await alex.run("scenarios",captured.item,"rename",{label:"Approve nine"})
  assert.equal((await alex.run("scenarios",captured.item,"run")).outcome,"matched")
  const refusalCase = await keep({"try.action":"create","try.who.create":"sam","try.value.name":"Test only","try.value.amount":"-1"})
  assert.equal((await alex.run("scenarios",refusalCase.item,"run")).outcome,"matched")
  assert.equal((await alex.get("scenarios","saved")).rows.find(row=>row.id===refusalCase.item)?.detail,"Refused · Use a positive amount")
  const both = await alex.run("scenarios","saved","run")
  assert.equal(both.outcome,"matched")
  assert.match(both.message,/2 of 2/)
  assert(both.checks.some(check=>check.label==="Approve nine" && check.tag==="Matched"))
  const table = await alex.get("rules")
  const kept = table.sheet?.saved.find(item=>item.id===captured.item)
  assert(kept)
  const loaded = Object.fromEntries(table.fields.map((field,i)=>[field.key,kept.values[i]!]))
  assert.equal(loaded["try.value.amount"],"9")
  assert.equal(loaded["try.who.approve"],"kim")
  assert.equal((await alex.submit(table,"try",loaded)).outcome,"allowed")
  const probe = await alex.run("data","?","run",{csv,testAs:"sam"})
  assert.match(probe.message,/1 accepted · 1 held/)
  assert.deepEqual(probe.checks.map(check=>check.tag).sort(),["Accepted","Held"])
  assert.match(probe.checks.find(c=>c.tag==="Accepted")!.detail,/Test receipt/)
  assert.match(probe.checks.find(c=>c.tag==="Held")!.detail,/Use a positive amount/)
  assert.match(probe.lines.join(),/Use a positive amount/)
  assert.doesNotMatch(probe.lines.join(),/company_expenses\./)
  const denied = await alex.run("data","?","run",{csv,testAs:"kim"})
  assert.match(denied.message,/0 accepted · 2 held/)
  assert.deepEqual(denied.checks.map(check=>check.tag),["Held","Held"])
  assert.equal((await alex.profile()).testing,"")
  assert.equal((await sam.profile()).workApps.length,0)
  await alex.run("scenarios","@","generate")
  const scenario = await alex.run("scenarios","@","run")
  assert(scenario.lines.some(line => line.includes("Approve · KIM · Allowed")),scenario.lines.join())
  await alex.run("scenarios","+create","save",{user:"kim",expect:"denied",in_name:"Denied",in_amount:"12"})
  assert((await alex.run("scenarios","@","run")).lines.at(-1)?.includes("Permission denied"))
  const design=(await alex.get("transfer","export")).fields.find(f=>f.key==="exportText")!.value
  for (const privateKey of ["scenario","examples","sampleCsv","surfaces","assignments","expense-review","Approve nine","Test only"]) assert(!design.includes(privateKey))
  const travel={title:"Travel",id:"travel",space:"Finance",importText:design}
  const copy={...travel,separateFrom:"company_expenses",separationReason:travelReason}
  const unrelated=(await jo.get("transfer","export","private")).fields.find(field=>field.key==="exportText")!.value
  await assert.rejects(alex.run("transfer","import","import",{...copy,importText:unrelated}),/record type that matches/)
  await alex.run("transfer","import","run",{...travel,importText:unrelated})
  await assert.rejects(alex.run("transfer","import","import",travel),/matches Expenses/)
  await assert.rejects(alex.run("transfer","import","import",{...copy,separationReason:""}),/Explain why/)
  await assert.rejects(alex.run("transfer","import","import",{...copy,importText:"{}"}),/app file envelope is invalid/)
  const transferPreview=await alex.run("transfer","import","run",copy)
  assert(transferPreview.lines.some(line=>line.includes("Unassigned roles")))
  assert(transferPreview.lines.includes("company_travel.Record stays separate from company_expenses.Record · "+copy.separationReason))
  assert.equal((await alex.get("apps")).apps.length,3)
  await alex.run("transfer","import","import",copy)
  await assert.rejects(alex.run("transfer","import","import",{...copy,title:"Other",id:"other"}),/also matches Travel/)
  const reexport=(await alex.get("transfer","export","travel")).fields.find(field=>field.key==="exportText")!.value
  assert(!reexport.includes(travelReason) && !reexport.includes("company_expenses"))
  assert((await alex.get("access","","travel")).access?.[0]?.columns.filter(role=>role.id.startsWith("company_travel_")).every(role=>role.people===0))
  await alex.run("access","person:sam","change",{duty:"company_travel_editor"},"travel")
  await alex.run("access","person:kim","change",{duty:"company_travel_reviewer"},"travel")
  await alex.run("access","person:jo","change",{duty:"company_travel_editor"},"travel")
  await alex.run("feeds","expenses","save",{view:"large",column0:"name",column1:"amount",inbox:"yes"},"travel")
  await alex.run("apps","object/company_expenses","create",{title:"Small expenses",id:"small",space:"Team"})
  await alex.run("views","+","save",{key:"large",label:"Under 100",stage:"",condition1_field:"amount",condition1_operator:"lt",condition1_value:"100"},"small")
  await alex.run("apps","object/company_travel","create",{title:"Local travel",id:"local",space:"Team"})
  await alex.run("feeds","small","save",{view:"large",column0:"name",column1:"amount",inbox:"yes"},"local")
  await alex.run("test","sam","test")
  assert.equal((await alex.profile()).testing,"SAM")
  assert.equal((await sam.profile()).workApps.length,0)
  await alex.act("","create-record",{reference:"F-1",name:"Ready",amount:"150"},"","expenses")
  await alex.act("","create-record",{reference:"F-2",name:"Below view",amount:"50"},"","expenses")
  const feedPin = (await alex.profile()).workPin
  const task = async (pin:string) => (await loadInbox(alex.send,adapters,pin)).find(group => group.id === "travel")
  const incoming = await task(feedPin)
  assert.equal(incoming?.incoming,1)
  assert.equal(incoming?.sourceTitle,"Expenses · High value")
  const localTask=(await loadInbox(alex.send,adapters,feedPin)).find(group=>group.id==="local")
  assert.equal(localTask?.incoming,1)
  assert.equal(localTask?.sourceTitle,"Small expenses · Under 100")
  const handoff = (approval="") => transferRecords(alex.send,adapters,"travel",feedPin,approval,true)
  const incomingFeed = await handoff()
  assert.equal(incomingFeed.rows.length,1)
  assert.equal(incomingFeed.rows[0]?.label,"F-1")
  assert.equal(incomingFeed.ready,1,JSON.stringify(incomingFeed))
  const firstFeed = await transferRecords(alex.send,adapters,"travel",feedPin,"")
  assert.notEqual(firstFeed.proof,incomingFeed.proof)
  assert.equal((await handoff(firstFeed.proof)).created,0)
  assert.equal(firstFeed.rows.length,1,JSON.stringify(firstFeed))
  assert.equal(firstFeed.ready,1,JSON.stringify(firstFeed))
  await alex.act("F-1","edit-record",{name:"Ready",amount:"151"},"","expenses")
  const changedTask = await handoff(incomingFeed.proof)
  assert.equal(changedTask.created,0)
  assert.match(changedTask.message,/review|changed/i)
  const changedFeed = await transferRecords(alex.send,adapters,"travel",feedPin,firstFeed.proof)
  assert.equal(changedFeed.ready,0,JSON.stringify(changedFeed))
  assert.match(changedFeed.message,/review|changed/i)
  assert.equal((await alex.queue("F-1","travel")).all,0)
  const guardedFeed = await transferRecords(alex.send,adapters,"travel",feedPin,"")
  assert.equal(guardedFeed.ready,1,JSON.stringify(guardedFeed))
  let staleStatus = 0
  const staleSourceSend:Send = async (path,init) => {
    if (path.includes("/v2/actions/company_travel.create") && !path.includes("/preflight") && init.method === "POST") {
      const response = await alex.send(path,{...init,headers:{...init.headers,"x-norn-source-version":"1"}})
      staleStatus = response.status
      return response
    }
    return alex.send(path,init)
  }
  const staleFeed = await transferRecords(staleSourceSend,adapters,"travel",feedPin,guardedFeed.proof)
  assert.equal(staleStatus,412,JSON.stringify(staleFeed))
  assert.equal(staleFeed.ready,0,JSON.stringify(staleFeed))
  assert.equal(staleFeed.rows[0]?.status,"Held",JSON.stringify(staleFeed))
  assert.match(staleFeed.rows[0]?.reason ?? "",/source record changed/i)
  assert.equal((await alex.queue("F-1","travel")).all,0)
  const currentFeed = await transferRecords(alex.send,adapters,"travel",feedPin,"")
  assert.equal(currentFeed.ready,1,JSON.stringify(currentFeed))
  const reviewed = await handoff()
  const recordedFeed = await handoff(reviewed.proof)
  assert.equal((await task(feedPin))?.incoming,0)
  assert.equal((await handoff()).rows.length,0)
  assert.equal((await handoff(reviewed.proof)).created,0)
  assert.equal(recordedFeed.created,1,JSON.stringify(recordedFeed))
  const localFeed=await transferRecords(alex.send,adapters,"local",feedPin,"",true)
  assert.deepEqual(localFeed.rows.map(row=>row.label),["F-2"])
  assert.equal((await transferRecords(alex.send,adapters,"local",feedPin,localFeed.proof,true)).created,1)
  assert.equal((await alex.queue("F-2","travel")).detail[0]?.title,"Below view")
  assert.equal((await alex.queue("F-1","travel")).detail[0]?.title,"READY")
  const repeatedFeed = await transferRecords(alex.send,adapters,"travel",feedPin,"")
  assert.equal(repeatedFeed.ready,0,JSON.stringify(repeatedFeed))
  assert.equal(repeatedFeed.rows[0]?.status,"Unchanged",JSON.stringify(repeatedFeed))
  await alex.act("F-1","edit-record",{name:"Ready",amount:"152"},"","expenses")
  assert.equal((await task(feedPin))?.incoming,0)
  const conflictedFeed = await transferRecords(alex.send,adapters,"travel",feedPin,"")
  assert.equal(conflictedFeed.ready,0,JSON.stringify(conflictedFeed))
  assert.equal(conflictedFeed.rows[0]?.status,"Held",JSON.stringify(conflictedFeed))
  assert.match(conflictedFeed.rows[0]?.reason ?? "",/different values|conflict|changed/i)
  await alex.act("F-1","edit-record",{name:"Ready",amount:"52"},"","expenses")
  const excluded = await transferRecords(alex.send,adapters,"travel",feedPin,"")
  assert.equal(excluded.rows.length,0)
  assert.equal((await alex.queue("F-1","travel")).detail[0]?.title,"READY")
  const copied = await alex.act("","create-record",{reference:"T-1",name:"Separate",amount:"30"},"","travel")
  assert.equal((await alex.queue()).all,2)
  assert.equal((await alex.queue("T-1","travel")).detail[0]?.title,"Separate")
  const original = await alex.act("","create-record",{reference:"T-1",name:"Test",amount:"250"})
  assert.notEqual(copied,original)
  assert.equal((await alex.queue("T-1","travel")).detail[0]?.title,"Separate")
  await alex.act("T-1","submit")
  await alex.run("test","kim","switch")
  assert.equal((await alex.profile()).testing,"KIM")
  const kimTask = await task((await alex.profile()).workPin)
  assert.equal(kimTask?.incoming,0)
  assert.equal(kimTask?.sourceTitle,"")
  const kimFeed = await transferRecords(alex.send,adapters,"travel",(await alex.profile()).workPin,"")
  assert.equal(kimFeed.ready,0,JSON.stringify(kimFeed))
  assert(kimFeed.rows.every(row=>row.status !== "Ready"),JSON.stringify(kimFeed))
  await alex.act("T-1","approve")
  assert.equal((await alex.queue()).blocks[0]?.value,"250")
  assert.equal((await alex.queue("","expenses","view:large")).count,1)
  await assert.rejects(alex.run("test","jo","switch"),/review the available actions/)
  await alex.run("test","jo","switch",{},"travel")
  const joTask = await task((await alex.profile()).workPin)
  assert.equal(joTask?.incoming,0)
  assert.equal(joTask?.sourceTitle,"")
  const joFeed = await transferRecords(alex.send,adapters,"travel",(await alex.profile()).workPin,"")
  assert.equal(joFeed.ready,0,JSON.stringify(joFeed))
  await assert.rejects(alex.queue("T-1","expenses"),/Application unavailable/)
  await alex.run("test","pat","switch")
  assert.equal((await alex.profile()).testing,"PAT")
  assert.equal(await task((await alex.profile()).workPin),undefined)
  const patFeed = await transferRecords(alex.send,adapters,"travel",(await alex.profile()).workPin,"")
  assert.equal(patFeed.ready,0,JSON.stringify(patFeed))
  assert(patFeed.rows.every(row=>row.status !== "Ready"),JSON.stringify(patFeed))
  await assert.rejects(alex.queue("T-1","travel"),/Application unavailable/)
  await alex.run("test","kim","stop")
  await alex.run("apps","local","remove")
  await alex.run("apps","small","remove")
  await alex.run("apps","travel","remove")
  assert.equal((await alex.profile()).testing,"")
  await alex.release()
  assert.equal((await alex.profile()).workApps.length,0)
  assert.equal((await sam.profile()).workApps.length,3)
  assert.equal((await sam.profile()).workHome,"@inbox")
  assert.deepEqual(Object.keys((await sam.profile()).workApps[0]!).sort(),["accent","id","initialFilter","space","title","view"])
  const samMe = await (await sam.send("/api/me",{})).json() as {workCatalog:WorkCatalog;operationPages:WorkPage[]}
  assert(!JSON.stringify(samMe).includes("Approve nine"))
  assert(!JSON.stringify(samMe).includes("Test only"))
  assert(!Object.hasOwn(samMe,"designs"))
  assert(samMe.workCatalog.apps.every(app=>!Object.hasOwn(app,"model") && !Object.hasOwn(app,"bindings")))
  assert.equal(samMe.workCatalog.apps.find(app=>app.id==="expenses")?.surfaces?.length,0,"the expense review page is absent without its role")
  assert(!samMe.operationPages.some(page=>page.id==="expense-review"),"an unassigned person cannot use the page through the host")
  await assert.rejects(loadQueue(sam.send,adapters,"expense-review",(await sam.profile()).workPin,"","",0,"all"),/Application unavailable/)
  assert.equal((await sam.queue()).all,0)
  assert((await jo.get("apps")).stale)
  const outdated = await jo.get("releases","@")
  assert(outdated.controls.some(c => c.id === "rebase"),outdated.notes.join())
  assert(!outdated.controls.some(c => c.id === "review"))
  await jo.submit(outdated,"rebase")
  await assert.rejects(jo.submit(outdated,"discard",{discard:"confirm"}),/access changed/)
  const rebased = await jo.get("apps")
  assert(!rebased.stale && rebased.saved)
  assert.equal(rebased.apps.length,4)
  assert(rebased.apps.some(a => a.label === "Private"))
  assert.equal((await alex.get("apps")).apps.length,3)
  await jo.run("releases","@","discard",{discard:"confirm"})
  assert.equal((await jo.get("apps")).apps.length,3)
  const kim = await login(host,"kim")
  const kimMe = await (await kim.send("/api/me",{})).json() as {workCatalog:WorkCatalog;operationPages:WorkPage[]}
  assert.deepEqual(kimMe.workCatalog.apps.find(app=>app.id==="expenses")?.surfaces?.map(page=>page.id),["expense-review"])
  assert.equal(kimMe.operationPages.find(page=>page.id==="expense-review")?.title,"Expense review")
  assert.deepEqual((await kim.profile()).workApps.filter(page=>page.id==="expense-review").map(page=>page.initialFilter),["view:large"])
  const pat = await login(host,"pat")
  assert((await pat.me()).roles.includes("company_expenses_reviewer"))
  lawfulFigures()
  await lawfulDrafts([sam,kim],"expenses","workPin")
  await lawfulDrafts([sam,kim],"@studio","appPin")
  for (const person of [alex,sam,jo,kim,pat]) await lawfulAreas(person)
  await compareAccess(host,alex)
  await openEveryPage(alex)
  const ownerHeaders = {...alex.pin,"x-norn-revision":(await alex.me()).revision}
  assert.equal((await alex.send("/api/host/v1/objects/company_expenses.Record" + scope,{headers:ownerHeaders})).status,403)
  assert.equal((await alex.send("/api/host/v1/objects/treasury.CashAccount/main-till/reveal" + scope,{
    method:"POST",headers:{...ownerHeaders,"if-match":'"1"'},body:"{}"})).status,403)
  const pin = (await sam.profile()).workPin
  const checkOrders = async () => importData(sam.send,adapters,"receivables",(await sam.profile()).workPin,orders,false,"")
  const heldOrders = await checkOrders()
  assert.deepEqual(heldOrders.rows.map(row => row.status),["Held","Held","Ready"])
  assert.match(heldOrders.rows[0]!.reason,/Request a larger order limit/)
  assert.match(heldOrders.rows[1]!.reason,/held order/)
  const till = await kim.queue("","cash-count")
  const reviewer = (await kim.profile()).workPin
  const member = await sam.me()
  const candidates = till.offers.find(offer=>offer.id==="register-till")?.choices.items
  assert(candidates && candidates.length === 1)
  assert.equal(candidates[0]!.title,member.user.name)
  assert.equal(candidates[0]!.id,member.principal)
  const setup = ["cash-count",reviewer,"","register-till",candidates[0]!.id] as const
  const opening = await prepareStep(kim.send,adapters,...setup,till.stamp)
  assert.equal(opening.status,"ready",opening.message)
  assert.equal((await submitStep(kim.send,adapters,...setup,opening.proof)).status,"confirmed")
  const registered = await kim.queue("main-till","cash-count")
  const open = (value:string) => prepareStep(kim.send,adapters,"cash-count",reviewer,"main-till","open-shift",value,registered.stamp)
  const above = await open("500.01")
  assert.equal(above.status,"refused",above.message)
  assert.match(above.message,/Use a float of 500 or less/)
  const atLimit = await open("500.00")
  assert.equal(atLimit.status,"ready")
  assert.equal((await submitStep(kim.send,adapters,"cash-count",reviewer,"main-till","open-shift","500.00",atLimit.proof)).status,"confirmed")
  const count = ["cash-count",pin,"main-till","submit-count","502.25"] as const
  const blind = await sam.queue("main-till","cash-count")
  assert.equal(blind.detail[0]?.amount,"")
  const observed = await prepareStep(sam.send,adapters,...count,blind.stamp)
  assert.equal((await submitStep(sam.send,adapters,...count,observed.proof)).status,"confirmed")
  const cashierInbox = await loadInbox(sam.send,adapters,pin)
  assert.equal(cashierInbox.find(item => item.id === "cash-count")?.waiting,0)
  const counted = await kim.queue("main-till","cash-count")
  const disclosed = await showProtected(kim.send,adapters,"cash-count",reviewer,"main-till","reveal-0",counted.stamp)
  assert.equal(disclosed.status,"confirmed")
  const inspected = await kim.queue("main-till","cash-count")
  assert.equal(inspected.detail[0]?.amount,"$500.00")
  assert.equal(inspected.rows.find(row => row.id === "main-till")?.amount,"")
  assert(!JSON.stringify(inspected.rows).includes("500.00"))
  assert(inspected.detail[0]?.progress.some(stage => stage.state === "current"))
  assert.equal((await kim.queue("","cash-count")).rows[0]?.amount,"")
  const reviewerInbox = (await loadInbox(kim.send,adapters,reviewer)).find(item => item.id === "cash-count")
  assert.equal(reviewerInbox?.waiting,1)
  assert.equal(reviewerInbox?.rows[0]?.amount,"")
  const preview = await importData(sam.send,adapters,"expenses",pin,csv,false,"")
  assert.equal(preview.ready,1,JSON.stringify(preview))
  assert.equal(preview.rows[1]?.status,"Held")
  assert.equal(preview.rows[0]?.detail,"Name · train\nAmount · 120")
  assert.equal((await importData(sam.send,adapters,"expenses",pin,csv,false,preview.proof)).created,1)
  assert.equal((await importData(sam.send,adapters,"expenses",pin,csv,false,"")).ready,0)
  assert.equal((await sam.queue("E-01")).detail[0]?.title,"train","A skipped transformation must not change the stored value")
  await sam.act("","create-record",{reference:"E-3",name:"Bus",amount:"0"},"Use a positive amount")
  const receipt = await sam.act("","create-record",{reference:"E-3",name:"Bus",amount:"34"})
  assert.equal((await loadInbox(sam.send,adapters,pin)).find(group => group.id === "expenses")?.rows.find(row=>row.id === "E-3")?.next,"Submit for review")
  await sam.act("E-3","edit-record",{name:"Coach",amount:"35"})
  await sam.act("E-3","submit")
  assert(!(await sam.queue("E-3")).offers.some(o => o.id === "approve"))
  const inbox = await loadInbox(kim.send,adapters,(await kim.profile()).workPin)
  const review = inbox.find(app => app.id === "expenses")?.rows[0]
  assert.equal(review?.id,"E-3")
  assert.equal(review?.next,"Approve · Return")
  assert.equal(review?.amountLabel,"Amount")
  assert.equal(review?.amount,"35")
  assert.equal((await loadInbox(sam.send,adapters,pin)).find(app => app.id === "expenses")?.rows.some(row => row.id === "E-3"),false)
  assert.deepEqual(inbox.filter(app=>app.rows.some(row=>row.id==="E-3")).map(app=>app.id),["expenses"],"shared pages do not duplicate My work items")
  const firstProjection = await kim.queue("E-3","expense-review")
  assert.equal(firstProjection.detail[0]?.title,"Coach")
  assert(firstProjection.offers.some(offer=>offer.id==="return_draft"),"shared page uses the source app's assigned reviewer action")
  await kim.act("E-3","return_draft",{},"","expense-review")
  assert.equal((await sam.queue("E-3","expenses")).detail[0]?.status,"Draft")
  await sam.act("E-3","submit")
  const reviewedReceipt = await kim.act("E-3","approve",{},"","expense-review")
  assert.match(reviewedReceipt,/^sha256:[0-9a-f]{64}$/)
  const approved = await kim.queue("E-3","expenses")
  assert.equal(approved.detail[0]?.status,"Approved")
  assert.equal(approved.detail[0]?.attention,false)
  assert(approved.offers.some(o => o.id === "reopen"))
  assert.equal((await loadInbox(kim.send,adapters,reviewer)).some(group => group.rows.some(row=>row.id === "E-3")),false)
  assert.equal((await kim.queue("E-3","expense-review")).detail[0]?.status,"Approved")
  assert.equal((await kim.queue()).blocks[0]?.value,"35")
  const large = await kim.queue("","expenses","view:large")
  assert.deepEqual(large.rows.map(row => [row.id,row.amountLabel,row.amount]),[["E-01","Amount","120"]])
  assert.equal(large.metrics.find(m => m.id === "view:large")?.value,"1")
  assert(!JSON.stringify(await kim.me()).includes("المصروف"))
  const history = (await kim.queue("E-3")).detail[0]?.history ?? []
  assert.deepEqual(history.map(entry => entry.label),["Approved","Submitted for review","Returned","Submitted for review","Edited","Created"])
  assert.deepEqual([history[0]?.by,history[0]?.value],["KIM","Pending → Approved"])
  assert.deepEqual([history[2]?.by,history[2]?.value],["KIM","Pending → Draft"])
  assert.deepEqual([history.at(-1)?.by,history.at(-1)?.value],["SAM","Draft"])
  const protectedEndpoint = "/api/host/v1/cell/definitions:apply" + scope
  const revision = (await sam.me()).revision
  const headers = {...sam.pin,"x-norn-revision":revision}
  assert.equal((await sam.send(protectedEndpoint,{method:"POST",headers,body:"{}"})).status,404)
  assert.equal((await sam.send("/api/host/v2/actions/company_expenses.approve"+scope,{method:"POST",headers,body:"{}"})).status,403)
  await alex.run("model","+","save",{label:"Required destination",kind:"text",required:"yes"})
  await assert.rejects(alex.run("releases","@","review"),/declined|incompatible|required|stored/i)
  assert.equal((await alex.get("releases")).review,"")
  assert.equal((await kim.queue("E-3")).blocks[0]?.value,"35")
  await alex.run("releases","@","discard",{discard:"confirm"})
  await alex.run("groups","backups","remove",{removeTarget:JSON.stringify(["member","pat"])})
  await alex.run("page","@","save",{title:"Travel expenses"})
  const amountPart = (await alex.get("rules")).sheet?.rows.find(row=>row.key===positive)?.parts[0]?.id
  assert(amountPart)
  await alex.run("rules","","cell",{"edit.row":positive,"edit.column":"amount","edit.part":amountPart,"edit.operator":"le","edit.value":"4"})
  await alex.run("rules","order_limit","save",{value:"48200.00"},"receivables")
  await alex.run("workflow","approve","save",{when1_field:"amount",when1_operator:"ge",when1_value:"10"})
  const routeCheck = await alex.run("rules","","try",{...attempt,"try.who.approve":"kim","try.value.amount":"9"})
  assert.equal(routeCheck.outcome,"refused")
  assert.equal(routeCheck.stopped,"route_condition")
  const regression = await alex.run("scenarios",captured.item,"run")
  assert.equal(regression.outcome,"changed")
  assert.equal(regression.stopped,"company_expenses.route_condition")
  assert.match(regression.lines.at(-1)!,/do not match the conditions for this route/)
  assert.doesNotMatch(regression.lines.join(),/route_condition/)
  const againstNewPolicy = await alex.run("scenarios","saved","run")
  assert.equal(againstNewPolicy.outcome,"changed")
  assert.match(againstNewPolicy.message,/1 of 2/)
  assert.equal(againstNewPolicy.checks.find(check=>check.id===captured.item)?.tag,"Changed")
  assert.equal(againstNewPolicy.checks.find(check=>check.id===refusalCase.item)?.tag,"Matched")
  const reviewTests = await alex.get("releases","@")
  const changedTests=reviewTests.releaseGroups?.find(group=>group.label==="Saved tests")
  assert.equal(changedTests?.tone,"caution")
  assert.match(changedTests?.rows.map(row=>row.label).join() ?? "",/1 matched · 1 changed$/)
  assert.equal((await alex.submit(reviewTests,"cases/expenses")).section,"scenarios")
  await alex.run("scenarios",refusalCase.item,"remove")
  assert.equal((await alex.get("scenarios","saved")).rows.filter(row=>row.id.startsWith("case/")).length,1)
  const untested=(await alex.get("releases","@")).releaseGroups?.find(group=>group.label==="Saved tests")
  assert.equal(untested?.tone,"caution")
  assert.match(untested?.rows.map(row=>row.label).join() ?? "",/1 untested$/)
  await alex.run("releases","@","review")
  const previousPlan=await alex.get("releases","@")
  assert(previousPlan.review)
  assert(previousPlan.releaseGroups?.some(group=>group.tone==="receipt" && group.rows.length===1))
  assert(previousPlan.releaseGroups?.every(group=>group.rows.length>0 && new Set(group.rows.map(row=>row.id)).size===group.rows.length))
  assert.equal((await alex.run("scenarios",captured.item,"run")).outcome,"changed")
  assert.equal((await alex.get("releases","@")).review,"")
  await assert.rejects(alex.submit(previousPlan,"publish"),/review/i)
  assert.equal((await kim.queue("E-3")).all,2)
  await alex.run("access","person:sam","change",{duty:"company_expenses_editor"})
  await alex.run("access","person:pat","change",{duty:"company_expenses_editor"})
  await alex.release()
  assert.equal((await sam.send("/api/host/v1/objects/company_expenses.Record" + scope,{headers})).status,409)
  assert.equal((await sam.send("/api/host/v1/objects/company_expenses.Record" + scope,{})).status,403)
  assert.equal((await sam.profile()).workApps.length,2)
  assert(!(await pat.me()).roles.includes("company_expenses_reviewer"))
  assert.equal((await checkOrders()).ready,3)
  await pat.act("","create-record",{reference:"E-4",name:"Small",amount:"4"},"Use a positive amount")
  assert.equal((await pat.queue("E-3")).detail[0]?.title,"Coach")
  await alex.run("releases","1","restore")
  await alex.release()
  assert.equal((await sam.profile()).workApps.length,2)
  assert.equal((await kim.profile()).workApps[0]?.title,"Expenses")
  assert.equal((await checkOrders()).ready,1)
  assert(!(await pat.me()).roles.includes("company_expenses_reviewer"))
  assert((await pat.me()).roles.includes("company_expenses_editor"))
  return receipt
}

export async function studioFixture(shared:boolean,definitions=join(import.meta.dir,"../exact"),gateway?:StudioGateway,web?:string) {
  const home = ownedScratch(join(tmpdir(),"studio-authoring-"))
  const assets = web ?? join(home,"web")
  if (!web) await mkdir(assets)
  const account = shared ? accountService(home,gateway) : undefined
  const identity = account ? {kind:"studio" as const,origin:account.origin,dispatch:account.dispatch} : {kind:"sample" as const}
  const options = {home,...(gateway ? {serviceOnly:true} : {assets}),users,workspaces,identity,port:web ? 8791 : 0,definitions,revision:() => "fixed"}
  const start = async () => ({...await runOperationsHost(options),...(account ? {account} : {})})
  return {start,home,account}
}

export async function checkStudioAuthoring(shared = false) {
  const {start,home,account}=await studioFixture(shared)
  let host: Host | undefined
  try {
    host = await start()
    assert(host)
    if (account) {
      const first = await login(host,"alex")
      const panel = await first.get("apps","+records")
      account.rotate()
      await assert.rejects(first.submit(panel,"create",{title:"Expired"}),/409/)
      assert.equal((await first.send("/api/demo/actors/alex",{method:"POST",body:"{}"})).status,404)
    }
    const receipt = await setup(host)
    await host.close()
    host = undefined
    const db = new Database(join(home,"cells/company/studio.sqlite"))
    assert.equal((db.query("SELECT COUNT(*) AS count FROM release WHERE active=1").get() as {count:number}).count,3)
    db.query("UPDATE release SET active=0 WHERE revision=3").run()
    db.close()
    host = await start()
    assert(host)
    const pat = await login(host,"pat")
    const recovered = await pat.queue("E-3")
    assert.equal(recovered.all,2)
    assert.equal(recovered.detail[0]?.history.length,6)
    assert.equal(recovered.detail[0]?.title,"Coach")
    assert.equal(recovered.blocks[0]?.value,"35")
    const alex = await login(host,"alex")
    assert.equal((await alex.get("releases")).release,"Release 3")
    const travel=await alex.get("source","Record","object/company_travel")
    assert(travel.notes.some(line=>line.includes("company_expenses.Record") && line.includes(travelReason)))
    const exported = (await alex.get("transfer","export")).fields.find(field=>field.key==="exportText")!.value
    const reuse = {id:"expenses",title:"New project",space:"People",importText:exported}
    await alex.run("apps","expenses","remove")
    await assert.rejects(alex.run("apps","+records","create",{title:reuse.title,id:reuse.id}),/reserved by release 3/)
    await assert.rejects(alex.run("transfer","import","run",reuse),/reserved by release 3/)
    await assert.rejects(alex.run("transfer","import","import",reuse),/reserved by release 3/)
    await assert.rejects(alex.run("apps","+records","create",{title:"New project",id:"expense-review"}),/reserved by release 3/)
    await alex.release()
    await host.close()
    host = undefined
    host = await start()
    assert(host)
    const returned = await login(host,"alex")
    const restoredEditor = await login(host,"pat")
    assert.equal((await returned.get("releases")).release,"Release 4")
    assert(!(await restoredEditor.profile()).workApps.some(app=>app.id==="expenses"))
    await assert.rejects(returned.run("apps","+records","create",{title:reuse.title,id:reuse.id}),/reserved by release 3/)
    await assert.rejects(returned.run("transfer","import","import",reuse),/reserved by release 3/)
    await assert.rejects(returned.run("releases","find","find",{revision:"9"}),/published release number/)
    const found = await returned.run("releases","find","find",{revision:"3"})
    assert.equal(found.item,"3")
    await returned.run("releases",found.item,"restore")
    for (const [user,duty,direct] of [["pat","company_expenses_editor",true],["kim","company_expenses_reviewer",true],["sam","company_expenses_editor",false]] as const)
      assert.equal((await returned.get("access","person:"+user,"expenses")).access?.[0]?.person[0]?.roles.find(role=>role.id===duty)?.direct,direct)
    await returned.release()
    assert.equal((await restoredEditor.queue("E-3")).detail[0]?.history.length,6)
    assert.equal((await restoredEditor.queue("E-3")).detail[0]?.title,"Coach")
    console.log(shared ? "Simulated account" : "Sample workspace","· Studio authoring · 3 apps · 5 releases · isolated test, address protection and recovery ·",receipt)
  } finally {
    await host?.close()
    await rm(home,{recursive:true,force:true})
  }
}

if (import.meta.main) await checkStudioAuthoring(process.argv.includes("--account"))
