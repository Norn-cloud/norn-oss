import { Database } from "bun:sqlite"
import { afterEach, expect, test } from "bun:test"
import { isDeepStrictEqual } from "node:util"
import journey from "../../../crates/norn-cell-rivet/tests/agent-journey.json"
import { StudioAgentBridge, type AgentEndpoint, type Dispatch, type Receipt } from "../scripts/studio-agent-bridge.ts"
import { StudioBoard } from "../scripts/studio-board.ts"
import { StudioBots, type BotAccess } from "../worker/studio-bots.ts"

const room = {orgId:"org_acme",environmentId:"prod",room:"room"}
const task = {room_id:"room",thread_id:"personal",agent_id:"personal",revision:1}
const mode = {kind:"delegated",delegator_id:"user:alice",delegation_id:"grant",revision:1} as const
const permissions = ["read","proposal","claim"] as const
type Exchange = {path:string;body:unknown;response:unknown}
const at = (now:number) => journey.find(step=>step.now === now)!
const wake = at(5), claim = at(10), renew = at(15)
const operation = wake.body.delivery_key!
const first = claim.response as {lease:typeof renew.body.lease;dispatch:Dispatch}
const receipt:Receipt = {dispatch:first.dispatch,mode,recorded_ms:18}
const proposal = {path:"proposals",body:{dispatch:first.dispatch,content:"Please review"},response:receipt}
const cleanup:(()=>void)[] = []
afterEach(() => {
  for (const close of cleanup.splice(0)) close()
})

function fixture(steps:Exchange[]) {
  const calls:unknown[] = []
  const expected:unknown[] = []
  let reviewer:string|undefined
  let credentials = 0
  const server = Bun.serve({hostname:"127.0.0.1",port:0,async fetch(request) {
    const url = new URL(request.url)
    const step = steps[calls.length]
    const body = await request.json()
    calls.push([request.method,url.pathname,url.search,request.headers.get("authorization"),body])
    if (!step) return new Response(null,{status:500})
    expected.push(["POST","/v2/agents/"+step.path,"?orgId=org_acme&environmentId=prod","Bearer token-"+calls.length,step.body])
    if (!isDeepStrictEqual(calls.at(-1),expected.at(-1))) return new Response(null,{status:400})
    if (typeof step.response === "number") return new Response(null,{status:step.response})
    return Response.json(step.response,{status:step.path === "wakes" ? 202 : 200})
  }})
  const db = new Database(":memory:",{strict:true})
  cleanup.push(()=>{server.stop(true); db.close()})
  const config:AgentEndpoint = {
    endpoint:server.url.origin,token:()=>"token-"+(++credentials),
    reviewer:(scope,thread)=>reviewer && isDeepStrictEqual(scope,room) && thread==="personal"
      ? {kind:"human",subject:reviewer} : undefined,
  }
  const access:BotAccess = {
    installation:{...room,permissions,id:"personal",bot:"helper",kind:"personal",human:"user:alice",
      grant:"grant",enabled:true,revision:"1",catalogDigest:"native"},
    policy:{...room,permissions,optedIn:true},
    actor:{...room,permissions,subject:"user:alice",kind:"human",approved:true},
    delegation:{...room,permissions,installation:"personal",id:"grant",human:"user:alice",active:true},
    catalogDigest:"native",
  }
  const restart = () => new StudioBots(new StudioBoard(db,room,Date.now,config),()=>access)
  const bots = restart(), board = bots.board
  board.post("personal","Investigate","member")
  board.tail({installation:"personal",revision:"1"})
  board.reply("personal","msg","New event","member")
  return {board,bots,agents:board.agents!,db,config,restart,access,job:board.pending()[0]!,
    reviewAs:(id:string)=>{reviewer=id},done:()=>{
      expect(calls).toEqual(expected)
      expect(calls).toHaveLength(steps.length)
      expect(credentials).toBe(steps.length)
    }}
}

test("the shared AgentService journey fences an expired worker, replays a proposal and refuses a revoked grant",async () => {
  const f = fixture(journey)
  const a = f.agents
  expect(await a.register("personal",mode)).toBe(1)
  const {delivery:id} = await a.wake(task,operation)
  const old = await a.claim(task,id,300000)
  const renewed = await a.renew(old.lease,300000)
  expect(renewed.expires_ms).toBe(300015)
  await expect(a.release(old.lease)).rejects.toThrow("403")
  const restarted = f.restart().board.agents!
  expect((await restarted.claim(task,id,300000)).dispatch).toBeNull()
  const fresh = await restarted.claim(task,id,300000)
  expect(fresh.dispatch!.attempt).toBe(2)
  expect(fresh.lease.lease_id).not.toBe(old.lease.lease_id)
  await expect(a.fail(old.dispatch!,1)).rejects.toThrow("403")
  await expect(a.propose(old.dispatch!,"Stale")).rejects.toThrow("403")
  const result = await restarted.propose(fresh.dispatch!,"Please review")
  await expect(restarted.propose(fresh.dispatch!,"Changed")).rejects.toThrow("409")
  expect(await restarted.propose(fresh.dispatch!,"Please review")).toEqual(result)
  await restarted.revoke("personal","grant",1)
  await expect(restarted.propose(fresh.dispatch!,"Please review")).rejects.toThrow("403")
  f.done()
})

test("watchers recover an ambiguous submission without rerunning the worker and require an authorized human for publication",async () => {
  const f = fixture([wake,claim,renew,{...proposal,response:503},proposal,proposal,proposal])
  let executions = 0
  const worker = async (event:unknown,key:string,heartbeat?:()=>Promise<void>) => {
    executions++
    expect(event).not.toHaveProperty("author")
    expect(key).toBe(operation)
    await heartbeat!()
    return "Please review"
  }
  await expect(f.bots.run(f.job,worker)).rejects.toThrow("503")
  expect(()=>f.board.agentProposal(operation)).toThrow()
  const bots = f.restart()
  expect(await bots.run(f.job,worker)).toBe(true)
  expect(await bots.run(f.job,worker)).toBe(false)
  expect(executions).toBe(1)
  expect(bots.board.agentProposal(operation)).toEqual({operation,receipt,content:"Please review",approver:null})
  await expect(bots.approveAgent(operation)).rejects.toThrow()
  expect(bots.board.read("personal")).toHaveLength(2)
  f.reviewAs("user:reviewer")
  const published = await bots.approveAgent(operation)
  expect(published).toMatchObject({text:"Please review",thread:"personal",author:"personal"})
  expect(await bots.approveAgent(operation)).toEqual(published)
  expect(bots.board.read("personal")).toHaveLength(3)
  expect(bots.board.agentProposal(operation).approver).toBe("user:reviewer")
  expect(f.db.query("SELECT * FROM board_lease").all()).toEqual([])
  f.done()
})

test("a revoked worker cannot publish an existing receipt, even with a reviewer",async () => {
  const f = fixture([wake,claim,proposal,{...proposal,response:403}])
  await f.bots.run(f.job,async ()=>"Please review")
  f.reviewAs("user:reviewer")
  f.access.delegation!.active = false
  await expect(f.bots.approveAgent(operation)).rejects.toThrow()
  f.access.delegation!.active = true
  await expect(f.bots.approveAgent(operation)).rejects.toThrow("403")
  expect(f.board.agentProposal(operation).approver).toBeNull()
  expect(f.board.read("personal")).toHaveLength(2)
  f.done()
})

test("watcher failure or lost local authority reports the original attempt for backoff",async () => {
  const {dispatch} = first
  for (const revoke of [true,false]) {
    const f = fixture([wake,claim,{path:"wakes/fail",body:{dispatch,retry_after_ms:30000},response:dispatch}])
    await expect(f.bots.run(f.job,async () => {
      if (!revoke) throw Error("Worker stopped")
      f.access.delegation!.active = false
      return "Refused"
    })).rejects.toThrow(revoke ? "delegation" : "Worker stopped")
    expect(f.board.pending()).toEqual([f.job])
    expect(()=>f.board.agentProposal(operation)).toThrow()
    f.done()
  }
})

test("handoff replaces the lease and a late release cannot displace the recipient",async () => {
  const lease = first.lease!
  const next = {...lease,task:{...task,agent_id:"other"},lease_id:2}
  const f = fixture([
    {path:"leases/handoff",body:{lease,agent_id:"other",ttl_ms:1000},response:next},
    {path:"leases/release",body:lease,response:403},
    {path:"leases/release",body:next,response:next},
  ])
  expect(await f.agents.handoff(lease,"other",1000)).toEqual(next)
  await expect(f.agents.release(lease)).rejects.toThrow("403")
  await f.agents.release(next)
  f.done()
})

test("configured boards refuse bad credentials, foreign dispatches and unavailable endpoints without local leases",async () => {
  const {dispatch} = first
  for (const response of [403,503,{...first,dispatch:{...dispatch,scope:{...dispatch.scope,orgId:"other"}}},
    {...first,dispatch:{...dispatch,lease_id:2}},{...first,dispatch:{...dispatch,delivery_id:"other"}}]) {
    const f = fixture([wake,{...claim,response}])
    let calls = 0
    await expect(f.bots.run(f.job,async ()=>{calls++;return "No"})).rejects.toThrow()
    expect(calls).toBe(0)
    expect(()=>f.board.claimReadyTask("personal","personal")).toThrow()
    expect(()=>f.board.propose("personal",operation,"personal","No","bot")).toThrow()
    expect(f.board.pending()).toEqual([f.job])
    f.done()
  }
  const f = fixture([])
  for (const endpoint of ["http://example.org","https://secret@example.org","https://example.org/?orgId=other"])
    expect(()=>new StudioAgentBridge(room,{...f.config,endpoint})).toThrow()
  await expect(f.agents.wake({...task,room_id:"other"},operation)).rejects.toThrow()
  f.done()
})

test("a standalone board keeps its synchronous SQLite leases and local proposal receipts",() => {
  const db = new Database(":memory:")
  cleanup.push(()=>db.close())
  const board = new StudioBoard(db,room)
  board.post("root","Task","member")
  const lease = board.claimReadyTask("root","bot")
  const current = board.renewLease(lease)
  expect(()=>board.releaseLease(lease)).toThrow()
  const p = board.propose("bot","op","root","Review","bot")
  expect(board.propose("bot","op","root","Review","bot")).toEqual(p)
  board.releaseLease(current)
  expect(board.read("root")).toHaveLength(1)
})

test("neither a different delegation nor an unexpected fork can authorize a board proposal",async () => {
  const wrongMode = {...receipt,mode:{...mode,delegation_id:"different"}}
  const f = fixture([wake,claim,{...proposal,response:wrongMode}])
  await expect(f.bots.run(f.job,async ()=>"Please review")).rejects.toThrow("attribution")
  expect(()=>f.board.agentProposal(operation)).toThrow()
  f.done()
  const other = fixture([wake,{...claim,response:{...first,dispatch:{...first.dispatch,fork_id:"different"}}}])
  await expect(other.bots.run(other.job,async ()=>"Please review")).rejects.toThrow("fork")
  expect(other.board.read("personal")).toHaveLength(2)
  other.done()
})

test("approval rechecks the reviewer after the receipt replay and rolls back a conflicting publication",async () => {
  const f = fixture([wake,claim,proposal,proposal,proposal])
  await f.bots.run(f.job,async ()=>"Please review")
  f.reviewAs("user:reviewer")
  const pending = f.bots.approveAgent(operation)
  f.reviewAs("user:other")
  await expect(pending).rejects.toThrow("Changed authority")
  expect(f.board.agentProposal(operation).approver).toBeNull()
  f.board.reply("personal","agent-"+operation,"Different","member")
  await expect(f.bots.approveAgent(operation)).rejects.toThrow("conflict")
  expect(f.board.agentProposal(operation).approver).toBeNull()
  expect(f.board.read("personal").map(message=>message.text)).not.toContain("Please review")
  f.done()
})

test("a replacement worker finishes while a crashed worker is still holding its obsolete dispatch",async () => {
  const running = {...wake,response:{...wake.response as object,attempt:1,phase:{Running:1}}}
  const f = fixture([wake,claim,running,at(300015),at(300020)])
  const started = Promise.withResolvers<void>(), finish = Promise.withResolvers<string>()
  const old = f.bots.run(f.job,()=>{started.resolve();return finish.promise})
  await started.promise
  const replacement = f.restart()
  expect(await replacement.run(f.job,async ()=>"Please review")).toBe(true)
  finish.resolve("Stale")
  await expect(old).rejects.toThrow("Stale watcher")
  expect(f.board.agentProposal(operation).receipt.dispatch.attempt).toBe(2)
  expect(f.board.read("personal")).toHaveLength(2)
  f.done()
})
