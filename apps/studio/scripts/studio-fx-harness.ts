import { createHash } from "node:crypto"
import { boardValueLimit, type Room } from "./studio-board.ts"
import type { StudioBots } from "../worker/studio-bots.ts"

type FxUsage = {inputTokens?:number; outputTokens?:number; cacheReadTokens?:number; cacheWriteTokens?:number}
type FxSession = {
  stream():ReadableStream<Uint8Array>
  prompt(input:string,options:{messageId:string; signal:AbortSignal}):{
    readable:ReadableStream<Uint8Array>
    result:Promise<{messageId:string; stopReason:string; usage?:FxUsage; repeated?:true}>
  }
}
type FxAgent = {
  session(id:string):FxSession
  close():Promise<void>
}
type Binding = Room & {installationId:string; threadId:string; kind:"workspace"|"personal"; identity:string}
type Grant = {token:string; expiresAt:number; revoked:AbortSignal}

export interface FxHost {
  origin:string
  delegate(binding:Binding,signal:AbortSignal):Promise<Grant>
  fetch(request:Request):Promise<Response>
  createAgent(options:{
    name:string
    instructions:string
    tools:{name:string; description:string; inputSchema:{type:"object"; additionalProperties:false}
      idempotent:true; execute:()=>Promise<string[]>}[]
  },binding:Binding):FxAgent
  containsSecret(value:string):boolean
}

function newSession() {
  const alphabet = "0123456789ABCDEFGHJKMNPQRSTVWXYZ"
  const time = Date.now().toString(32).padStart(10,"0").replace(/./g,c=>alphabet[parseInt(c,32)]!)
  return "wrun_"+time+Array.from(crypto.getRandomValues(new Uint8Array(16)),n=>alphabet[n & 31]).join("")
}

function digest(...parts:string[]) {
  return createHash("sha256").update(JSON.stringify(parts)).digest("hex")
}

function record(value:unknown):value is Record<string,unknown> {
  return !!value && typeof value === "object" && !Array.isArray(value)
}

function scopedMcp(host:FxHost,origin:string,binding:Binding,grant:Grant,signal:AbortSignal,check:()=>void) {
  const {orgId,environmentId,room,threadId:thread} = binding
  const url = new URL("/v1/mcp",origin)
  url.search = new URLSearchParams({orgId,environmentId}).toString()
  const clean = (value:unknown) => {
    if (typeof value !== "string" || !value.trim() || value.length > boardValueLimit || value.includes("\0") ||
        value.includes(grant.token) || /\b(?:cookie|authorization|api[_-]?key)\s*[:=]|\bbearer\s+\S/i.test(value) ||
        host.containsSecret(value)) throw Error("Unsafe turn content")
    return value
  }
  async function rpc(method:string,params:unknown) {
    check()
    const request = new Request(url,{method:"POST",redirect:"error",credentials:"omit",cache:"no-store",signal,
      headers:{authorization:"Bearer "+grant.token,"content-type":"application/json",accept:"application/json"},
      body:JSON.stringify({jsonrpc:"2.0",id:1,method,params})})
    const response = await host.fetch(request)
    if (response.status !== 200 || response.redirected) throw Error("Unavailable MCP endpoint")
    const body:unknown = await response.json()
    check()
    if (!record(body) || body.jsonrpc !== "2.0" || body.id !== 1 || body.error || !record(body.result) ||
        body.result.isError) throw Error("Unavailable MCP result")
    return body.result
  }
  const name = "norn_board_read"
  async function discover() {
    const {boardTools,catalogDigest} = await rpc("tools/list",{limit:100})
    if (!Array.isArray(boardTools) || !boardTools.includes(name) || typeof catalogDigest !== "string" || !catalogDigest)
      throw Error("Unavailable board tools")
    return catalogDigest
  }
  async function read(catalogDigest:string) {
    const {structuredContent} = await rpc("tools/call",{name,arguments:{room,thread},catalogDigest})
    if (!record(structuredContent) || !Array.isArray(structuredContent.messages)) throw Error("Unavailable board")
    return structuredContent.messages.map((item:unknown) => {
      if (!record(item) || item.thread !== thread || typeof item.id !== "string") throw Error("Wrong thread")
      return {id:item.id,text:clean(item.text)}
    })
  }
  return {name,discover,read,clean}
}

async function* events(stream:ReadableStream<Uint8Array>,messageId:string,signal:AbortSignal) {
  const reader = stream.getReader()
  const decoder = new TextDecoder()
  const cancel = () => { void reader.cancel() }
  signal.addEventListener("abort",cancel,{once:true})
  let buffer = ""
  try {
    for (;;) {
      signal.throwIfAborted()
      const chunk = await reader.read()
      if (chunk.done) throw Error("Incomplete stream")
      const lines = (buffer+decoder.decode(chunk.value,{stream:true})).split("\n")
      buffer = lines.pop()!
      for (const line of lines) {
        const event:unknown = JSON.parse(line)
        if (!record(event) || event.messageId !== messageId) continue
        if (event.type === "turn_end") {
          if (event.stopReason !== "end_turn") throw Error("Incomplete turn")
          return
        }
        yield event
      }
    }
  } finally {
    signal.removeEventListener("abort",cancel)
    await reader.cancel()
  }
}

async function output(session:FxSession,prompt:string,messageId:string,signal:AbortSignal,clean:(value:unknown)=>string) {
  const turn = session.prompt(prompt,{messageId,signal})
  const result = await turn.result
  if (result.stopReason !== "end_turn" || result.messageId !== messageId) throw Error("Incomplete turn")
  signal.throwIfAborted()
  const stream = result.repeated ? session.stream() : turn.readable
  let text = ""
  const calls:{name:string; isError:boolean}[] = []
  for await (const event of events(stream,messageId,signal)) {
    if (event.type === "tool_end") {
      calls.push({name:clean(event.name),isError:event.isError === true})
      text = ""
    }
    if (event.type === "text_delta" && typeof event.delta === "string") text += event.delta
    if (text.length > 12 * boardValueLimit) throw Error("Oversized turn")
  }
  let value:unknown
  try { value = JSON.parse(text) } catch { throw Error("Invalid turn") }
  if (!record(value) || (!("reply" in value) && !("proposal" in value))) throw Error("Invalid turn")
  const reply = "reply" in value ? clean(value.reply) : undefined
  const proposal = "proposal" in value ? clean(value.proposal) : undefined
  const usage:FxUsage = {}
  for (const key of ["inputTokens","outputTokens","cacheReadTokens","cacheWriteTokens"] as const) {
    const count = result.usage?.[key]
    if (count === undefined) continue
    if (!Number.isSafeInteger(count) || count < 0) throw Error("Invalid usage")
    usage[key] = count
  }
  return {reply,proposal,calls,usage}
}

export class FxHarnessAdapter {
  private readonly origin:string

  constructor(private bots:StudioBots,private host:FxHost,private heartbeatMs = 10_000) {
    const url = new URL(host.origin)
    this.origin = url.origin
    if (url.protocol !== "https:" || url.origin !== host.origin || !Number.isSafeInteger(heartbeatMs) ||
        heartbeatMs < 1 || heartbeatMs > 60_000) throw Error("Invalid harness configuration")
  }

  async run(installationId:string,threadId:string,sourceId:string) {
    const {bots,host} = this
    const {board} = bots
    const {identity,attribution} = bots.discover(installationId)
    const binding:Binding = {...board.scope,installationId,threadId,identity,
      kind:attribution.via === null ? "workspace" : "personal"}
    const authority = digest(this.origin,identity)
    const messageId = digest(authority,threadId,sourceId)
    const claim = bots.dispatch(installationId,"claim")
    if (identity !== claim.identity) throw Error("Changed authority")
    let lease = claim.claim(threadId)
    let completed = false
    const stop = new AbortController()
    const authorize = () => {
      if (bots.discover(installationId).identity !== identity) throw Error("Changed authority")
    }
    const current = () => {
      authorize()
      const state = board.bindTurn(lease,authority,messageId,newSession)
      lease = state.lease
      return state
    }
    const timer = setInterval(() => {
      try { current() } catch (error) { stop.abort(error) }
    },this.heartbeatMs)
    try {
      const {session:fxSessionId,done} = current()
      if (done) return {fxSessionId,messageId,replayed:true} as const
      const grant = {...await host.delegate(Object.freeze(binding),stop.signal)}
      const ttl = grant.expiresAt - Date.now()
      if (typeof grant.token !== "string" || !/^[\w.~-]+$/.test(grant.token) || host.containsSecret(grant.token) ||
          !Number.isSafeInteger(ttl) || ttl <= 0 || ttl > 900_000)
        throw Error("Invalid delegation")
      const signal = AbortSignal.any([stop.signal,grant.revoked,AbortSignal.timeout(ttl)])
      signal.addEventListener("abort",()=>clearInterval(timer),{once:true})
      const check = () => {
        signal.throwIfAborted()
        if (Date.now() >= grant.expiresAt) throw Error("Expired delegation")
        authorize()
      }
      const mcp = scopedMcp(host,this.origin,binding,grant,signal,check)
      const catalog = await mcp.discover()
      const source = (await mcp.read(catalog)).find(item=>item.id === sourceId)
      if (!source) throw Error("Unavailable message")
      check()
      current()
      const agent = host.createAgent({
        name:fxSessionId,
        instructions:'Return only JSON with a "reply" string, a "proposal" string for human confirmation, or both.',
        tools:[{name:mcp.name,description:"Read this thread",inputSchema:{type:"object",additionalProperties:false},
          idempotent:true,execute:async () => (await mcp.read(catalog)).map(item=>item.text)}],
      },binding)
      const execute = async () => {
        try {
          check()
          return await output(agent.session(fxSessionId),source.text,messageId,signal,mcp.clean)
        } finally { await agent.close() }
      }
      const {reply,proposal,calls,usage} = await execute()
      if (await mcp.discover() !== catalog) throw Error("Changed catalog")
      check()
      let receipt:string|undefined
      const send = reply && bots.dispatch(installationId,"reply")
      const propose = proposal && bots.dispatch(installationId,"proposal")
      if ((send && send.identity !== identity) || (propose && propose.identity !== identity)) throw Error("Changed authority")
      board.completeTurn(lease,fxSessionId,messageId,() => {
        if (send) send.reply(threadId,messageId,reply)
        if (propose) receipt = propose.propose(threadId,messageId,proposal).receipt
      })
      completed = true
      return {fxSessionId,messageId,replayed:false,calls,usage,receipt} as const
    } finally {
      clearInterval(timer)
      stop.abort()
      if (!completed) board.releaseLease(lease)
    }
  }
}
