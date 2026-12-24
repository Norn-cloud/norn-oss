import { purchasingRead, scopedPath } from "../exact/installed.ts"
import { projectOntology } from "../exact/objects.ts"
import { sessionSources } from "../exact/navigation.ts"
import { installedCatalog, purchasingAvailable, purchasingViews, requireCurrentViews } from "../exact/installed-views.ts"
import { boardSession, boardTool, nativeToolLimit, type ResolveBoard } from "./studio-board-mcp.ts"
import type { admitInterface } from "../scripts/interface-admission.ts"

type Host = { fetch(request:Request):Promise<Response> }
type Catalog = ReturnType<typeof admitInterface>["remote"]
type Installed = ReturnType<typeof installedCatalog>
const object = (x:unknown):x is Record<string,unknown> => !!x && typeof x === "object" && !Array.isArray(x)

function toolInput(catalog:Catalog, name:unknown, args:unknown) {
  const tool = catalog.tools.find(t => t.name === name)
  if (!tool || !object(args) || Object.keys(args).length !== tool.inputSchema.required.length ||
      !tool.inputSchema.required.every(key => {
        const value = args[key]
        return Object.hasOwn(args,key) && typeof value === "string" && value.trim() &&
          value.length <= (tool.inputSchema.properties[key]?.maxLength ?? 0)
      })) throw Error("Invalid Studio tool arguments")
  return {tool,args}
}

async function readStudioTool(catalog:Catalog, {tool,args}:ReturnType<typeof toolInput>, defs:Installed,
  get:(path:string)=>Promise<string>, scope:string) {
  switch (tool.name) {
    case "norn_pages": {
      const sources = sessionSources({catalog:true,purchases:await purchasingAvailable(get,defs)})
      return {pages:catalog.pages.filter(page=>sources.has(page.source)).map(({id,owner})=>({id,owner}))}
    }
    case "norn_order_metrics": {
      const {total,received,unpaid} = await purchasingRead(get,scope)
      return {currency:"USD",total,received,outstanding:total-received,openOrders:unpaid}
    }
    case "norn_search_types":
    case "norn_type_detail": {
      const {types} = projectOntology(defs.artifacts)
      if (tool.name === "norn_search_types" && typeof args.query === "string") {
        const term = args.query.toLowerCase()
        const matches = types.filter(t => t.id.toLowerCase().includes(term) || t.label.toLowerCase().includes(term))
        return {results:matches.slice(0,20).map(t => t.id),matched:matches.length}
      }
      const item = types.find(t => t.id === args.type)
      if (!item) throw Error("Unavailable type")
      const visible = new Set(types.map(t => t.id))
      const links = (edges:typeof item.incoming) => edges.filter(e => visible.has(e.targetType))
        .slice(0,10).map(({label,targetType}) => ({label,targetType}))
      return {id:item.id,fieldCount:item.fieldCount,incoming:links(item.incoming),outgoing:links(item.outgoing)}
    }
    default: throw Error("Unavailable tool")
  }
}

function unavailable(category:"invalid"|"internal"|"visibility") {
  return {format:"norn/refusal@2",category,code:"studio.unavailable",message:"Studio data unavailable for this request.",
    explanation:category === "invalid" ? "Select an available tool and use its current input schema." :
      "Check the selected workspace and refresh the available tools.",retryable:false,reason:null}
}

export function withStudioTools(host:Host, catalog:Catalog, resolveBoard?:ResolveBoard):Host {
  return {async fetch(request) {
    const url = new URL(request.url)
    if (url.origin !== "https://norn-host" || url.pathname !== "/v1/mcp" || request.method !== "POST")
      return host.fetch(request)
    const rpc:unknown = await request.clone().json().catch(() => null)
    if (!object(rpc) || rpc.jsonrpc !== "2.0" || !(typeof rpc.id === "string" || Number.isSafeInteger(rpc.id)))
      return host.fetch(request)
    const {id,method} = rpc
    const params = rpc.params === undefined ? {} : rpc.params
    const reply = (result:unknown) => Response.json({jsonrpc:"2.0",id,result},{headers:{"cache-control":"no-store"}})
    const refuse = (code:-32602|-32603) => {
      const data = unavailable(code === -32602 ? "invalid" : "internal")
      return Response.json({jsonrpc:"2.0",id,error:{code,message:data.message,data}},{headers:{"cache-control":"no-store"}})
    }
    if (method !== "tools/list" && method !== "tools/call") return host.fetch(request)
    if (!object(params)) return host.fetch(request)
    const name = params.name
    if (method === "tools/call" && !catalog.tools.some(t => t.name === name))
      return host.fetch(request)
    const authorization = request.headers.get("authorization")
    const org = url.searchParams.get("orgId"), env = url.searchParams.get("environmentId")
    if (!authorization || !/^(?:Bearer|bearer) [^\s]+$/.test(authorization) || !org || !env ||
        url.searchParams.size !== 2 || org.includes("/") || env.includes("/")) return host.fetch(request)
    const headers = {authorization,accept:"application/json","content-type":"application/json"}
    const query = url.searchParams.toString()
    const absent = Error("No definition catalog")
    const get = async (path:string) => {
      const response = await host.fetch(new Request(url.origin + scopedPath(path,query),
        {headers,redirect:"error",cache:"no-store",signal:request.signal}))
      if (response.status !== 200 || response.redirected || !response.headers.get("content-type")?.includes("application/json")) {
        await response.body?.cancel()
        if (path === "/v1/definitions" && !response.redirected && (response.status === 404 || response.status === 501))
          throw absent
        throw Error("Unavailable read")
      }
      return response.text()
    }
    async function probe() {
      const response = await host.fetch(new Request(request.url,{method:"POST",headers,redirect:"error",signal:request.signal,
        body:JSON.stringify({jsonrpc:"2.0",id,method:"tools/list",params:{limit:nativeToolLimit}})}))
      if (response.status !== 200 && !response.redirected) return response
      if (response.redirected || !response.headers.get("content-type")?.includes("application/json")) {
        await response.body?.cancel()
        throw Error("Unexpected native catalog")
      }
      const envelope:unknown = await response.json()
      if (!object(envelope) || envelope.id !== id || envelope.jsonrpc !== "2.0" || !object(envelope.result))
        throw Error("Unexpected native response")
      const {tools,catalogDigest,nextCursor} = envelope.result
      if (!Array.isArray(tools) || typeof catalogDigest !== "string" || !catalogDigest ||
          tools.some(t=>!object(t) || typeof t.name !== "string" || !t.name))
        throw Error("Unexpected native tools")
      const canExtend = tools.length <= nativeToolLimit && nextCursor == null &&
        new Set(tools.map(t=>t.name)).size === tools.length && tools.every(t=>!catalog.tools.some(s=>s.name === t.name))
      return {tools,catalogDigest,canExtend}
    }
    const base = await probe().catch(()=>refuse(-32603))
    if (base instanceof Response) return base
    if (!base.canExtend) return method === "tools/list" ? host.fetch(request) : refuse(-32602)
    const limit = params.limit ?? 32
    const cursor = params.cursor ?? undefined
    if (typeof limit !== "number" || !Number.isInteger(limit) || limit < 1 || limit > 100 ||
        (cursor !== undefined && typeof cursor !== "string")) return refuse(-32602)
    const read = async () => {
      const body = await get("/v1/definitions").catch(error=>{
        if (error === absent) return null
        throw error
      })
      if (body === null) return null
      try { return installedCatalog(body,org,env) } catch { return null }
    }
    const session = () => {
      try { return boardSession(resolveBoard,request,org,env,base.catalogDigest) }
      catch { return undefined }
    }
    const confirm = async (defs:Installed|null,identity?:string) => {
      const now = await read()
      if (defs && now) requireCurrentViews(defs,now,purchasingViews(defs) ?? [])
      else if (defs !== now) throw Error("Changed Studio catalog")
      const current = await probe()
      if (current instanceof Response) {
        await current.body?.cancel()
        throw Error("Studio access unavailable")
      }
      if (!current.canExtend || current.catalogDigest !== base.catalogDigest ||
          (identity !== undefined && session()?.identity !== identity)) throw Error("Studio access changed")
    }
    let called = false
    try {
      const defs = await read()
      const available = !!defs && !!purchasingViews(defs)
      const needsCatalog = method === "tools/list" || boardTool(name) || params.catalogDigest !== undefined
      let board = defs && needsCatalog ? session() : undefined
      if (method === "tools/list") {
        await confirm(defs)
        if (board && session()?.identity !== board.identity) board = undefined
      }
      const extra = defs ? catalog.tools.filter(t => boardTool(t.name) ? board?.allows(t.name) :
        available || t.name !== "norn_order_metrics") : []
      const tools = [...base.tools,...extra]
      let catalogDigest = base.catalogDigest
      if (defs && needsCatalog) {
        const binding = [org,env,base.catalogDigest,defs.version,defs.receipt,catalog.pages,tools,board?.identity]
        const hash = await crypto.subtle.digest("SHA-256",new TextEncoder().encode(JSON.stringify(binding)))
        catalogDigest = Array.from(new Uint8Array(hash),n => n.toString(16).padStart(2,"0")).join("")
      }
      if (method === "tools/list") {
        const offset = typeof cursor === "string" ? Number(cursor.split(":")[1]) : 0
        if (cursor !== undefined && (!Number.isInteger(offset) || offset <= 0 || offset >= tools.length ||
            cursor !== catalogDigest + ":" + offset)) return refuse(-32602)
        const end = offset + limit
        return reply({tools:tools.slice(offset,end),catalogDigest,
          ...(board ? {boardTools:extra.map(t=>t.name).filter(boardTool)} : {}),
          ...(end < tools.length ? {nextCursor:catalogDigest + ":" + end} : {})})
      }
      if (!defs || !extra.some(t=>t.name === name) ||
          ((boardTool(name) || params.catalogDigest !== undefined) && params.catalogDigest !== catalogDigest))
        return refuse(-32602)
      called = true
      const input = toolInput(catalog,name,params.arguments === undefined ? {} : params.arguments)
      const recheck = () => confirm(defs,boardTool(name) ? board?.identity : undefined)
      const result = board && boardTool(name) ? await board.call(name,input.args,recheck)
        : await readStudioTool(catalog,input,defs,get,org+"/"+env)
      if (!boardTool(name)) await recheck()
      return reply({structuredContent:result,content:[{type:"text",text:JSON.stringify(result)}],isError:false})
    } catch {
      if (!called) return refuse(-32603)
      const data = unavailable("visibility")
      return reply({isError:true,structuredContent:data,content:[{type:"text",text:data.message}]})
    }
  }}
}
