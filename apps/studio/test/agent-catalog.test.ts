import { expect, test } from "bun:test"
import { join } from "node:path"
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

function bridge() {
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
        ? {catalogDigest:authority,tools:[{name:"native"}]} : {native:true}})
    }
    expect(request.method).toBe("GET")
    if (url.pathname === "/v1/definitions") return Response.json({admitted:true,
      artifacts:[{kind:"entity",payload:{objectType:{name:"shop.Order",properties:[],links:[]}}}]})
    return Response.json({secret:"denied"},{status:403})
  }},catalog)
  async function rpc(method:string,params:unknown) {
    const response = await host.fetch(new Request("https://norn-host/v1/mcp?orgId=org&environmentId=dev",{
      method:"POST",headers:{authorization:"Bearer test"},body:JSON.stringify({jsonrpc:"2.0",id:7,method,params}),
    }))
    if (response.status !== 200) return {status:response.status}
    return response.json()
  }
  return {paths,rpc,change:(a:string)=>{authority=a}}
}

test("headless tools use the session catalog, keep native calls and bind cursors to authority",async () => {
  const {rpc,change} = bridge()
  const page = await rpc("tools/list",{limit:2})
  expect(page.result.tools.map((t:{name:string}) => t.name)).toEqual(["native","norn_pages"])
  const cursor = page.result.nextCursor
  const rest = await rpc("tools/list",{cursor})
  expect(rest.result.tools.map((t:{name:string}) => t.name)).toEqual(["norn_order_metrics","norn_search_types","norn_type_detail"])
  expect((await rpc("tools/call",{name:"native"})).result.native).toBe(true)
  const pages = (await rpc("tools/call",{name:"norn_pages"})).result.structuredContent.pages
  expect(pages.filter((p:{owner:string}) => p.owner === "ontology")).toEqual([{id:"Ontology",owner:"ontology"}])
  expect(pages).not.toContainEqual({id:"Dashboards",owner:"dashboards"})
  change("second")
  expect((await rpc("tools/list",{cursor})).error.code).toBe(-32602)
  change("")
  expect((await rpc("tools/call",{name:"norn_pages"})).status).toBe(403)
})

test("headless reads use only scoped definitions, strip results and fail closed on mismatched inputs and denied orders",async () => {
  const {rpc,paths} = bridge()
  const call = async (name:string,args:unknown) => (await rpc("tools/call",{name,arguments:args})).result
  expect((await call("norn_search_types",{query:"ORD"})).structuredContent).toEqual({matched:1,results:["shop.Order"]})
  expect((await call("norn_type_detail",{type:"shop.Order"})).structuredContent)
    .toEqual({id:"shop.Order",fieldCount:0,incoming:[],outgoing:[]})
  for (const args of [{query:"order",orgId:"other"},null,{query:" "},{query:3}])
    expect((await call("norn_search_types",args)).isError).toBe(true)
  expect(paths.filter(path => path === "/v1/definitions")).toHaveLength(2)
  const denied = await call("norn_order_metrics",{})
  expect(denied.isError).toBe(true)
  expect(JSON.stringify(denied)).not.toContain("secret")
})
