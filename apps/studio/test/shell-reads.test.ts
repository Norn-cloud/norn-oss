import { expect, test } from "bun:test"
import { requireShellRead, shellReads, workspaceScope } from "../exact/dashboard.ts"
import { connectors, manage, requirements } from "../exact/connectors.ts"
import { installedStudio } from "../exact/studio-access.ts"
import { shellDefinition } from "../scripts/shell-admission.ts"

const op = (method: "get" | "post", schema: unknown, status = "200", media = "application/json") => ({
  [method]: { responses: { [status]: { content: { [media]: { schema } } } } },
})
const listSchema = { properties: { items: {}, cursor: {} } }
const detailSchema = { properties: { id: {}, kind: {}, lifecycle: {}, version: {}, payload: {} } }
const answerSchema = { properties: { rows: {}, lineageRef: {}, freshness: {} } }

const runSchema = { properties: {
  id: {}, flow: {}, version: {}, generation: {}, state: {}, createdCommitSeq: {}, updatedCommitSeq: {}, terminal: {}, steps: {},
} }
const runs = { "/v1/runs": op("post",runSchema,"201"), "/v1/runs/{id}": op("get",runSchema) }
const flowEntry = { kind:"flow", id:"ops.daily", lifecycle:"active", version:1, canStart:false }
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
const flowArtifact = { kind: "flow", artifactId: "ops.daily", payload: { flow: { id: "ops.daily" } } }
const policyArtifact = { kind: "policy", artifactId: "ops.policy", payload: { rules: [
  { id: "ops.read", actions: ["norn.read"], resourceType: "ops.Order", allOf: [{ role: { anyOf: ["ops_reader"] } }] },
] } }
const catalog = {
  version: 1,
  admitted: true,
  receiptSha256: "b".repeat(64),
  artifacts: [entityArtifact, mappingArtifact, flowArtifact, policyArtifact],
}

test("shellReads requires valid OpenAPI paths and defaults unsupported for signed runtimes", () => {
  for (const invalid of [null, undefined, {}, { paths: [] }, { paths: null }])
    expect(() => shellReads(invalid)).toThrow("Missing runtime paths")
  expect(shellReads({ paths: {} })).toEqual({ saved: false, flows: false })
  expect(shellReads({
    paths: {
      "/v1/definitions": op("get", { properties: { admitted: {}, artifacts: {} } }),
      "/v1/objects/{type}": op("get", { properties: { objectType: {}, records: {} } }),
      "/v1/objects/{type}/{id}": op("get", { properties: { objectType: {}, id: {}, values: {} } }),
      "/v1/views/{viewId}": op("get", { properties: { rows: {} } }),
    },
  })).toEqual({ saved: false, flows: false })
})

test("shellReads matches exact paths, methods, inline schemas and component refs", () => {
  expect(shellReads({
    paths: {
      "/v1/definitions:list": op("get", listSchema),
      "/v1/definitions/{id}": op("get", detailSchema),
      "/v1/questions:evaluate": op("post", answerSchema),
      ...runs,
    },
  })).toEqual({ saved: true, flows: true })

  expect(shellReads({
    paths: {
      "/v1/definitions:list": op("get", { $ref: "#/components/schemas/DefinitionPage" }),
      "/v1/definitions/{id}": op("get", { $ref: "#/components/schemas/DefinitionDocument" }),
      "/v1/questions:evaluate": op("post", { $ref: "#/components/schemas/QuestionAnswer" }),
      ...runs,
    },
    components: {
      schemas: {
        DefinitionPage: listSchema,
        DefinitionDocument: detailSchema,
        QuestionAnswer: answerSchema,
      },
    },
  })).toEqual({ saved: true, flows: true })
})

test("shellReads distinguishes partial, wrong-method and incomplete contracts", () => {
  for (const partial of [{"/v1/runs":op("post",runSchema)}, {"/v1/runs/{id}":op("get",runSchema)}])
    expect(shellReads({paths:{...partial, "/v1/definitions:list":op("get",listSchema),
      "/v1/definitions/{id}":op("get",detailSchema), "/v1/questions:evaluate":op("post",answerSchema)}}))
      .toEqual({saved:true,flows:false})
  expect(shellReads({
    paths: {
      "/v1/definitions:list": op("get", listSchema),
      "/v1/definitions/{id}": op("get", detailSchema),
    },
  })).toEqual({ saved: false, flows: false })

  expect(shellReads({
    paths: {
      "/v1/definitions:list": op("get", listSchema),
    },
  })).toEqual({ saved: false, flows: false })

  expect(shellReads({
    paths: {
      "/v1/definitions:list": op("get", listSchema),
      "/v1/questions:evaluate": op("post", answerSchema),
    },
  })).toEqual({ saved: false, flows: false })

  expect(shellReads({
    paths: {
      "/v1/definitions/{id}": op("get", detailSchema),
      "/v1/questions:evaluate": op("post", answerSchema),
    },
  })).toEqual({ saved: false, flows: false })

  expect(shellReads({
    paths: {
      "/v1/definitions:list": op("post", listSchema),
      "/v1/definitions/{id}": op("get", detailSchema),
      "/v1/questions:evaluate": op("post", answerSchema),
    },
  })).toEqual({ saved: false, flows: false })

  expect(shellReads({
    paths: {
      "/v1/definitions:list": op("get", listSchema),
      "/v1/definitions/{id}": op("post", detailSchema),
      "/v1/questions:evaluate": op("post", answerSchema),
    },
  })).toEqual({ saved: false, flows: false })

  expect(shellReads({
    paths: {
      "/v1/definitions:list": op("get", listSchema),
      "/v1/definitions/{id}": op("get", detailSchema),
      "/v1/questions:evaluate": op("get", answerSchema),
      ...runs,
    },
  })).toEqual({ saved: false, flows: true })

  expect(shellReads({
    paths: {
      "/v1/definitions:list": op("get", { properties: { items: {} } }),
      "/v1/definitions/{id}": op("get", detailSchema),
      "/v1/questions:evaluate": op("post", answerSchema),
    },
  })).toEqual({ saved: false, flows: false })

  expect(shellReads({
    paths: {
      "/v1/definitions:list": op("get", listSchema),
      "/v1/definitions/{id}": op("get", { properties: { id: {}, kind: {}, lifecycle: {}, version: {} } }),
      "/v1/questions:evaluate": op("post", answerSchema),
    },
  })).toEqual({ saved: false, flows: false })

  expect(shellReads({
    paths: {
      "/v1/definitions:list": op("get", listSchema),
      "/v1/definitions/{id}": op("get", detailSchema),
      "/v1/questions:evaluate": op("post", { properties: { rows: {}, lineageRef: {} } }),
      ...runs,
    },
  })).toEqual({ saved: false, flows: true })

  expect(shellReads({
    paths: {
      "/v1/definitions:list": op("get", listSchema, "201"),
      "/v1/definitions/{id}": op("get", detailSchema),
      "/v1/questions:evaluate": op("post", answerSchema),
    },
  })).toEqual({ saved: false, flows: false })

  expect(shellReads({
    paths: {
      "/v1/definitions:list": op("get", listSchema, "200", "text/plain"),
      "/v1/definitions/{id}": op("get", detailSchema),
      "/v1/questions:evaluate": op("post", answerSchema),
    },
  })).toEqual({ saved: false, flows: false })

  expect(shellReads({
    paths: {
      "/v1/definitions:list": op("get", { $ref: "#/components/schemas/Missing" }),
      "/v1/definitions/{id}": op("get", { $ref: "https://example.invalid/def.json" }),
      "/v1/questions:evaluate": op("post", { $ref: "#/components/schemas/toString" }),
    },
  })).toEqual({ saved: false, flows: false })
})

test("requireShellRead guards saved and automationCatalog reads", () => {
  expect(() => requireShellRead({ saved: false, flows: false }, "saved")).toThrow("Shell read unavailable")
  expect(() => requireShellRead({ saved: false, flows: false }, "automationCatalog")).toThrow("Shell read unavailable")
  expect(() => requireShellRead({ saved: true, flows: false }, "saved")).not.toThrow()
  expect(() => requireShellRead({ saved: true, flows: false }, "automationCatalog")).toThrow("Shell read unavailable")
  expect(() => requireShellRead({ saved: false, flows: true }, "automationCatalog")).not.toThrow()
  expect(() => requireShellRead({ saved: false, flows: true }, "saved")).toThrow("Shell read unavailable")
  expect(() => requireShellRead({ saved: false, flows: false }, "objects")).not.toThrow()
  for (const op of ["startAutomationRun","readAutomationRun"])
    expect(() => requireShellRead({saved:true,flows:false},op)).toThrow("Shell read unavailable")
})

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

test("installedStudio skips unsupported flow reads by default while preserving catalog modules", async () => {
  const { spaces } = shellDefinition()
  for (const call of [
    (send: Parameters<typeof installedStudio>[0], page: string) => installedStudio(send, pin, page, spaces),
    (send: Parameters<typeof installedStudio>[0], page: string) => installedStudio(send, pin, page, spaces, { flows: false }),
  ]) {
    const requested: string[] = []
    const send = async (path: string, init: RequestInit) => {
      requested.push(path)
      expect(init.credentials).toBe("same-origin")
      expect(init.cache).toBe("no-store")
      expect(init.redirect).toBe("error")
      if (path === "/api/me") return Response.json(actor)
      if (path === "/api/connectors/status") return Response.json({ gateway: "https://tools.example.test" })
      if (path === "/api/host/v1/definitions?orgId=org&environmentId=one") return Response.json(catalog)
      throw Error("Unexpected flow probe: " + path)
    }
    const ontology = await call(send, "Ontology")
    expect(ontology.home).toBe("Ontology")
    expect(ontology.pages.map(page => page.id)).toEqual(["Data lake", "Ontology", "Mappings", "Lineage", "Connectors"])
    expect(ontology.types.map(type => type.id)).toEqual(["ops.Order"])
  expect(ontology.types[0]?.facts?.roles).toEqual([{ id: "ops_reader", label: "Ops reader", reads: "all", actions: "", limited: "" }])
    expect(ontology.datasets).toEqual([])
    expect(requested.some(path => path.includes("definitions:list"))).toBe(false)

    const mappings = await call(send, "Mappings")
    expect(mappings.datasets).toHaveLength(1)
    expect(mappings.types).toEqual([])

    const skipped = await call(send, "Automations")
    expect(skipped.pages.some(page => page.id === "Automations")).toBe(false)
    expect(skipped.types).toEqual([])
    expect(skipped.datasets).toEqual([])
  }
})

test("installedStudio probes flows only when supported and requires affirmative flow access and scope", async () => {
  const { spaces } = shellDefinition()
  const run = async (flowResponse: Response, artifacts = catalog.artifacts, after: unknown = actor) => {
    const requested: string[] = []
    let checks = 0
    const menu = await installedStudio(async (path, init) => {
      requested.push(path)
      const headers = new Headers(init.headers)
      if (path === "/api/me") return Response.json(checks++ === 0 ? actor : after)
      expect(init.method).toBe("GET")
      expect(headers.get("x-norn-expected-org")).toBe("org")
      expect(headers.get("x-norn-expected-env")).toBe("one")
      if (path === "/api/connectors/status") return new Response(null, { status: 404 })
      if (path === "/api/host/v1/definitions?orgId=org&environmentId=one") return Response.json({ ...catalog, artifacts })
      expect(path).toBe("/api/host/v1/definitions:list?kind=flow&limit=1&orgId=org&environmentId=one")
      return flowResponse
    }, pin, "Ontology", spaces, { flows: true })
    expect(checks).toBe(2)
    return { menu, requested }
  }

  const matched = await run(Response.json({ items: [flowEntry] }))
  expect(matched.menu.pages.map(page => page.id)).toEqual(["Data lake", "Ontology", "Mappings", "Lineage", "Automations"])
  expect(matched.requested.filter(path => path.includes("definitions:list"))).toHaveLength(1)

  for (const denied of [
    new Response(null, { status: 403 }),
    new Response(null, { status: 404 }),
    Response.json({ items: [] }),
    Response.json({ items: [{ kind: "dashboard", id: "ops.dash" }] }),
  ]) {
    const result = await run(denied)
    expect(result.menu.pages.map(page => page.id)).toEqual(["Data lake", "Ontology", "Mappings", "Lineage"])
    expect(result.requested.filter(path => path.includes("definitions:list"))).toHaveLength(1)
  }

  const noFlowArtifacts = await run(Response.json({ items: [flowEntry] }), [entityArtifact])
  expect(noFlowArtifacts.menu.pages.map(page => page.id)).toEqual(["Data lake", "Ontology", "Mappings", "Lineage", "Automations"])
  expect(noFlowArtifacts.requested.filter(path => path.includes("definitions:list"))).toHaveLength(1)

  await expect(run(
    Response.json({ items: [flowEntry] }),
    catalog.artifacts,
    { ...actor, sessionBinding: { ...actor.sessionBinding, revision: "c".repeat(64) } },
  )).rejects.toThrow("Workspace changed")
})

test("installedStudio preserves catalog scope and access guards with unsupported and supported reads", async () => {
  const { spaces } = shellDefinition()
  for (const reads of [{ flows: false }, { flows: true }] as const) {
    let hostCalls = 0
    await expect(installedStudio(async path => {
      if (path !== "/api/me") hostCalls++
      return Response.json(actor)
    }, "stale", "Ontology", spaces, reads)).rejects.toThrow("Workspace changed")
    expect(hostCalls).toBe(0)

    await expect(installedStudio(async path => {
      if (path === "/api/me") return Response.json(actor)
      if (path === "/api/connectors/status") return new Response(null, { status: 404 })
      return Response.json({ ...catalog, artifacts: [{ artifact: { ...flowArtifact, scope: { orgId: "other" } } }] })
    }, pin, "Ontology", spaces, reads)).rejects.toThrow("Invalid Studio scope")

    const requested: string[] = []
    const hidden = await installedStudio(async path => {
      requested.push(path)
      if (path === "/api/me") return Response.json(actor)
      return new Response(null, { status: 403 })
    }, pin, "Ontology", spaces, reads)
    expect(hidden.spaces).toEqual([])
    expect(hidden.pages).toEqual([])
    expect(requested.some(path => path.includes("definitions:list"))).toBe(false)
  }
})
