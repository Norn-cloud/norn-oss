import { ownedScratch } from "../../../tools/norn-ts/src/owned-process.ts"
import { createPublicKey, verify } from "node:crypto"
import { mkdir, readFile } from "node:fs/promises"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { runOperationsHost } from "./operations-host.ts"
import { adapters, studioIdentity, studioPath } from "../exact/operations.ts"
import { loadQueue, prepareStep, submitStep } from "../exact/work-actions.ts"
import type { Outcome, StudioPanel } from "../exact/studio-view.ts"
import type { Send } from "../exact/work-session.ts"

function need(met: unknown,message = "Unexpected request to the simulated account"): asserts met {
  if (!met) throw Error(message)
}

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
    need(request.method === "GET")
    need(!(request.headers.has("authorization") || request.headers.has("x-norn-roles")))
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
      need(projected)
      const [header,body,signature] = ticket.split(".")
      need(header && body && signature)
      const key = createPublicKey(await readFile(join(home,"issuer.pem")))
      need(verify("RSA-SHA256", Buffer.from(header+"."+body), key, Buffer.from(signature,"base64url")))
      const claims = JSON.parse(Buffer.from(body,"base64url").toString())
      need(claims.sub === user.id)
      need(claims.iss === origin+"/work")
      need(claims.aud === origin+"/api/me")
      need(claims.revision === sessionBinding.revision)
      need(claims.organizationId === profile.organization.id)
      need(claims.environmentId === profile.environmentId)
      need(claims.exp > Date.now()/1000 && claims.exp - claims.iat <= 15)
      need(Array.isArray(claims.subjects) && claims.subjects.length <= 99)
      return Response.json({...profile,activeCandidates:claims.subjects.map((id:string)=>members.includes(id))})
    }
    need(request.url === origin + "/api/auth/get-session")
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
const panelUrl = (app: string,section: string,item: string) => "/api/studio?" + new URLSearchParams({app,section,item})

export async function login(host: Host, id: string) {
  const origin = host.account?.origin ?? host.url
  const headers = {origin,host:new URL(origin).host,"content-type":"application/json","sec-fetch-site":"same-origin"}
  const cookie = host.account ? host.account.cookie(id) :
    (await fetch(host.url + "/api/demo/actors/" + id,{method:"POST",headers,body:"{}"})).headers.get("set-cookie")?.split(";")[0]
  need(cookie,"Test account unavailable.")
  const send: Send = (path,init) => {
    const options = {...init,headers:{cookie,...headers,...init.headers}}
    return host.account ? host.account.forward(host.url,studioPath(origin,path),options) : fetch(host.url+path,options)
  }
  const me = async () => (await send("/api/me",{})).json() as Promise<{sessionPin:string;revision:string;roles:string[];principal:string;user:{name:string}}>
  const initial = await me()
  if (!host.account) need((await send("/api/workspaces/company/activate",{method:"POST",headers:{"x-norn-session":initial.sessionPin},body:"{}"})).ok)
  const session = (await me()).sessionPin
  const pin = {"x-norn-session":session}
  const profile = () => studioIdentity(send,origin)
  const get = async (section: string,item = "",app = "expenses") => {
    const response = await send(panelUrl(app,section,item),{headers:pin})
    if (!response.ok) throw Error("Studio " + response.status + " " + await response.text())
    return await response.json() as StudioPanel
  }
  async function submit(panel: StudioPanel, command: string, changes: Record<string,string> = {}, digest = panel.review) {
    for (const key of Object.keys(changes)) need(panel.fields.some(f => f.key === key),"Missing form field " + key)
    const input = {command,digest,values:panel.fields.map(f => changes[f.key] ?? f.value)}
    const response = await send(panelUrl(panel.app,panel.section,panel.item),{
      method:"POST",headers:pin,body:JSON.stringify({stamp:panel.stamp,input}),
    })
    if (!response.ok) throw Error(["Studio",panel.app,panel.section,panel.item,command,response.status,await response.text()].join(" "))
    const answer = await response.json() as Outcome
    need(answer.ok,answer.message)
    return answer
  }
  const run = async (section: string,item: string,command: string,fields: Record<string,string> = {},app = "expenses") =>
    submit(await get(section,item,app),command,fields)
  const release = async () => {
    await run("releases","@","review")
    const review = await get("releases","@")
    need(/^[a-f0-9]{64}$/.test(review.review),"Missing release review")
    return submit(review,"publish")
  }
  const queue = async (id="",app="expenses",filter="all") => loadQueue(send,adapters,app,(await profile()).workPin,id,"",0,filter)
  async function act(id: string,key: string,values: Record<string,string> = {},refusal = "",app = "expenses") {
    const {workPin} = await profile()
    const {offers,stamp} = await queue(id,app)
    need(offers.some(o => o.id === key),"Unavailable " + key + " · " + offers.map(o => o.id).join())
    const input = {value:"",answers:Object.entries(values).map(([key,value]) => ({key,value}))}
    const preview = await prepareStep(send,adapters,app,workPin,id,key,input,stamp)
    if (refusal) {
      need(preview.status === "refused",preview.message)
      need(preview.message.includes(refusal),preview.message)
      return ""
    }
    need(preview.status === "ready",preview.message)
    const answer = await submitStep(send,adapters,app,workPin,id,key,input,preview.proof)
    need(answer.status === "confirmed",answer.message)
    need(/^sha256:[0-9a-f]{64}$/.test(answer.receipt),"Missing receipt")
    return answer.receipt
  }
  return {pin,send,me,profile,get,run,submit,release,queue,act}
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
