import { expect, test } from "bun:test"
import { workspaceScope } from "../exact/dashboard.ts"
import { connectors, manage, requirements } from "../exact/connectors.ts"
import { installedStudio } from "../exact/studio-access.ts"
import { shellDefinition } from "../scripts/shell-admission.ts"

const actor = {
  organization: { id: "org", role: "viewer" },
  user: { id: "member" },
  environmentId: "one",
  sessionBinding: { revision: "a".repeat(64), authMethod: "oauth" },
}
const pin = JSON.stringify(workspaceScope(actor))
const entityArtifact = {
  kind: "entity",
  payload: { objectType: { name: "ops.Order", properties: [{ id: "id", type: { kind: "text" } }] },
    extensions: { "norn.v2/1.0.0": { object: { name: "ops.Order", properties: { id: { type: { kind: "text", maxBytes: 64 } } } } } } },
}
const mappingArtifact = {
  kind: "mapping",
  artifactId: "map.orders",
  payload: {
    format: "norn.mapping/1",
    source: { schemaId: "erp.orders", version: "1" },
    maps: [{ id: "orders", source: { dataset: "orders.csv" }, target: { entity: "ops.Order.entity" } }],
  },
}
const policyArtifact = { kind: "policy", artifactId: "ops.policy", payload: { rules: [
  { id: "ops.read", actions: ["norn.read"], resourceType: "ops.Order", allOf: [{ role: { anyOf: ["ops_reader"] } }] },
] } }
const catalog = {
  version: 1,
  admitted: true,
  receiptSha256: "b".repeat(64),
  artifacts: [entityArtifact, mappingArtifact, policyArtifact],
}

test("connector pages, direct reads and changes require the same configured gateway",async () => {
  const {spaces} = shellDefinition()
  const good = "https://tools.example.test"
  const staged = (status:unknown,changed = false) => {
    const calls:string[] = []
    let reads = 0
    const send = async (path:string, init:RequestInit) => {
      if (path === "/api/me")
        return Response.json(changed && reads++ ? {...actor,environmentId:"another"} : actor)
      expect(new Headers(init.headers).get("x-norn-expected-org")).toBe("org")
      expect(new Headers(init.headers).get("x-norn-expected-env")).toBe("one")
      if (path.startsWith("/api/host/v1/definitions?")) return Response.json(catalog)
      if (path === "/api/connectors/status") return Response.json(status)
      calls.push(init.method+" "+path)
      if (path === "/api/connectors/inventory") return Response.json({apps:[],links:[],accounts:[]})
      if (path === "/api/connectors/apps/calendar/accounts") return Response.json({
        requirements:[{requirement:"access",account:"abc",state:"connected"}],
      })
      if (init.method === "DELETE") return Response.json({disconnected:"abc",deleted:true})
      return Response.json({url:good+"/consent"})
    }
    return {calls,send}
  }
  for (const gateway of [undefined, false, "http://tools.example.test", "https://", "https:///bad", good+"?q=1",
    "https://not the host", "https://user@tools.example.test", good+"#credentials"]) {
    const {calls,send} = staged({gateway,linked:true})
    const menu = await installedStudio(send,pin,"Connectors",spaces)
    expect(menu.pages.some(p => p.id === "Connectors")).toBe(false)
    expect((await connectors(send,pin)).enabled).toBe(false)
    await expect(requirements(send,pin,"calendar")).rejects.toThrow("unavailable")
    await expect(manage(send,pin,"link","","","")).rejects.toThrow("No gateway")
    expect(calls).toEqual([])
  }
  for (const status of [{linked:false},{linked:true,refreshRequired:true},{linked:"true"}]) {
    const {calls,send} = staged({gateway:good,...status})
    await expect(requirements(send,pin,"calendar")).rejects.toThrow("unavailable")
    await expect(manage(send,pin,"disconnect","calendar","access","abc")).rejects.toThrow("unavailable")
    expect(calls).toEqual([])
    expect((await manage(send,pin,"link","","","")).url).toBe(good+"/consent")
  }
  const configured = {gateway:good,linked:true,refreshRequired:false}
  const stable = staged(configured)
  expect((await connectors(stable.send,pin)).linked).toBe(true)
  expect((await requirements(stable.send,pin,"calendar"))[0]?.ready).toBe(true)
  expect((await manage(stable.send,pin,"disconnect","calendar","access","abc")).removed).toBe(true)
  await expect(manage(stable.send,pin,"disconnect","calendar","access","other")).rejects.toThrow("Account changed")
  expect(stable.calls.filter(c => c.startsWith("DELETE"))).toEqual(["DELETE /api/connectors/apps/calendar/accounts/access/abc"])
  const stale = staged(configured,true)
  await expect(manage(stale.send,pin,"disconnect","calendar","access","abc")).rejects.toThrow("Workspace changed")
  expect(stale.calls).toEqual(["GET /api/connectors/apps/calendar/accounts"])
})

test("installedStudio lists Automations with the catalog and never calls the retired workflow routes", async () => {
  const { spaces } = shellDefinition()
  const requested: string[] = []
  const send = async (path: string, init: RequestInit) => {
    requested.push(path)
    expect([init.credentials, init.cache, init.redirect]).toEqual(["same-origin", "no-store", "error"])
    if (path === "/api/me") return Response.json(actor)
    if (path === "/api/connectors/status") return Response.json({ gateway: "https://tools.example.test" })
    if (path === "/api/host/v1/definitions?orgId=org&environmentId=one") return Response.json(catalog)
    throw Error("Unexpected read: " + path)
  }
  const ontology = await installedStudio(send, pin, "Ontology", spaces)
  expect(ontology.home).toBe("Ontology")
  expect(ontology.pages.map(page => page.id)).toEqual(["Data lake", "Ontology", "Mappings", "Lineage", "Automations", "Connectors"])
  expect(ontology.types.map(type => type.id)).toEqual(["ops.Order"])
  expect(ontology.datasets).toEqual([])
  expect(ontology.types[0]?.facts?.roles).toEqual([{ id: "ops_reader", label: "Ops reader", reads: "all", actions: "", limited: "" }])
  const mappings = await installedStudio(send, pin, "Mappings", spaces)
  expect(mappings.datasets).toHaveLength(1)
  expect(mappings.types).toEqual([])
  expect(requested.some(path => path.includes("definitions:list") || path.includes("/v1/runs"))).toBe(false)
})

test("installedStudio keeps scope and access guards", async () => {
  const { spaces } = shellDefinition()
  let hostCalls = 0
  await expect(installedStudio(async path => {
    if (path !== "/api/me") hostCalls++
    return Response.json(actor)
  }, "stale", "Ontology", spaces)).rejects.toThrow("Workspace changed")
  expect(hostCalls).toBe(0)
  await expect(installedStudio(async path => {
    if (path === "/api/me") return Response.json(actor)
    if (path === "/api/connectors/status") return new Response(null, { status: 404 })
    return Response.json({ ...catalog, artifacts: [{ artifact: { ...entityArtifact, scope: { orgId: "other" } } }] })
  }, pin, "Ontology", spaces)).rejects.toThrow("Invalid Studio scope")
  const hidden = await installedStudio(async path =>
    path === "/api/me" ? Response.json(actor) : new Response(null, { status: 403 }), pin, "Ontology", spaces)
  expect([hidden.spaces, hidden.pages]).toEqual([[], []])
})
