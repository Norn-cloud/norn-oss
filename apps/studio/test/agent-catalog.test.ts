import { expect, test } from "bun:test"
import { purchasingViews } from "./purchasing-definitions.ts"
import { join } from "node:path"
import { withSignedCell } from "@norn/authoring/testing"
import { agentDefinition, projectAgents } from "../scripts/agent-admission.ts"
import { admitDefinition } from "../scripts/screen-admission.ts"
import { admitInterface } from "../scripts/interface-admission.ts"
import { withStudioTools } from "../worker/studio-mcp.ts"

const dir = join(import.meta.dir,"../exact")
const catalog = admitInterface(dir).remote

test("the native catalog refuses changed audiences, effects, duplicate tools, sources and input shapes", () => {
  for (const [name,change] of [
    ["norn_preview_page",{remote:true}],
    ["norn_dashboard",{preview_only:false}],
    ["norn_open_page",{effect:"read"}],
    ["norn_pages",{name:"norn_order_metrics"}],
    ["norn_type_detail",{source:"signIn"}],
    ["norn_search_types",{input:"none"}],
  ] as const) {
    const tools = agentDefinition().tools.map(t => t.name === name ? {...t,...change} : t)
    expect(() => admitDefinition(dir,"agents","studio","configure_agents","AgentCatalog",{tools}))
      .toThrow("Native admission refused")
  }
  expect(() => projectAgents("  tool extra reads",agentDefinition().tools,false)).toThrow("Unadmitted")
  expect(() => projectAgents("  action keep",agentDefinition().tools,true)).toThrow("Missing Exact handler")
},15000)

const scope = {orgId:"org",environmentId:"dev"}
function inventory(purchasing:boolean) {
  const name = purchasing ? "purchasing.Order" : "shop.Order"
  const views = purchasing ? purchasingViews() : []
  return {version:2,receiptSha256:"a".repeat(64),admitted:true,scope,artifacts:[{
    kind:"entity",scope,payload:{objectType:{name,properties:[],links:[]},extensions:{"norn.v2/1.0.0":{object:{name},views}}},
  }]}
}

function bridge({purchasing=false,allow=false,orders=0,status=403,native="native",nextCursor}:{
  purchasing?:boolean;allow?:boolean;orders?:number;status?:number;native?:string;nextCursor?:string
}={}) {
  let definitions = inventory(purchasing)
  let missing = 0
  let afterRead = ""
  let replace = false
  let revise = false
  let authority = "first"
  const paths:string[] = []
  const host = withStudioTools({async fetch(request) {
    const url = new URL(request.url)
    expect(request.headers.get("authorization")).toBe("Bearer test")
    expect(url.searchParams.get("orgId")).toBe("org")
    expect(url.searchParams.get("environmentId")).toBe("dev")
    paths.push(url.pathname)
    if (!authority) return new Response(null,{status:403})
    if (url.pathname === "/v1/mcp") {
      const rpc = await request.json() as {id:number;method:string}
      return Response.json({jsonrpc:"2.0",id:rpc.id,result:rpc.method === "tools/list"
        ? {catalogDigest:authority,tools:[{name:native}],nextCursor} : {native:true}})
    }
    expect(request.method).toBe("GET")
    if (url.pathname === "/v1/definitions") {
      if (afterRead) authority = afterRead
      if (missing) return Response.json({secret:"unavailable"},{status:missing})
      const current = Response.json(definitions)
      if (replace) definitions = {...definitions,receiptSha256:"f".repeat(64)}
      return current
    }
    if (allow) {
      if (revise) definitions = {...definitions,version:3}
      if (url.pathname === "/v1/objects/purchasing.Order")
        return Response.json({objectType:"purchasing.Order",records:[],total:{count:0,approximate:false},next:null,quarantineCount:0})
      if (url.pathname === "/v1/views/purchasing.balances")
        return Response.json({viewId:"purchasing.balances",snapshotVersion:1,limit:1,rows:[{orders,total:0,received:0}]})
      if (url.pathname === "/v1/views/purchasing.outstanding")
        return Response.json({viewId:"purchasing.outstanding",snapshotVersion:1,limit:1,rows:[{unpaid:0}]})
    }
    return Response.json({secret:"denied"},{status})
  }},catalog)
  async function rpc(method:string,params:unknown) {
    const response = await host.fetch(new Request("https://norn-host/v1/mcp?orgId=org&environmentId=dev",{
      method:"POST",headers:{authorization:"Bearer test"},body:JSON.stringify({jsonrpc:"2.0",id:7,method,params}),
    }))
    if (response.status !== 200) return {status:response.status}
    return response.json()
  }
  return {paths,rpc,failDefinitions:(code:number)=>{missing=code},replace:()=>{replace=true},change:(a:string)=>{authority=a},revoke:()=>{afterRead="reduced"},
    install:(next:typeof definitions)=>{definitions=next},reviseDuringRead:()=>{revise=true}}
}

test("headless tools use the session catalog, keep native calls and bind cursors to authority",async () => {
  const {rpc,change,paths} = bridge({purchasing:true})
  const page = await rpc("tools/list",{limit:2})
  expect(page.result.tools.map((t:{name:string}) => t.name)).toEqual(["native","norn_pages"])
  const cursor = page.result.nextCursor
  const rest = await rpc("tools/list",{cursor})
  expect(rest.result.tools.map((t:{name:string}) => t.name)).toEqual(["norn_order_metrics","norn_search_types","norn_type_detail"])
  expect(paths.some(path=>path.startsWith("/v1/objects/")||path.startsWith("/v1/views/"))).toBe(false)
  expect((await rpc("tools/call",{name:"native"})).result.native).toBe(true)
  const pages = (await rpc("tools/call",{name:"norn_pages"})).result.structuredContent.pages
  expect(pages.filter((p:{owner:string}) => p.owner === "ontology")).toEqual([{id:"Ontology",owner:"ontology"}])
  expect(pages).not.toContainEqual({id:"Dashboards",owner:"dashboards"})
  expect(pages).toContainEqual({id:"Views",owner:"dashboards"})
  for (const id of ["Saved","Automations","Connectors","Orders","Overview"])
    expect(pages.some((page:{id:string})=>page.id===id)).toBe(false)
  expect(paths).toContain("/v1/views/purchasing.balances")
  change("second")
  expect((await rpc("tools/list",{cursor})).error.code).toBe(-32602)
  change("")
  expect((await rpc("tools/call",{name:"norn_pages"})).status).toBe(403)
})

test("colliding or paginated native catalogs keep native discovery without extending calls",async () => {
  for (const options of [{native:"norn_pages"},{native:"cell",nextCursor:"native-next"}]) {
    const {paths,rpc} = bridge(options)
    const page = await rpc("tools/list",{limit:1})
    expect(page.result.tools).toEqual([{name:options.native}])
    expect(page.result.catalogDigest).toBe("first")
    expect(page.result.nextCursor).toBe(options.nextCursor)
    expect((await rpc("tools/call",{name:"norn_pages"})).error.code).toBe(-32602)
    expect(paths).toEqual(["/v1/mcp","/v1/mcp","/v1/mcp"])
  }
})

test("headless reads use only scoped definitions, strip results and fail closed on mismatched inputs and denied orders",async () => {
  const {rpc,paths} = bridge()
  const call = async (name:string,args:unknown) => (await rpc("tools/call",{name,arguments:args})).result
  expect((await call("norn_search_types",{query:"ORD"})).structuredContent).toEqual({matched:1,results:["shop.Order"]})
  expect((await call("norn_type_detail",{type:"shop.Order"})).structuredContent)
    .toEqual({id:"shop.Order",fieldCount:0,incoming:[],outgoing:[]})
  for (const args of [{query:"order",orgId:"other"},null,{query:" "},{query:3}])
    expect((await call("norn_search_types",args)).isError).toBe(true)
  expect(paths.filter(path => path === "/v1/definitions")).toHaveLength(8)
  const denied = await rpc("tools/call",{name:"norn_order_metrics"})
  expect(denied.error.code).toBe(-32602)
  expect(JSON.stringify(denied)).not.toContain("secret")
  expect(paths.some(path=>path.startsWith("/v1/objects/")||path.startsWith("/v1/views/"))).toBe(false)
})

test("headless session discovery follows the installed contract and refuses stale pages",async () => {
  const {rpc,install,reviseDuringRead} = bridge({allow:true})
  const tools = (result:{tools:{name:string}[]})=>result.tools.map(t=>t.name)
  const first = (await rpc("tools/list",{})).result
  expect(tools(first)).toEqual(["native","norn_pages","norn_search_types","norn_type_detail"])
  const {nextCursor} = (await rpc("tools/list",{limit:1})).result
  install({...inventory(false),receiptSha256:"b".repeat(64)})
  expect((await rpc("tools/list",{cursor:nextCursor})).error.code).toBe(-32602)
  install(inventory(true))
  expect(tools((await rpc("tools/list",{})).result)).toContain("norn_order_metrics")
  const pages = (await rpc("tools/call",{name:"norn_pages"})).result.structuredContent.pages
  expect(pages).toContainEqual({id:"Orders",owner:"purchasing"})
  expect(pages).not.toContainEqual({id:"Connectors",owner:"connections"})
  const metrics = () => rpc("tools/call",{name:"norn_order_metrics"})
  expect((await metrics()).result.structuredContent).toEqual({currency:"USD",total:0,received:0,outstanding:0,openOrders:0})
  reviseDuringRead()
  expect((await metrics()).result.isError).toBe(true)
})

test("headless page discovery preserves unrelated tools without fetching order rows",async () => {
  for (const options of [{allow:true,orders:201},{status:501},{status:413},{status:409},{status:403}]) {
    const {paths,rpc} = bridge({purchasing:true,...options})
    const listing = await rpc("tools/list",{cursor:null,limit:null})
    expect(listing.result.tools.map((t:{name:string})=>t.name)).toContain("norn_pages")
    const pages = (await rpc("tools/call",{name:"norn_pages"})).result.structuredContent.pages
    expect(pages).toContainEqual({id:"Views",owner:"dashboards"})
    expect(pages).not.toContainEqual({id:"Orders",owner:"purchasing"})
    expect(paths.some(path=>path.startsWith("/v1/objects/"))).toBe(false)
    const result = await rpc("tools/call",{name:"norn_order_metrics"})
    expect(result.result).toMatchObject({isError:true,structuredContent:{code:"studio.unavailable"}})
    expect(JSON.stringify(result)).not.toContain("secret")
  }
})

test("unavailable definitions and revoked grants never substitute a fresh catalog",async () => {
  for (const status of [403,503]) for (const method of ["tools/list","tools/call"]) {
    const {paths,failDefinitions,revoke,rpc} = bridge()
    failDefinitions(status)
    if (status === 403) revoke()
    const result = await rpc(method,{name:"norn_pages"})
    expect(result.result).toBeUndefined()
    expect(result.error).toMatchObject({code:-32603,data:{format:"norn/refusal@2",category:"internal",
      code:"studio.unavailable",reason:null,retryable:false}})
    expect(typeof result.error.data.explanation).toBe("string")
    expect(result.error.message).toBe(result.error.data.message)
    expect(paths).toEqual(["/v1/mcp","/v1/definitions"])
    expect(JSON.stringify(result)).not.toContain("secret")
  }
  for (const status of [404,501]) {
    const {failDefinitions,rpc,revoke} = bridge()
    failDefinitions(status)
    expect((await rpc("tools/list",{})).result.tools).toEqual([{name:"native"}])
    revoke()
    expect((await rpc("tools/list",{})).error.code).toBe(-32603)
  }
})

test("only catalogued tools validate arguments and return tool results",async () => {
  const {rpc,install,paths} = bridge()
  for (const args of [null,{extra:"1"}]) {
    const response = await rpc("tools/call",{name:"norn_order_metrics",arguments:args})
    expect(response.result).toBeUndefined()
    expect(response.error).toMatchObject({code:-32602,data:{format:"norn/refusal@2",category:"invalid"}})
  }
  install({...inventory(false),admitted:false})
  expect((await rpc("tools/call",{name:"norn_search_types",arguments:{query:""}})).error.code).toBe(-32602)
  install(inventory(true))
  const invalid = await rpc("tools/call",{name:"norn_order_metrics",arguments:{extra:"1"}})
  expect(invalid.result).toMatchObject({isError:true,structuredContent:{format:"norn/refusal@2",category:"visibility",
    reason:null,retryable:false}})
  expect(paths.some(path=>path.startsWith("/v1/views/")||path.startsWith("/v1/objects/"))).toBe(false)
})

test("stale discovery never falls back to fresh native tools",async () => {
  for (const race of ["revoke","replace"] as const) {
    const simulated = bridge()
    simulated[race]()
    const reply = await simulated.rpc("tools/list",{})
    expect(reply.error.code).toBe(-32603)
    expect(reply.result).toBeUndefined()
  }
  const {rpc,change} = bridge()
  change("")
  for (const method of ["tools/list","tools/call"])
    expect((await rpc(method,{name:"norn_pages"})).status).toBe(403)
})

test("foreign catalogs and in-flight authority changes withhold every Studio result",async () => {
  const {rpc,install,revoke} = bridge()
  const call = () => rpc("tools/call",{name:"norn_type_detail",arguments:{type:"shop.Order"}})
  const valid = inventory(false)
  const nested = inventory(false)
  nested.artifacts[0]!.scope = {...scope,environmentId:"other"}
  for (const invalid of [{...valid,scope:{...scope,orgId:"other"}},nested,{...valid,version:0},
    {...valid,admitted:false},{...valid,receiptSha256:""}]) {
    install(invalid)
    expect((await rpc("tools/list",{})).result.tools).toEqual([{name:"native"}])
    expect((await call()).error.code).toBe(-32602)
    expect((await rpc("tools/call",{name:"norn_pages"})).error.code).toBe(-32602)
  }
  install(valid)
  revoke()
  const refused = await call()
  expect(refused.result.isError).toBe(true)
  expect(JSON.stringify(refused)).not.toContain("shop.Order")
})

test("a signed cell supplies the catalog, purchases, native calls and cross-workspace refusals",async () => {
  const orgId = "org_demo",environmentId = "dev"
  const actor = {subject:"operator",role:"member",domainRoles:["buyer"]} as const
  await withSignedCell({project:dir,source:"purchasing.norn.ts",orgId,environmentId},async cell=>{
    const granted = cell.authorization(actor)
    const reader = cell.authorization({...actor,domainRoles:[]})
    const body = {ids:{order:"ORD-1"},input:{id:"ORD-1",customer:"Shop",placed:"2026-03-01",
      reported:0,reference:"",amount:23,received:3}}
    const write = () => cell.transport(actor).submit("purchasing.record_order",body,{idempotencyKey:"first"})
    const receipt = await write()
    expect(receipt).toMatchObject({ok:true})
    const paths:string[] = []
    const native = {async fetch(request:Request) {
      const url = new URL(request.url)
      if (url.origin !== "https://norn-host") throw Error("Unexpected host")
      paths.push(url.pathname+url.search)
      return fetch(new URL(url.pathname+url.search,cell.baseUrl),{method:request.method,headers:request.headers,
        redirect:"error",...(request.method === "POST" ? {body:await request.text()} : {})})
    }}
    const host = withStudioTools(native,catalog)
    const rpc = async (name:string,authorization = granted,environment = environmentId,server = host) => {
      const response = await server.fetch(new Request("https://norn-host/v1/mcp?orgId="+orgId+"&environmentId="+environment,{
        method:"POST",headers:{"content-type":"application/json",...(authorization ? {authorization} : {})},
        body:JSON.stringify({jsonrpc:"2.0",id:2,method:name ? "tools/call" : "tools/list",params:name ? {name} : {}}),
      }))
      return response.status === 200 ? response.json() : {status:response.status}
    }
    const names = async (server:typeof native) =>
      (await rpc("",granted,environmentId,server)).result.tools.map((t:{name:string})=>t.name)
    const base = await names(native)
    expect(base.length).toBeGreaterThan(0)
    expect(await names(host)).toEqual([...base,"norn_pages","norn_order_metrics","norn_search_types","norn_type_detail"])
    expect((await rpc("norn_pages")).result.structuredContent.pages).toContainEqual({id:"Orders",owner:"purchasing"})
    expect(paths.some(path=>path.startsWith("/v1/objects/"))).toBe(false)
    expect(paths.filter(path=>path.startsWith("/v1/views/")).every(path=>path.includes("limit=1&"))).toBe(true)
    const expected = {currency:"USD",total:23,received:3,outstanding:20,openOrders:1}
    expect((await rpc("norn_order_metrics")).result.structuredContent).toEqual(expected)
    const denied = await rpc("norn_order_metrics",reader)
    expect(denied.result).toMatchObject({isError:true,structuredContent:{code:"studio.unavailable"}})
    expect(JSON.stringify(denied)).not.toContain("Shop")
    expect((await rpc("norn_pages",reader)).result.structuredContent.pages).not.toContainEqual({id:"Orders",owner:"purchasing"})
    expect((await rpc("norn_pages",granted,"other")).status).toBe(403)
    expect((await rpc("disabled")).error.code).toBe(-32602)
    for (const name of ["","norn_pages","disabled"]) expect([401,403]).toContain((await rpc(name,"")).status)
    await cell.restart()
    expect(await write()).toEqual(receipt)
    expect((await rpc("norn_order_metrics",cell.authorization(actor))).result.structuredContent).toEqual(expected)
  })
},{timeout:30000})
