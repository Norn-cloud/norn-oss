import { scopedPath } from "../exact/installed.ts"
import type { ExecutorOptions } from "./studio-executor.ts"
import { connectorGateway } from "../exact/connectors.ts"
import type { installedCatalog } from "../exact/installed-views.ts"
import { boardTool } from "./studio-board-mcp.ts"

export type Data = Record<string,unknown>
export const record = (v:unknown):v is Data => !!v && typeof v === "object" && !Array.isArray(v)
export function refuse():never { throw Error("Unavailable executor operation") }
export class OutcomeChoiceRequired extends Error {
  constructor() { super("Outcome choice required") }
}
export type Outcome = "closed" | {open:string}
type Send = (path:string,body?:Data)=>Promise<Data>

class RouteUnavailable extends Error {
  readonly code: unknown
  constructor(code:unknown) {
    super("Unavailable route")
    this.code = code
  }
}

async function refusedCode(response:Response) {
  if (response.status !== 400 || !response.headers.get("content-type")?.includes("application/json")) {
    await response.body?.cancel()
    return null
  }
  const answer:unknown = await response.json().catch(()=>null)
  return record(answer) && record(answer.refusal) ? answer.refusal.code : null
}

function outcomeBody(outcome:unknown):Outcome|undefined {
  if (outcome === undefined) return
  if (outcome === "closed") return "closed"
  if (record(outcome) && Object.keys(outcome).length === 1 && typeof outcome.open === "string" &&
      outcome.open.trim() && outcome.open.length <= 240) return {open:outcome.open}
  refuse()
}

async function saveAction(send:Send,route:string,call:Data,outcome:unknown) {
  const chosen = outcomeBody(outcome)
  try { return await send(route,chosen === undefined ? call : {...call,outcome:chosen}) }
  catch(error) {
    if (error instanceof RouteUnavailable && error.code === "action.outcome_choice_required" && chosen === undefined)
      throw new OutcomeChoiceRequired()
    throw error
  }
}

type Installed = ReturnType<typeof installedCatalog>
type Tool = Data & {name:string}
type Execute = (input:Data,key:string,outcome?:unknown)=>Promise<unknown>
type Entry = {
  path:string
  summary:string
  inputSchema:Data
  outputSchema:Data
  requiresConfirmation:boolean
  authorize?:(input:Data)=>Promise<void>
  run:Execute
}

export const schema = (properties:Data,required = Object.keys(properties)) =>
  ({type:"object",properties,required,additionalProperties:false})
const valid = (value:unknown):value is string => typeof value === "string" &&
  /^[A-Za-z_$][\w$]*$/.test(value) && !["constructor","prototype","__proto__"].includes(value)
const qualified = (value:unknown):value is string => typeof value === "string" &&
  value.split(".").length === 2 && value.split(".").every(valid)

function studioOutput(name:string) {
  const text = {type:"string"}, number = {type:"number"}
  const list = (items:Data) => ({type:"array",items})
  const links = list(schema({label:text,targetType:text}))
  const optional = {type:["string","null"]}
  const message = schema({id:text,thread:text,text,author:text,state:optional,review:optional},
    ["id","thread","text","state","review"])
  switch (name) {
    case "norn_pages": return schema({pages:list(schema({id:text,owner:text}))})
    case "norn_order_metrics": return schema({currency:text,total:number,received:number,outstanding:number,openOrders:number})
    case "norn_search_types": return schema({results:list(text),matched:number})
    case "norn_type_detail": return schema({id:text,fieldCount:number,incoming:links,outgoing:links})
    case "norn_board_read": return schema({messages:list(message)})
    case "norn_board_wait": return schema({message:{anyOf:[message,{type:"null"}]}})
    case "norn_board_claim": return schema({thread:text,owner:text,token:text,expires:number})
    case "norn_board_proposal": return schema({decision:{const:"proposal"},confirmationRequired:{const:true},
      thread:text,proposal:text,receipt:text,attribution:schema({bot:text,via:optional,display:text})},
      ["decision","confirmationRequired","thread","proposal","receipt"])
    default: return refuse()
  }
}

async function connections(gateway?:Send) {
  const links = new Map<string,string[]>()
  if (!gateway || !connectorGateway(await gateway("/api/connectors/status"))?.linked) return links
  const {apps,accounts,links:rows} = await gateway("/api/connectors/inventory")
  if (!Array.isArray(apps) || !Array.isArray(accounts) || !Array.isArray(rows)) refuse()
  for (const app of apps) {
    if (!record(app) || typeof app.id !== "string" || links.has(app.id)) refuse()
    const ids = rows.filter(row=>record(row) && row.app === app.id && typeof row.account === "string" && row.account &&
      accounts.some(a=>record(a) && a.id === row.account)).map(row=>row.account as string)
    if (ids.length) links.set(app.id,ids.sort())
  }
  return links
}

type Session = {
  request:Request
  host:{fetch(request:Request):Promise<Response>}
  id:unknown
  headers:HeadersInit
  org:string
  env:string
  base:{tools:Tool[];catalogDigest:string}
  extra:Tool[]
  defs:Installed|null
  studio:(target:string,input:Data)=>Promise<unknown>
  options:ExecutorOptions
}

export async function projectExecutor(session:Session) {
  const {request,host,id,headers,org,env,base,extra,defs,studio,options} = session
  const url = new URL(request.url)
  const query = url.searchParams.toString()
  const {connectors} = options
  const send = async (path:string,body?:Data) => {
    request.signal.throwIfAborted()
    const init:RequestInit = {headers,redirect:"error",cache:"no-store",signal:request.signal,
      ...(body ? {method:"POST",body:JSON.stringify(body)} : {})}
    const response = path.startsWith("/api/connectors/") && connectors ?
      await connectors(request,path,{...init,headers:{"x-norn-expected-org":org,"x-norn-expected-env":env}}) :
      await host.fetch(new Request(url.origin+scopedPath(path,query),init))
    if (response.status !== 200 || response.redirected || !response.headers.get("content-type")?.includes("application/json"))
      throw new RouteUnavailable(await refusedCode(response))
    const data:unknown = await response.json()
    if (!record(data)) throw Error("Invalid host response")
    return data
  }
  const invoke = async (target:string,input:Data) => {
    if (extra.some(t=>t.name === target)) return studio(target,input)
    const data = await send("/v1/mcp",{jsonrpc:"2.0",id,method:"tools/call",
      params:{name:target,arguments:input,catalogDigest:base.catalogDigest}})
    if (data.jsonrpc !== "2.0" || data.id !== id || data.error !== undefined || !record(data.result) ||
        data.result.isError !== false || !record(data.result.structuredContent)) throw Error("Native tool refused")
    return data.result.structuredContent
  }
  return catalog(defs,base.tools,extra,send,invoke,connectors ? send : undefined)
}

async function catalog(defs:Installed|null,native:Tool[],extra:Tool[],send:Send,
  invoke:(name:string,input:Data)=>Promise<unknown>,gateway?:Send) {
  const entries = new Map<string,Entry>()
  function add(entry:Entry) {
    if (entries.has(entry.path)) refuse()
    entries.set(entry.path,entry)
  }
  const artifacts = defs?.artifacts.map(row=>record(row.artifact) ? row.artifact : row) ?? []
  const extended = artifacts.flatMap(({payload})=>{
    const ext = record(payload) && record(payload.extensions) && payload.extensions["norn.v2/1.0.0"]
    return record(payload) && record(ext) ? [{payload,ext}] : []
  })
  const personal = new Set(extended.flatMap(({ext:{object}})=>record(object) && record(object.properties) ?
    Object.entries(object.properties).flatMap(([name,property])=>
      record(property) && property.personal ? [object.name+"."+name] : []) : []))
  const actions = extended.flatMap(({payload,ext})=>{
    if (!record(ext.action)) return []
    const action = ext.action
    if (!record(action.contract) || action.contract.actionId !== payload.actionId || !qualified(payload.actionId)) refuse()
    return [{action,payload,id:payload.actionId}]
  })
  for (const tool of [...native,...extra]) {
    const {name,annotations} = tool
    if (actions.some(a=>a.id === name)) continue
    const id = boardTool(name) ? "board."+name.slice(11) : extra.includes(tool) ? "studio."+name.slice(5) :
      qualified(name) ? name : "cell."+name
    if (!qualified(id)) continue
    const hints = record(annotations) ? annotations : {}
    const requiresConfirmation = tool.requiresConfirmation === true || tool.confirmationRequired === true || hints.requiresConfirmation === true ||
      hints.destructiveHint === true || hints.openWorldHint === true || hints.readOnlyHint !== true ||
      (record(tool._meta) && tool._meta.requiresConfirmation === true)
    add({path:"tools."+id,summary:String(tool.description ?? tool.title ?? name).slice(0,240),
      inputSchema:record(tool.inputSchema) ? tool.inputSchema : {type:"object"},
      outputSchema:extra.includes(tool) ? studioOutput(name) : record(tool.outputSchema) ? tool.outputSchema : {type:"object"},
      requiresConfirmation,run:input=>invoke(name,input)})
  }
  const connected = actions.some(({action})=>Array.isArray(action.commands) && action.commands.length) ?
    await connections(gateway).catch(()=>new Map<string,string[]>()) : new Map<string,string[]>()
  const bindings = new Map<string,string[]>()
  const ready = async (app:string) => {
    const accounts = connected.get(app)
    if (!gateway || !accounts) return false
    if (bindings.has(app)) return true
    const {requirements} = await gateway("/api/connectors/apps/"+app+"/accounts")
    if (!Array.isArray(requirements) || !requirements.length || !requirements.every(r=>record(r) &&
        r.state === "connected" && typeof r.account === "string" && accounts.includes(r.account) &&
        typeof r.requirement === "string" && r.requirement)) return false
    bindings.set(app,requirements.map(r=>JSON.stringify([r.requirement,r.account,r.permissions ?? []])).sort())
    return true
  }
  const aliases = new Map<string,Entry[]>()
  for (const {action,payload,id} of actions) {
    if (!record(payload.inputSchema) || !record(action.contract) || !Array.isArray(action.contract.bindings) ||
        action.preflightOnly || action.acceptReceipt) continue
    const inputs = Object.keys(record(action.inputSchema) ? action.inputSchema : {})
    if (action.contract.bindings.some(b=>record(b) && inputs.some(name=>personal.has(b.objectType+"."+name)))) continue
    const commands = action.commands ?? []
    if (!Array.isArray(commands)) refuse()
    const paths:string[] = []
    for (const command of commands) {
      if (!record(command) || typeof command.connector !== "string" || !valid(command.operation)) refuse()
      const connector = artifacts.find(a=>a.kind === "connector" && a.artifactId === command.connector)
      const app = connector?.name ?? command.connector
      if (!valid(app)) continue
      if (!await ready(app).catch(()=>false)) continue
      paths.push(app+"."+command.operation)
    }
    if (paths.length !== commands.length) continue
    const route = "/v2/actions/"+id
    const authorize = async (args:Data) => {
      if (!record(args.ids) || !record(args.input) || Object.keys(args).length !== 2) refuse()
      const {claims} = await send(route+"/capability",{...args,idempotencyKey:crypto.randomUUID()})
      if (!record(claims) || claims.decision !== "allow" || claims.actionId !== id) refuse()
    }
    const ids = Object.fromEntries(action.contract.bindings.map(binding=>{
      if (!record(binding) || !valid(binding.name)) refuse()
      return [binding.name,crypto.randomUUID()]
    }))
    try { await authorize({ids,input:{}}) } catch { continue }
    const title = typeof payload.description === "string" ? payload.description.slice(0,160) : id
    const entry:Entry = {path:"tools."+id,summary:title+(paths.length ? " dispatches "+paths.join(", ") : ""),
      inputSchema:payload.inputSchema,outputSchema:schema({receiptHash:{type:"string"},
        output:record(payload.outputSchema) ? payload.outputSchema : {type:"object"}}),
      requiresConfirmation:true,authorize,async run(args,idempotencyKey,outcome) {
        const result = await saveAction(send,route,{...args,idempotencyKey},outcome)
        if (result.ok !== true || !record(result.output) || typeof result.receiptHash !== "string" ||
            !/^sha256:[a-f0-9]{64}$/.test(result.receiptHash)) refuse()
        return {receiptHash:result.receiptHash,output:result.output}
      }}
    add(entry)
    for (const id of paths) {
      const path = "tools."+id
      aliases.set(path,[...aliases.get(path) ?? [],entry])
    }
  }
  for (const [path,items] of aliases) {
    if (items.length === 1 && !entries.has(path)) add({...items[0]!,path})
  }
  for (const {id,limit,columns} of defs?.views.values() ?? []) {
    if (!qualified(id)) continue
    const run = async (input:Data) => {
      const count = input.limit ?? limit
      if (Object.keys(input).some(k=>k !== "limit") || typeof count !== "number" ||
          !Number.isSafeInteger(count) || count < 1 || count > limit) refuse()
      const result = await send("/v1/views/"+id+"?limit="+count)
      if (result.viewId !== id || !Array.isArray(result.rows) || result.rows.length > count ||
          result.rows.some(row=>!record(row) || Object.keys(row).some(k=>!columns.some(c=>c.name === k)))) refuse()
      const withheld = result.withheld ?? []
      if (!Array.isArray(withheld) || withheld.some(k=>!columns.some(c=>c.name === k))) refuse()
      return {rows:result.rows,withheld}
    }
    try { await run({limit:1}) } catch { continue }
    add({path:"tools."+id,summary:"Read "+id,requiresConfirmation:false,
      inputSchema:schema({limit:{type:"integer",minimum:1,maximum:limit}},[]),
      outputSchema:schema({rows:{type:"array",items:schema(Object.fromEntries(columns.map(c=>[c.name,{}])),[])},withheld:{type:"array",items:{type:"string"}}}),run})
  }
  return {entries,bindings:[...bindings]}
}
