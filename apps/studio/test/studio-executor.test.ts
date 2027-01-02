import { withSignedCell } from "@norn/authoring/testing"
import { Database } from "bun:sqlite"
import { expect, test } from "bun:test"
import { join } from "node:path"
import { Arbitrary, Effect, checkProperty, constantFrom, oneOf } from "../../../tools/norn-ts/test/property.ts"
import { decide, type Confirmation } from "../exact/studio-stream-blocks.ts"
import { agentDefinition, projectAgents } from "../scripts/agent-admission.ts"
import { readAppTemplate } from "../scripts/interface-admission.ts"
import { StudioBoard } from "../scripts/studio-board.ts"
import { StudioBots, type BotAccess } from "../worker/studio-bots.ts"
import type { ExecutorOptions } from "../worker/studio-executor.ts"
import { withStudioTools } from "../worker/studio-mcp.ts"

const dir = join(import.meta.dir,"../exact")
const catalog = {pages:[],tools:projectAgents(readAppTemplate(dir),agentDefinition().tools,false).remote}
const scope = {orgId:"org",environmentId:"dev"}
const room = {...scope,room:"support"}
const schema = {type:"object",properties:{ids:{type:"object"},input:{type:"object"}},required:["ids","input"]}
const args = {ids:{item:"one"},input:{}}
const receipt = "sha256:"+"a".repeat(64)
const action = (actionId:string,commands:object[]=[],more:object={}) => ({kind:"action",scope,payload:{
  actionId,inputSchema:schema,outputSchema:{type:"object"},extensions:{"norn.v2/1.0.0":{
    action:{contract:{actionId,bindings:[{name:"item",objectType:"domain.Item"}]},commands,...more},
  }},
}})
const artifacts = [
  action("domain.record"),action("domain.hidden"),action("domain.tell",[],{inputSchema:{story:{kind:"text"}}}),
  {kind:"entity",scope,payload:{extensions:{"norn.v2/1.0.0":{object:{name:"domain.Item",properties:{story:{personal:{maxBytes:64}}}}}}}},
  action("domain.deliver",[{connector:"domain.mail.connector",operation:"create",doctype:"Notice"}]),
  {kind:"connector",artifactId:"domain.mail.connector",name:"mail",scope,payload:{auth:{secretRef:"private-reference"}}},
]

const choiceRequired = "action.outcome_choice_required"
const refusalStatus:Record<string,number> = {[choiceRequired]:400,"action.invalid":400,"action.outcome_withheld":403,
  "action.outcome_unopened":503,"domain.short":422}

function approvals() {
  const blocks = new Map<string,Confirmation>()
  const options:ExecutorOptions = {
    principal:request=>request.headers.get("authorization")!,
    inbox:{
      async publish(_,p) { blocks.set(p.proposalId,{id:p.proposalId,title:p.prompt,version:1,eligible:["reviewer"]}) },
      async lookup(_,id) { return blocks.get(id)! },
      async cancel(_,id) { blocks.delete(id) },
    },
  }
  function approve(id:string) {
    const signed = crypto.randomUUID()
    blocks.set(id,decide(blocks.get(id)!,{id,actor:"reviewer",version:1,verdict:"approve",key:id},signed))
    return signed
  }
  return {options,blocks,approve}
}

function client(host:ReturnType<typeof withStudioTools>,authorization="Bearer member") {
  async function rpc(method:string,params:unknown) {
    const response = await host.fetch(new Request("https://norn-host/v1/mcp?orgId=org&environmentId=dev",{
      method:"POST",headers:{authorization},body:JSON.stringify({jsonrpc:"2.0",id:9,method,params}),
    }))
    expect(response.headers.get("cache-control")).toBe("no-store")
    const data = await response.json()
    expect(data).toMatchObject({jsonrpc:"2.0",id:9})
    return data
  }
  const list = async () => (await rpc("tools/list",{})).result
  const call = async (catalogDigest:string,name:string,input:unknown) => {
    const response = await rpc("tools/call",{name,arguments:input,catalogDigest})
    return response.error ?? response.result
  }
  return {list,call}
}

function fixture() {
  const db = new Database(":memory:")
  const board = new StudioBoard(db,room)
  board.post("root","Start","member")
  const permissions = ["read","proposal"] as const
  const access:BotAccess = {
    actor:{...room,permissions,subject:"worker",kind:"service",approved:true},
    policy:{...room,permissions,optedIn:true},
    installation:{...room,permissions,id:"bot",bot:"helper",revision:"1",catalogDigest:"native",
      kind:"workspace",service:"worker",enabled:true},catalogDigest:"native",
  }
  const bots = new StudioBots(board,()=>access)
  const {options,blocks,approve} = approvals()
  const state = {paged:false,digest:"native",connected:true,expired:false,allowed:true,drift:false,active:0,peak:0,hang:false,confidential:false}
  const writes:string[] = [], reads:string[] = []
  const saves:Record<string,unknown>[] = [], refusals:(string|null)[] = []
  options.connectors = async (_,path,init) => {
    expect(init.headers).toEqual({"x-norn-expected-org":"org","x-norn-expected-env":"dev"})
    if (path === "/api/connectors/status") return Response.json({gateway:"https://gateway.example.test",linked:true})
    if (path === "/api/connectors/apps/mail/accounts") return Response.json({
      requirements:[{account:"private-account",requirement:"access",state:state.expired ? "expired" : "connected"}],
    })
    expect(path).toBe("/api/connectors/inventory")
    return Response.json({apps:[{id:"mail"}],accounts:[{id:"private-account"}],
      links:state.connected ? [{app:"mail",account:"private-account"}] : []})
  }
  const host = withStudioTools({async fetch(request) {
    const url = new URL(request.url)
    expect(url.searchParams.get("orgId")).toBe("org")
    expect(url.searchParams.get("environmentId")).toBe("dev")
    const member = ["Bearer member","Bearer peer"].includes(request.headers.get("authorization") ?? "")
    if (url.pathname === "/v1/definitions") return Response.json({scope,version:1,admitted:true,
      receiptSha256:"a".repeat(64),artifacts})
    const body = await request.json()
    if (url.pathname.startsWith("/v2/actions/")) {
      const id = url.pathname.split("/")[3]!
      if (url.pathname.endsWith("/capability")) return Response.json({claims:{actionId:id,
        decision:member && state.allowed && id !== "domain.hidden" ? "allow" : "deny"}})
      expect(body).toMatchObject(args)
      saves.push(body)
      const code = refusals.shift()
      if (code) return Response.json({ok:false,refusal:{code}},{status:refusalStatus[code] ?? 500})
      if (state.confidential && body.outcome === undefined)
        return Response.json({ok:false,refusal:{code:choiceRequired}},{status:400})
      writes.push(id)
      return Response.json({ok:true,receiptHash:receipt,output:state.confidential ? {secret:"classified"} : {id}})
    }
    expect(url.pathname).toBe("/v1/mcp")
    const rpc = (result:unknown) => Response.json({jsonrpc:"2.0",id:body.id,result})
    if (body.method === "tools/list") {
      const tools = ["rows","echo","failure",...(member ? ["private_read"] : [])].map(name=>({
        name,inputSchema:{type:"object"},outputSchema:{type:"object"},annotations:{readOnlyHint:true},
      }))
      if (state.paged && !body.params.cursor) return rpc({catalogDigest:state.digest,nextCursor:"native:100",
        tools:Array.from({length:100},(_,i)=>({name:"copy_"+i,description:"long".repeat(100)}))})
      return rpc({catalogDigest:state.digest,tools:[...tools,{name:"confirm",requiresConfirmation:true,
        annotations:{readOnlyHint:true}}]})
    }
    expect(body.params.catalogDigest).toBe(state.digest)
    const {name} = body.params
    reads.push(name)
    if (state.hang) return new Promise<Response>((_,reject)=>request.signal.addEventListener("abort",()=>reject(Error())))
    state.peak = Math.max(state.peak,++state.active)
    await Bun.sleep(2)
    state.active--
    if (state.drift) state.digest = "moved"
    const rows = Array.from({length:500},(_,id)=>({id,label:"item"+id}))
    return rpc({isError:name === "failure",structuredContent:name === "rows" ? {rows} : body.params.arguments})
  }},catalog,req=>req.headers.get("authorization") === "Bearer member" ? {bots,installation:"bot"} : undefined,options)
  return {...client(host),other:client(host,"Bearer other"),peer:client(host,"Bearer peer"),db,access,state,reads,writes,saves,refusals,approve,blocks}
}

test("six tools expose only this principal's admitted paths, schemas, skills and connector gates",async () => {
  const {list,call,other,state} = fixture()
  const {catalogDigest:d,tools} = await list()
  expect(tools.map((t:{name:string})=>t.name)).toEqual(["skills","search","describe","call","execute","resume"])
  const search = (await call(d,"search",{query:"",limit:50})).structuredContent.results
  expect(search).toContainEqual({path:"tools.mail.create",summary:"domain.deliver dispatches mail.create",inputSummary:"ids, input"})
  expect(JSON.stringify(search)).toContain("tools.studio.pages")
  expect(JSON.stringify(search)).toContain("tools.board.proposal")
  expect(JSON.stringify(search)).not.toContain("tools.board.claim")
  expect(JSON.stringify(search)).not.toContain("domain.hidden")
  expect(JSON.stringify(search)).not.toContain("domain.tell")
  const skills = (await call(d,"skills",{app:"mail",name:"create"})).structuredContent.skills
  expect(skills).toMatchObject([{requiresConfirmation:true,path:"tools.mail.create"}])
  const paths = ["tools.domain.record","tools.mail.create"]
  const descriptions = (await call(d,"describe",{paths})).structuredContent
  expect(descriptions.tools[0].inputSchema).toEqual(schema)
  expect(descriptions.tools[1].outputSchema.properties.receiptHash.type).toBe("string")
  expect(JSON.stringify([search,skills,descriptions])).not.toContain("private-")
  const otherDigest = (await other.list()).catalogDigest
  for (const [name,args] of [["search",{query:""}],["skills",{}]] as const) {
    const visible = JSON.stringify((await other.call(otherDigest,name,args)).structuredContent)
    for (const path of ["domain.record","board.read","mail.create","private_read"]) expect(visible).not.toContain(path)
  }
  expect((await other.call(otherDigest,"describe",{paths:["tools.cell.echo",...paths]})).isError).toBe(true)
  expect((await call(d,"domain.record",args)).code).toBe(-32602)
  state.expired = true
  expect((await call((await list()).catalogDigest,"skills",{app:"mail"})).structuredContent.skills).toEqual([])
  state.expired = false
  state.connected = false
  expect((await call(d,"search",{query:"mail"})).code).toBe(-32602)
  expect((await call((await list()).catalogDigest,"skills",{app:"mail"})).structuredContent.skills).toEqual([])
})

test("independent batch calls overlap and preserve per-item failures in order",async () => {
  const {list,call,state} = fixture()
  const {catalogDigest:d} = await list()
  const calls = ["echo","failure","hidden","echo"].map((name,index)=>({path:"tools.cell."+name,input:{index}}))
  const result = await call(d,"call",{calls})
  expect(result.structuredContent.results).toMatchObject([
    {ok:true,value:{index:0}},{ok:false},{ok:false},{ok:true,value:{index:3}},
  ])
  expect(state.peak).toBeGreaterThan(1)
})

test("paged native discovery stays compact and mixed batches resume at exactly the approved call",async () => {
  const {list,call,state,reads,approve} = fixture()
  state.paged = true
  const listing = await list()
  expect(listing.tools).toHaveLength(6)
  expect(JSON.stringify(listing)).not.toContain("copy_")
  const d = listing.catalogDigest
  expect((await call(d,"search",{query:"copy_",limit:3})).structuredContent.results).toHaveLength(3)
  const calls = ["echo","confirm","echo"].map((name,i)=>({path:"tools.cell."+name,input:{i}}))
  const pause = (await call(d,"call",{calls})).structuredContent
  expect(pause.pendingCall).toEqual(calls[1])
  expect(reads).toEqual(["echo"])
  const result = await call(d,"resume",{pauseId:pause.pauseId,decision:"approve",approvalReceipt:approve(pause.proposalId)})
  expect(result.structuredContent.results).toEqual(calls.map(c=>({ok:true,value:c.input})))
  expect(reads).toEqual(["echo","confirm","echo"])
})

test("code chains discovery and 500 rows into a bounded summary without exposing the source rows",async () => {
  const {list,call,reads} = fixture()
  const code = `
    const found = await tools.search({query:"rows"})
    const docs = await tools.describe({paths:[found.results[0].path]})
    const data = await tools.cell.rows({})
    const selected = data.rows.filter(row => row.id >= 497).map(row => ({id:row.id}))
    const echo = await tools.cell.echo({items:selected, path:docs.tools[0].path})
    return {items:echo.items, total:selected.reduce((sum,row) => sum + row.id,0)}
  `
  const result = await call((await list()).catalogDigest,"execute",{code})
  expect(result.structuredContent.value).toEqual({items:[{id:497},{id:498},{id:499}],total:1494})
  expect(reads).toEqual(["rows","echo"])
  expect(JSON.stringify(result)).not.toContain("item499")
})

test("code has no ambient globals, dynamic evaluation, loops or unbounded output and cancels hanging calls",async () => {
  const {list,call,reads,state} = fixture()
  const {catalogDigest:d} = await list()
  for (const code of ["return process","return Bun","return fetch('x')","return require('fs')","return import('fs')",
    'return ({}).constructor.constructor("return process")()', "while(true){}", "return globalThis","return this",
    "const x=await tools.cell.rows({});return [x,x,x,x,x,x]"]) {
    expect((await call(d,"execute",{code,timeoutMs:1000})).isError).toBe(true)
  }
  expect(reads).toEqual(["rows"])
  const code = "await tools.cell.echo({}); return await tools.cell.echo({})"
  expect((await call(d,"execute",{code,maxCalls:1})).isError).toBe(true)
  expect(reads).toEqual(["rows","echo"])
  state.hang = true
  expect((await call(d,"execute",{code,timeoutMs:50})).isError).toBe(true)
  expect(reads).toEqual(["rows","echo","echo"])
})

test("domain action and connected command resume separately without rerunning prior steps",async () => {
  const {list,call,other,approve,writes,reads} = fixture()
  const {catalogDigest:d} = await list()
  const code = `
    const match = await tools.search({query:"mail.create"})
    const docs = await tools.describe({paths:[match.results[0].path]})
    const input = await tools.cell.echo({ids:{item:"one"},input:{}})
    const first = await tools.domain.record(input)
    const next = await tools.mail.create(input)
    return {first:first.output.id, next:next.output.id, gate:docs.tools[0].requiresConfirmation}
  `
  const first = (await call(d,"execute",{code})).structuredContent
  expect(first).toMatchObject({status:"paused",pendingCall:{path:"tools.domain.record",input:args}})
  const resume = {pauseId:first.pauseId,decision:"approve",approvalReceipt:"unverified"}
  expect((await call(d,"resume",resume)).isError).toBe(true)
  expect(writes).toEqual([])
  resume.approvalReceipt = approve(first.proposalId)
  expect((await other.call((await other.list()).catalogDigest,"resume",resume)).isError).toBe(true)
  const second = (await call(d,"resume",resume)).structuredContent
  expect(second).toMatchObject({status:"paused",pendingCall:{path:"tools.mail.create"}})
  expect(writes).toEqual(["domain.record"])
  expect((await call(d,"resume",resume)).isError).toBe(true)
  const final = {...resume,pauseId:second.pauseId,approvalReceipt:approve(second.proposalId)}
  const replies = await Promise.all([call(d,"resume",final),call(d,"resume",final)])
  expect(replies.filter(r=>r.isError)).toHaveLength(1)
  expect(replies.find(r=>!r.isError).structuredContent.value).toEqual({first:"domain.record",next:"domain.deliver",gate:true})
  expect(writes).toEqual(["domain.record","domain.deliver"])
  expect(reads).toEqual(["echo"])
})

test("board proposals require a live human receipt and can be declined or revoked",async () => {
  const {db,list,call,approve,access,blocks} = fixture()
  const {catalogDigest:d} = await list()
  const pause = async () => (await call(d,"call",{calls:{path:"tools.board.proposal",
    input:{room:"support",thread:"root",operation:"change",text:"Review"}}})).structuredContent
  const first = await pause()
  expect((await call(d,"resume",{pauseId:first.pauseId,decision:"decline"})).structuredContent.status).toBe("declined")
  expect(blocks.size).toBe(0)
  const second = await pause()
  const resume = {pauseId:second.pauseId,decision:"approve",approvalReceipt:approve(second.proposalId)}
  expect((await call(d,"resume",{...resume,approvalReceipt:"forged"})).isError).toBe(true)
  access.installation.enabled = false
  expect((await call(d,"resume",resume)).code).toBe(-32602)
  expect(db.query("SELECT * FROM board_proposal").all()).toHaveLength(0)
  access.installation.enabled = true
  expect((await call(d,"resume",resume)).structuredContent.results[0]).toMatchObject({ok:true,value:{decision:"proposal"}})
  expect(db.query("SELECT * FROM board_proposal").all()).toHaveLength(1)
})

test("authority or digest drift stops a chain and invalidates pending writes",async () => {
  const {list,call,state,approve,writes,reads} = fixture()
  const {catalogDigest:d} = await list()
  const first = (await call(d,"call",{calls:{path:"tools.domain.record",input:args}})).structuredContent
  const resume = {pauseId:first.pauseId,decision:"approve",approvalReceipt:approve(first.proposalId)}
  state.allowed = false
  expect((await call(d,"resume",resume)).code).toBe(-32602)
  state.allowed = true
  state.drift = true
  const code = "await tools.cell.echo({});return await tools.cell.rows({})"
  expect((await call(d,"execute",{code})).isError).toBe(true)
  expect(reads).toEqual(["echo"])
  expect((await call(d,"resume",resume)).code).toBe(-32602)
  expect((await call((await list()).catalogDigest,"resume",resume)).isError).toBe(true)
  expect(writes).toEqual([])
})

test("signed cell capability controls domain discovery, approval, commit and scoped view reads",async () => {
  await withSignedCell({project:dir,source:"purchasing.norn.ts",...scope},async cell=>{
    const member = cell.authorization({subject:"buyer",role:"member",domainRoles:["buyer"]})
    const reader = cell.authorization({subject:"reader",role:"member"})
    const {options,approve} = approvals()
    const host = withStudioTools({async fetch(request) {
      const url = new URL(request.url)
      return fetch(new URL(url.pathname+url.search,cell.baseUrl),{method:request.method,headers:request.headers,
        redirect:"error",...(request.method === "POST" ? {body:await request.text()} : {})})
    }},catalog,undefined,options)
    const {list,call} = client(host,member)
    const other = client(host,reader)
    const path = "tools.purchasing.record_order"
    const {catalogDigest:d} = await list()
    const hidden = await other.call((await other.list()).catalogDigest,"search",{query:path})
    expect(hidden.structuredContent.results).toEqual([])
    expect((await call(d,"search",{query:path})).structuredContent.results[0].path).toBe(path)
    const input = {ids:{order:"ORD-1"},input:{id:"ORD-1",customer:"Example",placed:"2026-01-01",
      reported:0,reference:"sample",amount:10,received:0}}
    const paused = (await call(d,"call",{calls:{path,input}})).structuredContent
    expect(paused.status).toBe("paused")
    const result = await call(d,"resume",{pauseId:paused.pauseId,decision:"approve",approvalReceipt:approve(paused.proposalId)})
    expect(result.structuredContent.results[0].value.receiptHash).toStartWith("sha256:")
    const view = await call(d,"call",{calls:{path:"tools.purchasing.balances"}})
    expect(view.structuredContent.results[0].value.rows[0]).toMatchObject({orders:1,total:10})
  })
},30000)

test("an assistant's save is sent again only to answer the engine's question about its result",async () => {
  const answer = constantFrom([null,...Object.keys(refusalStatus)])
  await Effect.runPromise(checkProperty("one key, at most two sends, and a choice only after the engine asked for it",
    Arbitrary.all({first:oneOf(constantFrom([choiceRequired]),answer),second:answer}),({first,second})=>Effect.promise(async()=>{
      const {list,call,approve,saves,refusals,writes,state} = fixture()
      refusals.push(first,second)
      state.confidential = first === choiceRequired
      const {catalogDigest:d} = await list()
      const paused = (await call(d,"call",{calls:{path:"tools.domain.record",input:args}})).structuredContent
      expect(saves).toEqual([])
      const firstResume = await call(d,"resume",{pauseId:paused.pauseId,decision:"approve",approvalReceipt:approve(paused.proposalId)})
      const again = first === choiceRequired
      expect(saves).toHaveLength(1)
      const [before] = saves
      expect(before).not.toHaveProperty("outcome")
      expect(typeof before!.idempotencyKey).toBe("string")
      expect(before).toEqual({...args,idempotencyKey:before!.idempotencyKey})
      if (again) {
        expect(firstResume.structuredContent.status).toBe("paused")
        expect(firstResume.structuredContent.pendingCall).toEqual({path:"tools.domain.record",input:args,
          outcome:{open:"Open the confidential result of this approved action"}})
        expect(JSON.stringify(firstResume)).not.toContain("classified")
        expect(writes).toEqual([])
        const opened = firstResume.structuredContent
        await call(d,"resume",{pauseId:opened.pauseId,decision:"approve",approvalReceipt:approve(opened.proposalId)})
        expect(saves).toHaveLength(2)
        const after = saves[1]
        expect(after).toEqual({...args,idempotencyKey:after!.idempotencyKey,outcome:opened.pendingCall.outcome})
        expect(writes).toHaveLength(second === null ? 1 : 0)
      } else {
        expect(saves).toHaveLength(1)
        expect(writes).toHaveLength(first === null ? 1 : 0)
      }
    }),{runs:40}))
})

test("unapproved confidential opening pauses and never leaks the result",async () => {
  const {list,call,approve,saves,writes,state} = fixture()
  state.confidential = true
  const {catalogDigest:d} = await list()
  const paused = (await call(d,"call",{calls:{path:"tools.domain.record",input:args}})).structuredContent
  const first = await call(d,"resume",{pauseId:paused.pauseId,decision:"approve",approvalReceipt:approve(paused.proposalId)})
  expect(first.structuredContent.status).toBe("paused")
  expect(first.structuredContent.pendingCall.outcome).toEqual({open:"Open the confidential result of this approved action"})
  expect(JSON.stringify(first)).not.toContain("classified")
  expect(saves).toHaveLength(1)
  expect(saves[0]).toEqual({...args,idempotencyKey:saves[0]!.idempotencyKey})
  expect(writes).toEqual([])
  const opened = first.structuredContent
  const result = await call(d,"resume",{pauseId:opened.pauseId,decision:"approve",approvalReceipt:approve(opened.proposalId)})
  expect(result.structuredContent.results[0].value.output).toEqual({secret:"classified"})
  expect(saves[1]).toEqual({...args,idempotencyKey:saves[1]!.idempotencyKey,outcome:opened.pendingCall.outcome})
  expect(writes).toEqual(["domain.record"])
})

test("one principal filling pause slots cannot block or resume another principal",async () => {
  const {list,call,peer,approve} = fixture()
  const {catalogDigest:d} = await list()
  const held = []
  for (let i = 0; i < 8; i++) {
    const paused = (await call(d,"call",{calls:{path:"tools.domain.record",input:args}})).structuredContent
    expect(paused.status).toBe("paused")
    held.push(paused)
  }
  expect((await call(d,"call",{calls:{path:"tools.domain.record",input:args}})).isError).toBe(true)
  const peerDigest = (await peer.list()).catalogDigest
  const otherPause = (await peer.call(peerDigest,"call",{calls:{path:"tools.domain.record",input:args}})).structuredContent
  expect(otherPause.status).toBe("paused")
  const stolen = {pauseId:held[0]!.pauseId,decision:"approve",approvalReceipt:approve(held[0]!.proposalId)}
  expect((await peer.call(peerDigest,"resume",stolen)).isError).toBe(true)
  expect((await peer.call(peerDigest,"resume",{pauseId:held[0]!.pauseId,decision:"decline"})).isError).toBe(true)
  expect((await call(d,"resume",{pauseId:otherPause.pauseId,decision:"decline"})).isError).toBe(true)
  expect((await peer.call(peerDigest,"resume",{pauseId:otherPause.pauseId,decision:"approve",
    approvalReceipt:approve(otherPause.proposalId)})).structuredContent.results[0].ok).toBe(true)
})

function actionHost(options:ExecutorOptions) {
  return withStudioTools({async fetch(request) {
    const url = new URL(request.url)
    if (url.pathname === "/v1/definitions") return Response.json({scope,version:1,admitted:true,
      receiptSha256:"a".repeat(64),artifacts})
    const body = await request.json() as {id:number;method:string;params?:{arguments?:unknown}}
    if (url.pathname.startsWith("/v2/actions/")) {
      const id = url.pathname.split("/")[3]!
      if (url.pathname.endsWith("/capability")) return Response.json({claims:{actionId:id,decision:"allow"}})
      return Response.json({ok:true,receiptHash:receipt,output:{id}})
    }
    return Response.json({jsonrpc:"2.0",id:body.id,result:body.method === "tools/list" ?
      {catalogDigest:"native",tools:[{name:"echo",inputSchema:{type:"object"},annotations:{readOnlyHint:true}}]} :
      {isError:false,structuredContent:body.params?.arguments ?? {}}})
  }},catalog,undefined,options)
}

test("pause quota is shared by subject and reserved before inbox publish",async () => {
  const shared = approvals()
  shared.options.quotaPrincipal = () => "subject"
  const host = actionHost(shared.options)
  const member = client(host,"Bearer member")
  const peer = client(host,"Bearer peer")
  const digest = (await member.list()).catalogDigest
  for (let i = 0; i < 8; i++)
    expect((await member.call(digest,"call",{calls:{path:"tools.domain.record",input:args}})).structuredContent.status).toBe("paused")
  expect((await peer.call((await peer.list()).catalogDigest,"call",{calls:{path:"tools.domain.record",input:args}})).isError).toBe(true)

  const published:string[] = []
  const delayed = approvals()
  delayed.options.inbox = {
    async publish(_,p) {
      published.push(p.proposalId)
      await Bun.sleep(30)
      delayed.blocks.set(p.proposalId,{id:p.proposalId,title:p.prompt,version:1,eligible:["reviewer"]})
    },
    async lookup(_,id) { return delayed.blocks.get(id)! },
    async cancel(_,id) { delayed.blocks.delete(id) },
  }
  const caller = client(actionHost(delayed.options))
  const d = (await caller.list()).catalogDigest
  const results = await Promise.all(Array.from({length:16},()=>caller.call(d,"call",{calls:{path:"tools.domain.record",input:args}})))
  expect(results.filter(item=>item.structuredContent?.status === "paused")).toHaveLength(8)
  expect(published).toHaveLength(8)
  expect(delayed.blocks.size).toBe(8)

  const boundedFlow = approvals()
  const bigCaller = client(actionHost(boundedFlow.options))
  const bigDigest = (await bigCaller.list()).catalogDigest
  const payload = "x".repeat(750000)
  const oversized = [
    {path:"tools.echo",input:{payload}},
    {path:"tools.echo",input:{payload}},
    {path:"tools.echo",input:{payload}},
    {path:"tools.domain.record",input:args},
  ]
  for (let i = 0; i < 9; i++) {
    expect((await bigCaller.call(bigDigest,"call",{calls:oversized})).isError).toBe(true)
  }
  expect((await bigCaller.call(bigDigest,"call",{calls:{path:"tools.domain.record",input:args}})).structuredContent.status).toBe("paused")
})
