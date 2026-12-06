import { expect, test } from "bun:test"
import { createNornClient, LiveClient as LegacyLiveClient, definePerformer as legacyDefinePerformer, type Fetch } from "@norn/sdk"
import { LiveClient } from "@norn/sdk/live"
import { definePerformer } from "@norn/sdk/performer"
import served from "./fixtures/action-call.json"

const scope = { orgId: "org", environmentId: "dev" }

test("live and performer subpaths preserve the root exports", () => {
  expect(LiveClient).toBe(LegacyLiveClient)
  expect(definePerformer).toBe(legacyDefinePerformer)
})

test("resource methods scope requests and keep protocol integers and runtime decimals distinct", async () => {
  const record = '{"id":"i/1","objectType":"demo.Item","scope":"org/dev","version":3,"values":{"amount":9007199254740993,"version":100.00},"withheld":false,"withheldProperties":[]}'
  const calls: { readonly url: URL; readonly method: string | undefined; readonly body: BodyInit | null | undefined }[] = []
  const fetch: Fetch = async (input, init) => {
    const url = new URL(input, "https://cell.test")
    calls.push({ url, method: init?.method, body: init?.body })
    if (url.pathname === "/v1/objects/demo.Item") return new Response(`{"records":[${record}],"total":{"count":1,"approximate":false}}`)
    if (url.pathname.endsWith("/answer")) return new Response('{"knownAsOf":3,"rows":{"one":{"value":9007199254740993,"totals":[1.25],"nullCounts":[0],"members":{"item":{"version":2,"amounts":[2.50]}}}}}')
    if (url.pathname === "/v1/decisions") return Response.json({ items: [], total: 0 })
    return new Response(record)
  }
  const client = createNornClient({ scope, fetch })
  const filter = { all: [{ property: "amount", op: "gte", value: "1.25" }] } as const
  const page = await client.objects.query("demo.Item", { limit: 1, filter, sort: [{ property: "amount", direction: "desc" }] })
  expect(page).toMatchObject({ kind: "document", document: { total: { count: 1 }, records: [{ version: 3, values: { amount: "9007199254740993", version: "100.00" } }] } })
  expect(calls[0]?.url.searchParams.get("filter")).toBe(JSON.stringify(filter))
  expect(calls[0]?.url.searchParams.get("sort")).toBe("amount:desc")
  expect(await client.scenarios.object("fork/1", "demo.Item", "i/1")).toMatchObject({ kind: "document", document: { version: 3 } })
  expect(calls[1]?.url.pathname).toBe("/v1/scenarios/fork%2F1/objects/demo.Item/i%2F1")

  expect(await client.questions.answer("demo/total")).toMatchObject({
    kind: "document", document: { knownAsOf: 3, rows: { one: { value: "9007199254740993", totals: ["1.25"], nullCounts: [0], members: { item: { version: 2, amounts: ["2.50"] } } } } },
  })
  expect(calls[2]?.url.pathname).toBe("/v1/questions/demo%2Ftotal/answer")
  expect(await client.decisions.list()).toMatchObject({ kind: "document", document: { total: 0 } })
  expect(calls[3]?.url.searchParams.get("state")).toBe("pending")

  const choice = { choice: "approve", idempotencyKey: "decision-key" }
  await client.decisions.decide("d/1", choice)
  expect(calls[4]?.url.pathname).toBe("/v1/decisions/d%2F1:decide")
  expect(calls[4]?.body).toBe(JSON.stringify(choice))
  const question = { irVersion: "0.1", name: "demo.total", objectSet: "demo.Item", aggregate: [{ metric: "demo.total" }], freshness: { kind: "live", maxAgeMs: 1000 }, window: { start: "2026-11-24T00:00:00Z", end: "2026-11-25T00:00:00Z" } } as const
  await client.questions.evaluate({ ...question, aggregate: [...question.aggregate] })
  expect(calls[5]?.body).toBe(JSON.stringify({ question }))
  expect(calls.every(({ url }) => url.searchParams.get("orgId") === "org" && url.searchParams.get("environmentId") === "dev")).toBe(true)
})

test("stage writes and reusable intents send typed bodies, trace context and version pins", async () => {
  const calls: { url: string; init: RequestInit | undefined }[] = []
  const fetch: Fetch = async (url, init) => {
    calls.push({ url, init })
    if (init?.method === "PUT") return Response.json({ index: 0, bytes: 4, uploadedCount: 1 })
    if (init?.method === "DELETE") return Response.json({ stageId: "s/1", state: "aborted", totalParts: 1 })
    return Response.json(served.committed)
  }
  const client = createNornClient({ scope, fetch, definitionsVersion: 2 })
  const path = { stageId: "s/1" }
  expect(await client.put("/v1/definitions:stage/{stageId}/parts/{index}", { path: { ...path, index: 0 }, body: { data: "part" } }))
    .toMatchObject({ kind: "document", document: { index: 0, bytes: 4 } })
  expect(await client.delete("/v1/definitions:stage/{stageId}:abort", { path }))
    .toMatchObject({ kind: "document", document: { totalParts: 1 } })
  expect(calls.slice(0, 2).map(({ url, init }) => [url, init?.method, init?.body])).toEqual([
    ["/v1/definitions:stage/s%2F1/parts/0?orgId=org&environmentId=dev", "PUT", '{"data":"part"}'],
    ["/v1/definitions:stage/s%2F1:abort?orgId=org&environmentId=dev", "DELETE", undefined],
  ])
  const trace = { traceId: "trace-1", intentRef: "intent-original" }
  const intent = client.intent("tracking.scan.record", { scan_id: "s-1" }, { idempotencyKey: "intent-key", trace, definitionsVersion: 5 })
  trace.intentRef = "mutated"
  expect(await intent.send()).toMatchObject({ kind: "receipt" })
  await intent.send()
  expect(calls[2]).toEqual(calls[3])
  expect(calls[2]?.url).toEndWith("&version=5")
  expect(calls[2]?.init?.body).toBe('{"input":{"scan_id":"s-1"},"idempotencyKey":"intent-key","trace":{"traceId":"trace-1","intentRef":"intent-original"}}')
})
