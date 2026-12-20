import { purchasingRead, scopedPath } from "../exact/installed.ts"
import { projectOntology } from "../exact/objects.ts"
import type { projectAgents } from "../scripts/agent-admission.ts"

type Host = { fetch(request:Request):Promise<Response> }
type Catalog = { pages:{id:string;owner:string}[]; tools:ReturnType<typeof projectAgents>["remote"] }
const object = (x:unknown):x is Record<string,unknown> => !!x && typeof x === "object" && !Array.isArray(x)

export async function readStudioTool(catalog:Catalog, name:string, args:unknown, scope:string, get:(path:string)=>Promise<string>) {
  const tool = catalog.tools.find(t => t.name === name)
  if (!tool || !object(args) || Object.keys(args).length !== tool.inputSchema.required.length ||
      !tool.inputSchema.required.every(key => {
        const value = args[key]
        return Object.hasOwn(args,key) && typeof value === "string" && value.trim() && value.length <= 256
      })) throw Error("Invalid Studio tool arguments")
  switch (tool.name) {
    case "norn_pages": return {pages:catalog.pages}
    case "norn_order_metrics": {
      const {total,received,unpaid} = await purchasingRead(get,scope)
      return {currency:"USD",total,received,outstanding:total-received,openOrders:unpaid}
    }
    case "norn_search_types":
    case "norn_type_detail": {
      const raw:unknown = JSON.parse(await get("/v1/definitions"))
      if (!object(raw) || raw.admitted !== true || !Array.isArray(raw.artifacts)) throw Error("Unavailable definitions")
      const {types} = projectOntology(raw.artifacts)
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

export function withStudioTools(host:Host, catalog:Catalog):Host {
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
    const refuse = (code:number) => Response.json({jsonrpc:"2.0",id,error:{code,message:"Studio request unavailable"}},
      {headers:{"cache-control":"no-store"}})
    if (method !== "tools/list" && method !== "tools/call") return host.fetch(request)
    if (!object(params)) return refuse(-32602)
    const name = params.name
    if (method === "tools/call" && !catalog.tools.some(t => t.name === name))
      return host.fetch(request)
    const authorization = request.headers.get("authorization")
    const org = url.searchParams.get("orgId"), env = url.searchParams.get("environmentId")
    if (!authorization?.startsWith("Bearer ") || !org || !env ||
        url.searchParams.size !== 2 || org.includes("/") || env.includes("/")) return refuse(-32602)
    const headers = {authorization,accept:"application/json","content-type":"application/json"}
    const query = url.searchParams.toString()
    const get = async (path:string) => {
      const response = await host.fetch(new Request(url.origin + scopedPath(path,query),
        {headers,redirect:"error",cache:"no-store",signal:request.signal}))
      if (response.status !== 200 || response.redirected) throw Error("Unavailable read")
      return response.text()
    }
    const check = await host.fetch(new Request(request.url,{method:"POST",headers,redirect:"error",signal:request.signal,
      body:JSON.stringify({jsonrpc:"2.0",id,method:"tools/list",params:{limit:100}})}))
    if (check.status !== 200) return check
    const envelope:unknown = await check.json().catch(() => null)
    if (!object(envelope) || envelope.id !== id || envelope.jsonrpc !== "2.0" || !object(envelope.result))
      return refuse(-32603)
    const base = envelope.result
    if (!Array.isArray(base.tools) || base.nextCursor || typeof base.catalogDigest !== "string" || !base.catalogDigest ||
        base.tools.some(t => !object(t) || typeof t.name !== "string" || catalog.tools.some(s => s.name === t.name)))
      return method === "tools/list" ? host.fetch(request) : refuse(-32603)
    if (method === "tools/list") {
      const tools = [...base.tools,...catalog.tools]
      const hash = await crypto.subtle.digest("SHA-256",new TextEncoder().encode(JSON.stringify([base.catalogDigest,catalog])))
      const catalogDigest = Array.from(new Uint8Array(hash),n => n.toString(16).padStart(2,"0")).join("")
      const {limit=32,cursor} = params
      if (typeof limit !== "number" || !Number.isInteger(limit) || limit < 1 || limit > 100) return refuse(-32602)
      const offset = typeof cursor === "string" ? Number(cursor.split(":")[1]) : 0
      if (cursor !== undefined && (!Number.isInteger(offset) || offset <= 0 || offset >= tools.length ||
          cursor !== catalogDigest + ":" + offset)) return refuse(-32602)
      const end = offset + limit
      return reply({tools:tools.slice(offset,end),catalogDigest,
        ...(end < tools.length ? {nextCursor:catalogDigest + ":" + end} : {})})
    }
    try {
      const result = await readStudioTool(catalog,String(name),params.arguments === undefined ? {} : params.arguments,org+"/"+env,get)
      return reply({structuredContent:result,content:[{type:"text",text:JSON.stringify(result)}],isError:false})
    } catch {
      return reply({isError:true,content:[{type:"text",text:"Studio data unavailable for this request."}]})
    }
  }}
}
