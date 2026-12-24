import { withSignedCell } from "@norn/authoring/testing"
import { Database } from "bun:sqlite"
import { expect, test } from "bun:test"
import { join } from "node:path"
import { mkdtempSync, rmSync } from "node:fs"
import { tmpdir } from "node:os"
import { admitAgents, agentDefinition, projectAgents } from "../scripts/agent-admission.ts"
import { hostOperations } from "../scripts/binding-admission.ts"
import { readAppTemplate } from "../scripts/interface-admission.ts"
import { admitDefinition } from "../scripts/screen-admission.ts"
import { StudioBoard } from "../scripts/studio-board.ts"
import { StudioBots, type BotAccess } from "../worker/studio-bots.ts"
import { registerBoardTools } from "../worker/studio-board-mcp.ts"
import { withStudioTools } from "../worker/studio-mcp.ts"

const dir = join(import.meta.dir,"../exact")
const admitted = admitAgents(dir,hostOperations)
const catalog = {pages:[],tools:projectAgents(readAppTemplate(dir),admitted.projection,false).remote}
const room = {orgId:"org",environmentId:"dev",room:"support"}
const scope = {...room,permissions:["read","claim","proposal","activity","wait"] as const}
const args = {room:room.room,thread:"root"}

function fixture() {
  const db = new Database(":memory:")
  const board = new StudioBoard(db,room)
  board.post("root","Investigate","member")
  const access:BotAccess = {
    installation:{...scope,id:"personal",bot:"helper",kind:"personal",human:"sam",grant:"grant",
      enabled:true,revision:"1",catalogDigest:"native"},
    policy:{...scope,optedIn:true},
    actor:{...scope,subject:"sam",kind:"human",approved:true},
    delegation:{...scope,installation:"personal",id:"grant",human:"sam",active:true},
    catalogDigest:"native",
  }
  const bots = new StudioBots(board,()=>access)
  const proposals = () => db.query("SELECT thread,proposal,attribution,receipt FROM board_proposal").all()
  return {db,board,bots,access,proposals}
}

test("native admission pins board sources, inputs, remote effects and audience",() => {
  for (const change of [{source:"catalog"},{input:"none"},{remote:false},{effect:"read"},{preview_only:true}]) {
    const tools = agentDefinition().tools.map(t => t.name === "norn_board_claim" ? {...t,...change} : t)
    expect(()=>admitDefinition(dir,"agents","studio","configure_agents","AgentCatalog",{tools}))
      .toThrow("Native admission refused")
  }
},15000)

test("activity disclosure follows current rights and only proposals can be recorded",() => {
  const {bots,access,proposals} = fixture()
  const run = bots.dispatch("personal","proposal")
  const result = run.propose("root","op","Review change")
  expect(result).toMatchObject({decision:"proposal",confirmationRequired:true,attribution:{
    bot:"helper",via:"sam",display:"helper via sam"}})
  expect(run.propose("root","op","Review change")).toEqual(result)
  expect(()=>run.propose("root","op","Other")).toThrow()
  expect(()=>run.claim("root")).toThrow()
  access.policy.permissions = ["read","proposal"]
  const replay = bots.dispatch("personal","proposal").propose("root","op","Review change")
  expect(replay.receipt).toBe(result.receipt)
  expect(replay).not.toHaveProperty("attribution")
  expect(bots.dispatch("personal","read").read("root")[0]).not.toHaveProperty("author")
  expect(proposals()).toHaveLength(1)
})

test("workspace services need independent approval and cannot impersonate a human",() => {
  const {bots,access} = fixture()
  access.installation = {...scope,id:"shared",bot:"assistant",kind:"workspace",service:"worker",
    enabled:true,revision:"1",catalogDigest:"native"}
  expect(()=>bots.dispatch("shared","read")).toThrow()
  access.actor = {...scope,kind:"service",approved:false,subject:"worker"}
  expect(()=>bots.dispatch("shared","read")).toThrow()
  access.actor.approved = true
  const run = bots.dispatch("shared","proposal")
  expect(run.propose("root","op","Review")).toMatchObject({attribution:{display:"assistant",via:null}})
  access.actor.approved = false
  expect(()=>run.propose("root","next","Denied")).toThrow()
})

test("dispatch and completion both enforce grant, installation, policy, authority and workspace",() => {
  const changes:((a:BotAccess)=>void)[] = [
    a=>{delete a.delegation},a=>{a.delegation!.active=false},a=>{a.delegation!.human="another"},
    a=>{a.delegation!.permissions=["read"]},a=>{a.actor.permissions=["read"]},
    a=>{a.installation.permissions=["read"]},a=>{a.installation.enabled=false},
    a=>{a.policy.optedIn=false},a=>{a.policy.permissions=["read"]},a=>{a.catalogDigest="changed"},
    a=>{a.policy={...a.policy,room:"other"}},a=>{a.actor={...a.actor,orgId:"other"}},
    a=>{a.installation={...a.installation,environmentId:"other"}},
    a=>{a.delegation={...a.delegation!,room:"other"}},
  ]
  for (const change of changes) {
    const {bots,access,proposals} = fixture()
    const run = bots.dispatch("personal","proposal")
    change(access)
    expect(()=>run.propose("root","op","Denied")).toThrow()
    expect(()=>bots.dispatch("personal","proposal")).toThrow()
    expect(proposals()).toEqual([])
  }
})

test("two connections share exclusive leases across expiry, renewal, handoff and reopen",() => {
  const path = mkdtempSync(join(tmpdir(),"board-"))
  const file = join(path,"board.sqlite")
  let now = 100
  const db = new Database(file)
  const other = new Database(file)
  try {
    const first = new StudioBoard(db,room,()=>now)
    const second = new StudioBoard(other,room,()=>now)
    first.post("root","Task","member")
    const lease = first.claimReadyTask("root","one",5)
    expect(()=>second.claimReadyTask("root","two")).toThrow()
    const renewed = first.renewLease(lease,10)
    expect(()=>first.releaseLease(lease)).toThrow()
    now += 5
    expect(()=>second.claimReadyTask("root","two")).toThrow()
    const handed = first.handoffTask(renewed,"two",10)
    expect(()=>first.renewLease(renewed)).toThrow()
    expect(handed.owner).toBe("two")
    second.releaseLease(handed)
    const late = first.claimReadyTask("root","one",5)
    now += 5
    second.claimReadyTask("root","two")
    expect(()=>first.releaseLease(late)).toThrow()
    const reopened = new Database(file)
    try {
      expect(()=>new StudioBoard(reopened,room,()=>now).claimReadyTask("root","three")).toThrow()
      expect(()=>new StudioBoard(reopened,{...room,orgId:"other"}).read("root")).toThrow()
    } finally { reopened.close() }
  } finally { db.close(); other.close(); rmSync(path,{recursive:true}) }
})

test("message replay, pre-existing replies and replies arriving during wait share one cursor",async () => {
  const {board} = fixture()
  board.post("root","Investigate","member")
  const reply = board.reply("root","r1","Here","member")
  expect(board.reply("root","r1","Here","member")).toEqual(reply)
  expect(()=>board.reply("root","r1","Changed","member")).toThrow()
  expect(await board.waitAfter("root","root",0)).toEqual(reply)
  const pending = board.waitAfter("root","r1",1000)
  board.reply("root","r2","Next","member")
  expect(await pending).toMatchObject({id:"r2"})
  expect(await board.waitAfter("root","r2",0)).toBeNull()
  board.post("other","Task","member")
  await expect(board.waitAfter("other","r1",0)).rejects.toThrow()
  expect(board.read("root")).toHaveLength(3)
})

test("tail queues matching events once and fences concurrent and repeated deliveries",async () => {
  const {board,bots,db,proposals} = fixture()
  board.tail({installation:"personal",revision:"1",thread:"root"})
  board.post("other","Unrelated","member")
  board.reply("root","r","Match","member")
  board.reply("root","r","Match","member")
  const restarted = new StudioBoard(db,room)
  expect(restarted.pending()).toHaveLength(1)
  const job = restarted.pending()[0]!
  const calls:string[] = []
  const execute = async ({text}:{text:string},key:string) => { calls.push(key); return text }
  expect(await Promise.all([bots.run(job,execute),bots.run(job,execute)])).toEqual([true,false])
  expect(await bots.run(job,execute)).toBe(false)
  expect(calls).toHaveLength(1)
  expect(proposals()).toMatchObject([{thread:"root",proposal:"Match"}])
  expect(board.pending()).toEqual([])
})

test("watcher delivery rechecks authority on retry and after the worker yields",async () => {
  const {board,bots,access,proposals} = fixture()
  board.tail({installation:"personal",revision:"1"})
  board.post("next","Task","member")
  const job = board.pending()[0]!
  let calls = 0
  const execute = async () => { calls++; access.delegation!.active=false; return "Denied" }
  await expect(bots.run(job,execute)).rejects.toThrow()
  await expect(bots.run(job,execute)).rejects.toThrow()
  expect(calls).toBe(1)
  expect(proposals()).toEqual([])
  access.delegation!.active = true
  await expect(bots.run(job,async () => { board.unwatch("personal"); return "Stale" })).rejects.toThrow()
  expect(proposals()).toEqual([])
  expect(board.pending()).toEqual([])
})

test("serverless wake routes a message only to its current registration and respects a competing lease",async () => {
  const {board,bots,proposals} = fixture()
  board.tail({installation:"personal",revision:"1"})
  board.reply("root","r","Match","member")
  const lease = board.claimReadyTask("root","other")
  const execute = async (id:string) => "Review by "+id
  await expect(bots.wake("r",execute)).rejects.toThrow()
  expect(proposals()).toEqual([])
  board.releaseLease(lease)
  expect(await bots.wake("r",execute)).toEqual([true])
  expect(await bots.wake("r",execute)).toEqual([])
  expect(proposals()).toMatchObject([{proposal:"Review by personal"}])
  board.post("another","Next","member")
  board.tail({installation:"personal",revision:"1",thread:"root"})
  expect(await bots.wake("another",execute)).toEqual([])
})

test("a reply arriving after role loss is withheld from a pending waiter",async () => {
  const {board,bots,access} = fixture()
  const pending = bots.dispatch("personal","wait").wait("root","root")
  access.actor.permissions = ["read"]
  board.reply("root","r","Withheld","member")
  await expect(pending).rejects.toThrow("Bot authority changed")
})

test("connector routes stay private, labels advance and only explicit local replies go outbound",async () => {
  const {board} = fixture()
  const target = {connector:"gateway",kind:"pr" as const,externalId:"42",credential:"gateway-only"}
  const root = board.sync(target,{revision:1,text:"Change",state:"open"})
  const change = {revision:2,text:"Looks good",state:"closed",review:"approved",replyId:"event"}
  board.sync(target,change)
  board.sync(target,change)
  board.sync(target,{revision:1,text:"Change",state:"open"})
  const rows = board.read(root.id)
  expect(rows).toHaveLength(2)
  expect(rows[0]).toMatchObject({state:"closed",review:"approved"})
  expect(JSON.stringify(rows)).not.toContain("gateway-only")
  const sent:unknown[] = []
  const gateway = {async send(route:unknown,reply:unknown) { sent.push({route,reply}) }}
  await board.forward(rows[1]!.id,gateway)
  board.reply(root.id,"local","Thanks","member")
  await board.forward("local",gateway)
  expect(sent).toEqual([{route:{connector:"gateway",kind:"pr",externalId:"42"},
    reply:{id:"local",text:"Thanks",author:"member"}}])
})

function bridge() {
  const state = fixture()
  const native = {tools:[{name:"native"}],digest:"native",change:false,enabled:true}
  const {orgId,environmentId} = room
  const workspace = {orgId,environmentId}
  const host = withStudioTools({async fetch(request) {
    const {pathname} = new URL(request.url)
    if (pathname === "/v1/definitions") {
      if (native.change) native.digest = "changed"
      return Response.json({scope:workspace,admitted:true,version:1,receiptSha256:"a".repeat(64),
        artifacts:[{scope:workspace,kind:"entity",payload:{objectType:{name:"sample.Item",properties:[],links:[]}}}]})
    }
    return Response.json({jsonrpc:"2.0",id:1,result:{tools:native.tools,catalogDigest:native.digest}})
  }},catalog,request => native.enabled && request.headers.get("authorization")==="Bearer test"
    ? {bots:state.bots,installation:"personal"} : undefined)
  async function rpc(method:string,params:unknown) {
    const response = await host.fetch(new Request("https://norn-host/v1/mcp?orgId=org&environmentId=dev",{
      method:"POST",headers:{authorization:"Bearer test"},body:JSON.stringify({jsonrpc:"2.0",id:1,method,params}),
    }))
    return response.json()
  }
  const list = async (cursor?:string) => (await rpc("tools/list",{limit:3,cursor})).result
  const call = (name:string,input:unknown,catalogDigest:string) => rpc("tools/call",{name,arguments:input,catalogDigest})
  return {...state,native,list,call,rpc}
}

test("JSON-RPC refuses a stale digest before any claim or proposal, also during revalidation",async () => {
  const {list,call,native,board,proposals} = bridge()
  const {catalogDigest} = await list()
  expect((await call("norn_board_claim",args,"stale")).error.code).toBe(-32602)
  expect((await call("norn_board_claim",{...args,room:"other"},catalogDigest)).result.isError).toBe(true)
  native.change = true
  const stale = await call("norn_board_proposal",{...args,operation:"op",text:"Denied"},catalogDigest)
  expect(stale.result.isError).toBe(true)
  expect(proposals()).toEqual([])
  expect(board.claimReadyTask("root","other").owner).toBe("other")
})

test("discovery preserves native-only fallback on collision and above 100, and disables unbound bots",async () => {
  const {native,rpc,call} = bridge()
  const list = async () => (await rpc("tools/list",{limit:100})).result
  native.enabled = false
  expect((await list()).boardTools).toBeUndefined()
  native.enabled = true
  native.tools = Array.from({length:100},(_,i)=>({name:"tool_"+i}))
  expect((await list()).boardTools).toContain("norn_board_read")
  native.tools.push({name:"overflow"})
  for (const tools of [native.tools,[{name:"norn_board_claim"}]]) {
    native.tools = tools
    expect((await list()).tools).toEqual(tools)
    expect((await call("norn_board_claim",args,"native")).error.code).toBe(-32602)
  }
})

test("opted-in WebMCP follows paged discovery, invokes all four tools and withdraws on abort",async () => {
  const bridgeApi = bridge()
  const tools = new Map<string,{execute:(input:unknown)=>Promise<unknown>}>()
  const context = {registerTool(tool:{name:string;execute:(input:unknown)=>Promise<unknown>},options:{signal:AbortSignal}) {
    tools.set(tool.name,tool)
    options.signal.addEventListener("abort",()=>tools.delete(tool.name))
  }}
  const controller = new AbortController()
  await registerBoardTools(context,bridgeApi,false,controller.signal)
  expect(tools.size).toBe(0)
  await registerBoardTools(context,bridgeApi,true,controller.signal)
  expect(tools.size).toBe(4)
  const invoke = async (name:string,input:unknown) => {
    const value = await tools.get("norn_board_"+name)!.execute(input) as {result:{structuredContent:unknown}}
    return value.result.structuredContent
  }
  expect(await invoke("read",args)).toMatchObject({messages:[{text:"Investigate"}]})
  expect(await invoke("claim",args)).toMatchObject({owner:"personal"})
  expect(await invoke("proposal",{...args,operation:"op",text:"Review"})).toMatchObject({decision:"proposal"})
  bridgeApi.board.reply("root","r","Here","member")
  expect(await invoke("wait",{...args,after:"root"})).toMatchObject({message:{id:"r"}})
  controller.abort()
  expect(tools.size).toBe(0)
})

test("signed native discovery binds board proposals to one actor and workspace",async () => {
  const {bots,access,proposals} = fixture()
  const {orgId,environmentId} = room
  await withSignedCell({project:dir,source:"purchasing.norn.ts",orgId,environmentId},async cell => {
    const member = cell.authorization({subject:"sam",role:"member",domainRoles:["buyer"]})
    const other = cell.authorization({subject:"reader",role:"member"})
    const native = {async fetch(request:Request) {
      const url = new URL(request.url)
      return fetch(new URL(url.pathname+url.search,cell.baseUrl),{method:request.method,headers:request.headers,
        redirect:"error",...(request.method === "POST" ? {body:await request.text()} : {})})
    }}
    const host = withStudioTools(native,catalog,request => request.headers.get("authorization") === member
      ? {bots,installation:"personal"} : undefined)
    const rpc = async (server:typeof native,authorization:string,digest?:string,env=environmentId) => {
      const params = digest ? {name:"norn_board_proposal",catalogDigest:digest,
        arguments:{...args,operation:"signed",text:"Review"}} : {limit:100}
      const response = await server.fetch(new Request("https://norn-host/v1/mcp?orgId="+orgId+"&environmentId="+env,{
        method:"POST",headers:{authorization,"content-type":"application/json"},
        body:JSON.stringify({jsonrpc:"2.0",id:9,method:digest ? "tools/call" : "tools/list",params}),
      }))
      return response.ok ? response.json() : {status:response.status}
    }
    const base = (await rpc(native,member)).result
    access.catalogDigest = access.installation.catalogDigest = base.catalogDigest
    const list = (await rpc(host,member)).result
    expect(list.boardTools).toContain("norn_board_proposal")
    expect((await rpc(host,other)).result.boardTools).toBeUndefined()
    expect((await rpc(host,other,list.catalogDigest)).error.code).toBe(-32602)
    expect((await rpc(host,member,list.catalogDigest,"other")).status).toBe(403)
    expect(proposals()).toEqual([])
    const first = (await rpc(host,member,list.catalogDigest)).result.structuredContent
    expect(first).toMatchObject({decision:"proposal",confirmationRequired:true})
    expect((await rpc(host,member,list.catalogDigest)).result.structuredContent).toEqual(first)
    access.delegation!.active = false
    expect((await rpc(host,member,list.catalogDigest)).result).toBeUndefined()
    expect(proposals()).toHaveLength(1)
  })
},30000)
