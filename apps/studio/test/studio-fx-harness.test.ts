import { Database } from "bun:sqlite"
import { expect, test } from "bun:test"
import { mkdtempSync, rmSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { agentDefinition, projectAgents } from "../scripts/agent-admission.ts"
import { StudioBoard } from "../scripts/studio-board.ts"
import { FxHarnessAdapter, type FxHost } from "../scripts/studio-fx-harness.ts"
import { StudioBots, type BotAccess } from "../worker/studio-bots.ts"
import { withStudioTools } from "../worker/studio-mcp.ts"

const workspace = {orgId:"org",environmentId:"dev"}
const room = {...workspace,room:"help"}
const scope = {...room,permissions:["read","claim","reply","proposal"] as const}
const catalog = {pages:[],tools:projectAgents("",agentDefinition().tools.filter(t=>t.source === "board"),false).remote}
const usage = {inputTokens:9,outputTokens:4,cacheReadTokens:3,cacheWriteTokens:2}
const turn = ["bot","root","root"] as const

function fixture(db = new Database(":memory:"),clock = Date.now) {
  const board = new StudioBoard(db,room,clock)
  board.post("root","Review","member")
  const access:BotAccess = {
    installation:{...scope,kind:"personal",bot:"helper",id:"bot",human:"sam",grant:"grant",
      revision:"1",catalogDigest:"native",enabled:true},
    actor:{...scope,kind:"human",subject:"sam",approved:true},
    delegation:{...scope,installation:"bot",id:"grant",human:"sam",active:true},
    policy:{...scope,optedIn:true},catalogDigest:"native",
  }
  const bots = new StudioBots(board,()=>access)
  const revoked = new AbortController()
  const token = crypto.randomUUID(), provider = crypto.randomUUID(), cookie = "session="+crypto.randomUUID()
  const native = withStudioTools({async fetch(request) {
    if (new URL(request.url).pathname === "/v1/definitions")
      return Response.json({scope:workspace,admitted:true,version:1,receiptSha256:"a".repeat(64),
        artifacts:[{scope:workspace,kind:"entity",payload:{objectType:{name:"sample.Item",properties:[],links:[]}}}]})
    return Response.json({jsonrpc:"2.0",id:1,result:{tools:[],catalogDigest:"native"}})
  }},catalog,request=>request.headers.get("authorization")==="Bearer "+token ? {bots,installation:"bot"} : undefined)
  const prompts:{id:string; messageId:string; text:string; kind:string}[] = []
  const mock = {
    response:JSON.stringify({reply:"Ready",proposal:"Apply change"}),
    repeated:false,closed:0,requests:0,
    async run(_signal:AbortSignal) {},
  }
  const host:FxHost = {
    origin:"https://norn-host",
    async delegate(binding) {
      expect(binding).toMatchObject({...room,threadId:"root",installationId:"bot",kind:access.installation.kind})
      return {token,expiresAt:Date.now()+60_000,revoked:revoked.signal}
    },
    containsSecret:value=>value.includes(provider) || value.includes(cookie),
    async fetch(request) {
      mock.requests++
      expect(request.url).toBe("https://norn-host/v1/mcp?orgId=org&environmentId=dev")
      expect(request.redirect).toBe("error")
      expect(Array.from(request.headers.keys()).sort()).toEqual(["accept","authorization","content-type"])
      expect(request.headers.has("cookie")).toBeFalse()
      expect(request.headers.get("authorization")).toBe("Bearer "+token)
      return native.fetch(request)
    },
    createAgent({tools,name},binding) {
      expect(tools.map(t=>t.name)).toEqual(["norn_board_read"])
      return {
        async close() { mock.closed++ },
        session(id) {
          expect(name).toBe(id)
          let stream:ReadableStream<Uint8Array>
          return {
            stream:()=>stream,
            prompt(text,{signal,messageId}) {
              prompts.push({id,messageId,text,kind:binding.kind})
              expect(()=>board.claimReadyTask("root","other")).toThrow("Task unavailable")
              const events = [
                {type:"text_delta",delta:"Discard",messageId:"earlier"},
                {type:"tool_end",name:"norn_board_read",isError:false,content:cookie,messageId},
                {type:"text_delta",delta:mock.response,messageId},
                {type:"turn_end",stopReason:"end_turn",messageId},
              ]
              stream = new Response(events.map(event=>JSON.stringify(event)+"\n").join("")).body!
              return {
                readable:mock.repeated ? new Response("").body! : stream,
                result:(async () => {
                  expect(await tools[0]!.execute()).toContain(text)
                  await mock.run(signal)
                  return {messageId,stopReason:"end_turn",usage,...(mock.repeated ? {repeated:true as const} : {})}
                })(),
              }
            },
          }
        },
      }
    },
  }
  const adapter = new FxHarnessAdapter(bots,host,5)
  const proposals = () => db.query("SELECT * FROM board_proposal").all()
  const sessions = () => db.query("SELECT * FROM board_turn").all()
  const released = () => expect(db.query("SELECT * FROM board_lease").all()).toEqual([])
  return {board,bots,access,db,adapter,host,prompts,mock,revoked,proposals,sessions,released,token,cookie,provider}
}

test("a delegated turn reads scoped MCP, publishes once and returns a human confirmation receipt",async () => {
  const f = fixture()
  const result = await f.adapter.run(...turn)
  expect(result).toMatchObject({replayed:false,calls:[{name:"norn_board_read",isError:false}],usage})
  if (result.replayed) throw Error("Unexpected replay")
  expect(result.receipt).toBeString()
  expect(f.board.read("root")[1]).toMatchObject({text:"Ready",author:"helper via sam"})
  expect(f.proposals()).toEqual([expect.objectContaining({proposal:"Apply change",receipt:result.receipt,
    attribution:JSON.stringify({bot:"helper",via:"sam",display:"helper via sam"})})])
  expect(f.sessions()).toEqual([expect.objectContaining({session:result.fxSessionId,operation:result.messageId,done:1})])
  expect(f.mock.requests).toBe(4)
  f.released()
  expect((await f.adapter.run(...turn)).replayed).toBeTrue()
  f.board.reply("root","next","More","member")
  expect((await f.adapter.run("bot","root","next")).fxSessionId).toBe(result.fxSessionId)
  expect(f.prompts.map(p=>p.text)).toEqual(["Review","More"])
  expect(f.mock.closed).toBe(2)
})

test("reopening after interruption restores the session and retrieves a finished turn without resending",async () => {
  const dir = mkdtempSync(join(tmpdir(),"fx-"))
  const path = join(dir,"board.sqlite")
  let db = new Database(path)
  try {
    const first = fixture(db)
    first.mock.run = async () => { throw Error("interrupted") }
    await expect(first.adapter.run(...turn)).rejects.toThrow("interrupted")
    expect(first.sessions()).toEqual([expect.objectContaining({session:first.prompts[0]!.id,done:0})])
    first.released()
    db.close()
    const next = fixture(db = new Database(path))
    next.mock.repeated = true
    await next.adapter.run(...turn)
    expect(next.prompts).toEqual(first.prompts)
    db.close()
    const last = fixture(db = new Database(path))
    expect((await last.adapter.run(...turn)).replayed).toBeTrue()
    expect(last.prompts).toEqual([])
    expect(last.proposals()).toHaveLength(1)
    expect(last.board.read("root")).toHaveLength(2)
    last.released()
  } finally { db.close(); rmSync(dir,{recursive:true}) }
})

test("revoked, expired and cookie credentials never reach the runner or MCP",async () => {
  for (const mode of ["disabled","expired","cookie","revoked"]) {
    const f = fixture()
    if (mode === "disabled") f.access.delegation!.active = false
    if (mode === "revoked") f.revoked.abort()
    if (mode === "cookie" || mode === "expired") f.host.delegate = async () => ({
      token:mode === "cookie" ? f.cookie : f.token,expiresAt:Date.now()+(mode === "cookie" ? 5000 : -1),
      revoked:f.revoked.signal})
    await expect(f.adapter.run(...turn)).rejects.toThrow()
    expect(f.mock.requests).toBe(0)
    expect(f.prompts).toEqual([])
    f.released()
  }
})

test("revocation signals and authority changes abort running turns and fence late results",async () => {
  for (const mode of ["signal","grant","late"]) {
    const f = fixture()
    f.mock.run = async signal => {
      if (mode === "signal") f.revoked.abort()
      else f.access.delegation!.active = false
      if (mode === "late") return
      if (!signal.aborted) await new Promise(resolve=>signal.addEventListener("abort",resolve,{once:true}))
      expect(signal.aborted).toBeTrue()
    }
    await expect(f.adapter.run(...turn)).rejects.toThrow()
    expect(f.mock.closed).toBe(1)
    expect(f.proposals()).toEqual([])
    expect(f.board.read("root")).toHaveLength(1)
    f.released()
  }
})

test("lease renewal excludes a second runner across the original expiry",async () => {
  let now = 0
  const renewed = Promise.withResolvers<void>()
  const f = fixture(undefined,()=>{
    if (now === 200_000) renewed.resolve()
    return now
  })
  const other = new FxHarnessAdapter(f.bots,f.host)
  f.mock.run = async () => {
    now = 200_000
    await renewed.promise
    now = 310_000
    await expect(other.run(...turn)).rejects.toThrow("Task unavailable")
    expect(f.sessions()).toEqual([expect.objectContaining({token:f.db.query<{token:string},[]>(
      "SELECT token FROM board_lease").get()!.token})])
  }
  await f.adapter.run(...turn)
  expect(f.prompts).toHaveLength(1)
  f.released()
})

test("a replacement lease fences a late worker even for the same installation",async () => {
  let now = 0
  const f = fixture(undefined,()=>now)
  f.mock.run = async () => {
    now = 310_000
    f.board.claimReadyTask("root","bot")
  }
  await expect(f.adapter.run(...turn)).rejects.toThrow()
  expect(()=>f.board.claimReadyTask("root","other")).toThrow()
  expect(f.board.read("root")).toHaveLength(1)
  expect(f.proposals()).toEqual([])
})

test("proposal conflict rolls back the reply and completion together",async () => {
  const f = fixture()
  f.mock.run = async () => {
    f.bots.dispatch("bot","proposal").propose("root",f.prompts[0]!.messageId,"Different")
  }
  await expect(f.adapter.run(...turn)).rejects.toThrow("Proposal unavailable")
  expect(f.board.read("root")).toHaveLength(1)
  expect(f.sessions()).toEqual([expect.objectContaining({done:0})])
  f.released()
})

test("workspace sessions use a service actor and keep host secrets out of prompts and storage",async () => {
  const f = fixture()
  f.access.installation = {...scope,id:"bot",kind:"workspace",bot:"helper",service:"worker",
    enabled:true,revision:"1",catalogDigest:"native"}
  f.access.actor = {...scope,kind:"service",subject:"worker",approved:true}
  delete f.access.delegation
  const result = await f.adapter.run(...turn)
  expect(f.prompts[0]?.kind).toBe("workspace")
  expect(f.board.read("root")[1]?.author).toBe("helper")
  const published = JSON.stringify([result,f.prompts,f.sessions(),f.proposals(),f.board.read("root")])
  for (const secret of [f.cookie,f.provider,f.token]) expect(published).not.toContain(secret)
})

test("secret echoes, malformed replies and ungranted replies cannot publish",async () => {
  for (const mode of ["cookie","provider","token","malformed","permission"] as const) {
    const f = fixture()
    if (mode === "malformed") f.mock.response = "{"
    else if (mode === "permission") f.access.policy.permissions = ["read","proposal","claim"]
    else f.mock.response = JSON.stringify({reply:"Fine",proposal:f[mode]})
    await expect(f.adapter.run(...turn)).rejects.toThrow()
    expect(f.proposals()).toEqual([])
    expect(f.board.read("root")).toHaveLength(1)
    f.released()
  }
})

test("a host credential in room text is withheld from the model",async () => {
  const f = fixture()
  f.board.reply("root","private",f.provider,"member")
  await expect(f.adapter.run("bot","root","private")).rejects.toThrow("Unsafe turn content")
  expect(f.prompts).toEqual([])
  expect(JSON.stringify(f.sessions())).not.toContain(f.provider)
  f.released()
})

test("a new installation revision starts with an isolated session",async () => {
  const f = fixture()
  const first = await f.adapter.run(...turn)
  f.access.installation.revision = "2"
  f.board.reply("root","next","More","member")
  const second = await f.adapter.run("bot","root","next")
  expect(second.fxSessionId).not.toBe(first.fxSessionId)
  expect(f.sessions()).toHaveLength(2)
})
