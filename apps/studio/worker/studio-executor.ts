import { projectConfirmation, type Confirmation } from "../exact/studio-stream-blocks.ts"
import { OutcomeChoiceRequired, projectExecutor, record, refuse, schema, type Data, type Outcome } from "./studio-executor-catalog.ts"
import { bounded, program } from "./studio-executor-code.ts"
import type { McpFirewall } from "./mcp-firewall.ts"

const string = {type:"string",minLength:1}
const count = (maximum:number) => ({type:"integer",minimum:1,maximum})
const invocation = schema({path:string,input:{type:"object"}},["path"])
const list = (items:Data) => ({type:"array",items,minItems:1,maxItems:16})
const meta = (name:string,description:string,inputSchema:Data) => ({name,description,inputSchema})
export const executorTools = [
  meta("skills","List admitted apps and operations or read one skill.",schema({app:string,name:string},[])),
  meta("search","Find visible tools by path or description.",schema({query:{type:"string"},limit:count(50)},["query"])),
  meta("describe","Read schemas and confirmation gates for tool paths.",schema({paths:list(string)})),
  meta("call","Run independent calls in order of input. Writes pause for human approval.",
    schema({calls:{oneOf:[invocation,list(invocation)]}})),
  meta("execute","Bounded JavaScript subset. Use const, await tools.app.operation(input), tools.search, tools.describe, filter, map, find, slice, reduce and return JSON.",
    schema({code:{...string,maxLength:8192},timeoutMs:count(10000),maxCalls:count(32)},["code"])),
  meta("resume","Continue a paused operation with a human approval receipt, or decline.",
    schema({pauseId:string,decision:{enum:["approve","decline"]},approvalReceipt:string},["pauseId","decision"])),
]

type Call = {path:string;input:Data;outcome?:Outcome}
type Proposal = {proposalId:string;prompt:string;pendingCall:Call;catalogDigest:string}
export type ExecutorOptions = {
  principal:(request:Request)=>string
  connectors?:(request:Request,path:string,init:RequestInit)=>Promise<Response>
  inbox?:{
    publish:(request:Request,proposal:Proposal)=>Promise<void>
    lookup:(request:Request,proposalId:string)=>Promise<Confirmation>
    cancel:(request:Request,proposalId:string)=>Promise<void>
  }
  firewall?:McpFirewall
  quotaPrincipal?:(request:Request)=>string
}
type Journal = {call:Call;value:unknown}[]
type Job = {name:"call"|"execute";args:Data;journal:Journal}
type Pause = {job:Job;proposal:Proposal;expires:number;owner:string;quotaKey:string}
const maxGlobalPauses = 64
const maxPausesPerPrincipal = 8
const openingReason = "Open the confidential result of this approved action"
type Projection = Awaited<ReturnType<typeof projectExecutor>>
type Entries = Projection["entries"]

function integer(value:unknown,max:number) {
  return typeof value === "number" && Number.isInteger(value) && value >= 1 && value <= max ? value : refuse()
}
function fields(value:unknown,keys:string[]):asserts value is Data {
  if (!record(value) || Object.keys(value).some(k=>!keys.includes(k))) refuse()
}
function resolve(entries:Entries,path:unknown) {
  return typeof path === "string" ? entries.get(path) ?? refuse() : refuse()
}
function discovery(entries:Entries,name:string,args:unknown) {
  const available = [...entries.values()]
  if (name === "search") {
    fields(args,["query","limit"])
    if (typeof args.query !== "string" || args.query.length > 256) refuse()
    const term = args.query.trim().toLowerCase()
    return {results:available.filter(t=>(t.path+" "+t.summary).toLowerCase().includes(term))
      .slice(0,integer(args.limit ?? 12,50)).map(({path,summary,inputSchema})=>({
        path,summary,inputSummary:record(inputSchema.properties) ?
          Object.keys(inputSchema.properties).join(", ").slice(0,200) : "object",
      }))}
  }
  if (name === "describe") {
    fields(args,["paths"])
    if (!Array.isArray(args.paths) || !args.paths.length || args.paths.length > 16) refuse()
    return {tools:args.paths.map(path=>{
      const t = resolve(entries,path)
      return {path:t.path,summary:t.summary,inputSchema:t.inputSchema,outputSchema:t.outputSchema,
        requiresConfirmation:t.requiresConfirmation}
    })}
  }
  if (name !== "skills") refuse()
  fields(args,["app","name"])
  if ((args.app !== undefined && typeof args.app !== "string") ||
      (args.name !== undefined && typeof args.name !== "string")) refuse()
  const skills = available.flatMap(({path,summary,requiresConfirmation})=>{
    const [,app,name] = path.split(".")
    if ((args.app !== undefined && app !== args.app) || (args.name !== undefined && name !== args.name)) return []
    return [{app,name,path,requiresConfirmation,...(args.name ? {summary,
      usage:"await "+path+"(input)",approval:requiresConfirmation ? "Human approval required" : "Read only"} : {})}]
  })
  if (args.name !== undefined && !skills.length) refuse()
  return {skills}
}

async function digest(binding:unknown) {
  const hash = await crypto.subtle.digest("SHA-256",new TextEncoder().encode(JSON.stringify(binding)))
  return Array.from(new Uint8Array(hash),n=>n.toString(16).padStart(2,"0")).join("")
}

export class StudioExecutor {
  private pauses = new Map<string,Pause>()
  private reserved = new Map<string,string>()
  constructor(readonly options:ExecutorOptions) {}

  async open(request:Request,binding:unknown,project:()=>Promise<Projection>,confirm:()=>Promise<void>,abort:AbortController) {
    const actor = this.options.principal(request)
    if (!actor) refuse()
    const quotaKey = this.options.quotaPrincipal?.(request) || actor
    const identify = ({entries,bindings}:Projection) => digest([binding,actor,[...entries.values()],bindings])
    const projection = await project()
    const catalogDigest = await identify(projection)
    const verify = async () => {
      abort.signal.throwIfAborted()
      await confirm()
      if (this.options.principal(request) !== actor) refuse()
      abort.signal.throwIfAborted()
    }
    await verify()
    const current = async () => {
      await verify()
      if (await identify(await project()) !== catalogDigest) refuse()
      await verify()
    }
    return {catalogDigest,call:async (name:unknown,args:unknown) => {
      if (typeof name !== "string" || !record(args)) refuse()
      bounded(args)
      if (name !== "call" && name !== "execute" && name !== "resume")
        return JSON.parse(bounded(discovery(projection.entries,name,args)))
      const resume = name === "resume" ? await this.resume(request,args,catalogDigest,actor) : undefined
      if (resume === null) return {status:"declined"}
      const job:Job = resume?.job ?? {name:name === "execute" ? "execute" : "call",args,journal:[]}
      const timeout = job.name === "execute" ? integer(job.args.timeoutMs ?? 5000,10000) : 15000
      const deadline = performance.now()+timeout
      const check = () => {
        if (performance.now() >= deadline) abort.abort()
        abort.signal.throwIfAborted()
      }
      const expired = new Promise<never>((_,reject)=>{
        abort.signal.addEventListener("abort",()=>reject(Error("Executor stopped")),{once:true})
      })
      const timer = setTimeout(()=>abort.abort(),timeout)
      try {
        const run = this.run(request,job,projection.entries,catalogDigest,current,check,actor,quotaKey,resume?.proposal)
        const result = await Promise.race([run,expired])
        check()
        const output = JSON.parse(bounded(result))
        check()
        return output
      } finally {
        clearTimeout(timer)
        abort.abort()
      }
    }}
  }

  private async resume(request:Request,args:Data,catalogDigest:string,actor:string):Promise<Pause|null> {
    fields(args,["pauseId","decision","approvalReceipt"])
    const {pauseId,decision,approvalReceipt} = args
    const {inbox} = this.options
    if (!inbox || typeof pauseId !== "string") refuse()
    this.expire()
    const pause = this.pauses.get(pauseId)
    if (!pause || pause.owner !== actor || pause.proposal.catalogDigest !== catalogDigest || pause.expires <= Date.now()) refuse()
    const {proposalId} = pause.proposal
    if (decision === "approve") {
      const block = await inbox.lookup(request,proposalId)
      const signed = block.decision
      if (!signed?.actor || !signed.key || block.id !== proposalId || signed.verdict !== "approve" ||
          !block.eligible.includes(signed.actor) || projectConfirmation(block,signed.actor).receipt !== approvalReceipt)
        refuse()
    } else if (decision !== "decline") refuse()
    if (pause.expires <= Date.now() || !this.pauses.delete(pauseId)) refuse()
    if (decision === "approve") return pause
    await inbox.cancel(request,proposalId)
    return null
  }

  private expire() {
    for (const [key,pause] of this.pauses) if (pause.expires <= Date.now()) this.pauses.delete(key)
  }

  private held(quotaKey:string) {
    let count = 0
    for (const pause of this.pauses.values()) if (pause.quotaKey === quotaKey) count++
    for (const key of this.reserved.values()) if (key === quotaKey) count++
    return count
  }

  private occupied() {
    return this.pauses.size + this.reserved.size
  }

  private async run(request:Request,job:Job,entries:Entries,catalogDigest:string,
    current:()=>Promise<void>,check:()=>void,actor:string,quotaKey:string,approved?:Proposal) {
    const {args,journal} = job
    const cap = job.name === "execute" ? integer(args.maxCalls ?? 16,32) : 16
    let index = 0
    const saved = journal.length
    const pending = new Error("Pending confirmation")
    let waiting:Call|undefined
    const step = async (position:number,call:Call) => {
      check()
      const {path,input} = call
      const previous = journal[position]
      if (previous) {
        if (bounded(previous.call) !== bounded(call)) refuse()
        return previous.value
      }
      await current()
      check()
      if (path === "tools.search" || path === "tools.describe") return discovery(entries,path.slice(6),input)
      const tool = resolve(entries,path)
      await tool.authorize?.(input)
      check()
      if (tool.requiresConfirmation && (!approved || position !== saved)) {
        waiting = call
        throw pending
      }
      const proposal = position === saved ? approved : undefined
      if (proposal && (proposal.pendingCall.path !== call.path ||
          bounded(proposal.pendingCall.input) !== bounded(call.input))) refuse()
      try {
        const value = await tool.run(input,proposal?.proposalId ?? crypto.randomUUID(),proposal?.pendingCall.outcome)
        check()
        return value
      } catch (error) {
        if (!(error instanceof OutcomeChoiceRequired) || proposal?.pendingCall.outcome !== undefined) throw error
        waiting = {path,input,outcome:{open:openingReason}}
        throw pending
      }
    }
    try {
      if (job.name === "execute") {
        fields(args,["code","maxCalls","timeoutMs"])
        if (typeof args.code !== "string") refuse()
        const run = program(args.code,async (path,input)=>{
          if (index >= cap || !record(input)) refuse()
          const call = {path,input:JSON.parse(bounded(input))}
          const position = index++
          const value = await step(position,call)
          bounded(value,1048576)
          journal[position] = {call,value}
          return value
        },check)
        const value = await run()
        await current()
        return {value}
      }
      fields(args,["calls"])
      const batch = Array.isArray(args.calls) ? args.calls : [args.calls]
      if (!batch.length || batch.length > cap) refuse()
      const calls = batch.map(item=>{
        fields(item,["path","input"])
        if (typeof item.path !== "string" || (item.input !== undefined && !record(item.input))) refuse()
        return {path:item.path,input:item.input ?? {}}
      })
      while (index < calls.length) {
        const start = index
        const gated = (i:number) => entries.get(calls[i]!.path)?.requiresConfirmation
        if (gated(index)) index++
        else while (index < calls.length && !gated(index)) index++
        await Promise.all(calls.slice(start,index).map(async (call,offset)=>{
          const position = start+offset
          if (journal[position]) return
          try {
            const value = await step(position,call)
            bounded(value)
            journal[position] = {call,value:{ok:true,value}}
          } catch (error) {
            if (error === pending) throw error
            journal[position] = {call,value:{ok:false,error:"Tool unavailable"}}
          }
        }))
      }
      await current()
      return {results:journal.map(item=>item.value)}
    } catch (error) {
      if (error !== pending || !waiting || !this.options.inbox) throw error
      this.expire()
      if (this.held(quotaKey) >= maxPausesPerPrincipal || this.occupied() >= maxGlobalPauses) refuse()
      bounded(job,2097152)
      const reservation = crypto.randomUUID(), pauseId = crypto.randomUUID(), proposalId = crypto.randomUUID()
      this.reserved.set(reservation,quotaKey)
      try {
        await current()
        check()
        const opening = waiting.outcome !== undefined
        const prompt = (opening ? "Confirm opening " : "Confirm ")+waiting.path+" · "+resolve(entries,waiting.path).summary
        const proposal = {proposalId,prompt,pendingCall:waiting,catalogDigest}
        const result = {status:"paused",pauseId,prompt,pendingCall:waiting,proposalId}
        bounded(result)
        await this.options.inbox.publish(request,structuredClone(proposal))
        check()
        this.pauses.set(pauseId,{job,proposal,expires:Date.now()+600000,owner:actor,quotaKey})
        return result
      } catch (pauseError) {
        await this.options.inbox.cancel(request,proposalId).catch(()=>undefined)
        throw pauseError
      } finally {
        this.reserved.delete(reservation)
      }
    }
  }
}
